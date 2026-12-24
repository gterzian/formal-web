use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use codspeed::walltime_results::WalltimeBenchmark;

mod process_tree_memory;

use process_tree_memory::ProcessTreeMemory;

const SCOPE: &str = "wpt";
const BENCHMARK_NAME: &str = "default_selection_per_test";
const SUMMARY_PREFIX: &str = "Summary: executed=";
const MEMORY_SAMPLE_INTERVAL: Duration = Duration::from_millis(500);
const MEMORY_SETTLE_DURATION: Duration = Duration::from_secs(5);
const MAX_RSS_GROWTH_BYTES: u64 = 128 * 1024 * 1024;
const DESCENDANT_EXIT_TIMEOUT: Duration = Duration::from_secs(5);
const LOCAL_BASELINE_PATH: &str = "target/codspeed/wpt_local_baseline.txt";

struct MemorySample {
    elapsed: Duration,
    rss_bytes: u64,
}

struct MemorySummary {
    samples: Vec<MemorySample>,
    peak_process_count: usize,
    tracker: ProcessTreeMemory,
}

impl MemorySummary {
    fn initial_rss_bytes(&self) -> u64 {
        self.samples
            .first()
            .map(|sample| sample.rss_bytes)
            .unwrap_or(0)
    }

    fn peak_rss_bytes(&self) -> u64 {
        self.samples
            .iter()
            .map(|sample| sample.rss_bytes)
            .max()
            .unwrap_or(0)
    }

    fn settled_baseline(&self) -> Option<&MemorySample> {
        self.samples
            .iter()
            .find(|sample| sample.elapsed >= MEMORY_SETTLE_DURATION)
    }

    fn rss_growth_bytes(&self) -> Option<u64> {
        let baseline = self.settled_baseline()?;
        let peak_after_settle = self
            .samples
            .iter()
            .filter(|sample| sample.elapsed >= baseline.elapsed)
            .map(|sample| sample.rss_bytes)
            .max()?;
        Some(peak_after_settle.saturating_sub(baseline.rss_bytes))
    }
}

struct WptSummary {
    executed: usize,
    unexpected: usize,
}

struct LocalBaseline {
    executed: usize,
    per_test_ns: u128,
}

fn monitor_memory(root_pid: u32, stop: Arc<AtomicBool>) -> Result<MemorySummary, String> {
    let started = Instant::now();
    let mut tracker = ProcessTreeMemory::new(root_pid);
    let mut samples = Vec::new();
    let mut peak_process_count = 0;
    loop {
        let snapshot = tracker.snapshot()?;
        peak_process_count = peak_process_count.max(snapshot.process_count);
        samples.push(MemorySample {
            elapsed: started.elapsed(),
            rss_bytes: snapshot.total_rss_bytes,
        });
        let deadline = Instant::now() + MEMORY_SAMPLE_INTERVAL;
        while Instant::now() < deadline {
            if stop.load(Ordering::Relaxed) {
                return Ok(MemorySummary {
                    samples,
                    peak_process_count,
                    tracker,
                });
            }
            thread::sleep(Duration::from_millis(25));
        }
    }
}

fn parse_summary(output: &str) -> Option<WptSummary> {
    for line in output.lines() {
        let Some(rest) = line.strip_prefix(SUMMARY_PREFIX) else {
            continue;
        };
        let mut fields = rest.split_whitespace();
        let executed = fields.next()?.parse().ok()?;
        let unexpected = fields.next()?.strip_prefix("unexpected=")?.parse().ok()?;
        return Some(WptSummary {
            executed,
            unexpected,
        });
    }
    None
}

fn print_failure_lines(output: &str) {
    const HEADER_PREFIXES: &[&str] = &[
        "WPT root:",
        "Mode:",
        "Runner build:",
        "Browser mode:",
        "Metadata expectations:",
        "Browser build:",
        "Selected tests:",
    ];
    let mut printed = false;
    for line in output.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty()
            || HEADER_PREFIXES
                .iter()
                .any(|prefix| line.starts_with(prefix))
            || (line.starts_with("PASS ") && !line.contains(" (expected "))
            || line.starts_with("SKIP ")
        {
            continue;
        }
        println!("{line}");
        printed = true;
    }
    if !printed {
        print!("{output}");
    }
}

fn read_local_baseline(path: &Path) -> Option<LocalBaseline> {
    let contents = match fs::read_to_string(path) {
        Ok(contents) => contents,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return None,
        Err(error) => {
            eprintln!("failed to read {}: {error}", path.display());
            return None;
        }
    };
    let mut executed = None;
    let mut per_test_ns = None;
    for line in contents.lines() {
        let Some((key, value)) = line.split_once('=') else {
            eprintln!(
                "malformed local baseline line in {}: {line}",
                path.display()
            );
            return None;
        };
        match key {
            "executed" => executed = value.parse().ok(),
            "per_test_ns" => per_test_ns = value.parse().ok(),
            _ => {}
        }
    }
    Some(LocalBaseline {
        executed: executed?,
        per_test_ns: per_test_ns?,
    })
}

fn write_local_baseline(path: &Path, baseline: &LocalBaseline) {
    if let Some(parent) = path.parent()
        && let Err(error) = fs::create_dir_all(parent)
    {
        eprintln!("failed to create {}: {error}", parent.display());
        return;
    }
    let contents = format!(
        "executed={}\nper_test_ns={}\n",
        baseline.executed, baseline.per_test_ns
    );
    if let Err(error) = fs::write(path, contents) {
        eprintln!("failed to write {}: {error}", path.display());
    }
}

fn mib(bytes: u64) -> f64 {
    bytes as f64 / (1024.0 * 1024.0)
}

fn workspace_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .map(Path::to_path_buf)
        .expect("wpt_runner crate should live under tests/")
}

fn main() {
    let workspace_root = workspace_root();
    let runner = workspace_root
        .join("target")
        .join("release")
        .join(format!("formal-web-wpt{}", std::env::consts::EXE_SUFFIX));
    let output_path =
        std::env::temp_dir().join(format!("formal-web-wpt-bench-{}.log", std::process::id()));
    let output_file = File::create(&output_path)
        .unwrap_or_else(|error| panic!("failed to create {}: {error}", output_path.display()));
    let started = Instant::now();
    let mut child = Command::new(&runner)
        .current_dir(&workspace_root)
        .stdout(Stdio::from(output_file))
        .spawn()
        .unwrap_or_else(|error| panic!("failed to launch {}: {error}", runner.display()));
    let stop_monitor = Arc::new(AtomicBool::new(false));
    let monitor_stop = Arc::clone(&stop_monitor);
    let root_pid = std::process::id();
    let monitor = thread::spawn(move || monitor_memory(root_pid, monitor_stop));
    let status = child
        .wait()
        .unwrap_or_else(|error| panic!("failed to wait for {}: {error}", runner.display()));
    let elapsed = started.elapsed();
    stop_monitor.store(true, Ordering::Relaxed);
    let memory = match monitor.join() {
        Ok(Ok(memory)) => memory,
        Ok(Err(error)) => {
            eprintln!("failed to sample process-tree memory: {error}");
            panic!("failed to sample process-tree memory: {error}");
        }
        Err(panic_payload) => {
            eprintln!("memory monitor thread panicked: {panic_payload:?}");
            panic!("memory monitor thread panicked");
        }
    };
    let output = fs::read_to_string(&output_path)
        .unwrap_or_else(|error| panic!("failed to read {}: {error}", output_path.display()));
    if let Err(error) = fs::remove_file(&output_path) {
        eprintln!("failed to remove {}: {error}", output_path.display());
    }
    let summary = parse_summary(&output);
    if !status.success() || summary.is_none() || summary.as_ref().is_some_and(|s| s.unexpected > 0)
    {
        print_failure_lines(&output);
    }
    let summary = match summary {
        Some(summary) => summary,
        None => {
            eprintln!("WPT run did not complete (exit status {status})");
            panic!("WPT run did not complete (exit status {status})");
        }
    };
    assert_eq!(
        summary.unexpected, 0,
        "WPT run reported {} unexpected results",
        summary.unexpected
    );
    assert!(
        status.success(),
        "WPT run failed with unexpected results (exit status {status})"
    );
    assert!(
        summary.executed > 0,
        "WPT run executed no tests in the default selection"
    );
    let per_test_ns = elapsed.as_nanos() / summary.executed as u128;
    let peak_rss_bytes = memory.peak_rss_bytes();
    let rss_growth_bytes = memory.rss_growth_bytes();
    println!(
        "WPT run: executed={}, unexpected={}, total={elapsed:?}, per_test={:.2} ms",
        summary.executed,
        summary.unexpected,
        per_test_ns as f64 / 1_000_000.0
    );
    let settled = memory.settled_baseline();
    println!(
        "process tree memory: initial {:.1} MiB, settled baseline {}, peak {:.1} MiB, growth {}, peak processes {}, samples {}",
        mib(memory.initial_rss_bytes()),
        settled
            .map(|sample| format!("{:.1} MiB at {:.1?}", mib(sample.rss_bytes), sample.elapsed))
            .unwrap_or_else(|| String::from("not reached")),
        mib(peak_rss_bytes),
        rss_growth_bytes
            .map(|bytes| format!("{:.1} MiB", mib(bytes)))
            .unwrap_or_else(|| String::from("not measured")),
        memory.peak_process_count,
        memory.samples.len()
    );
    if std::env::var_os("GITHUB_ACTIONS").is_none() {
        let baseline_path = workspace_root.join(LOCAL_BASELINE_PATH);
        if let Some(previous) = read_local_baseline(&baseline_path)
            && previous.per_test_ns > 0
        {
            let change_percent = (per_test_ns as f64 / previous.per_test_ns as f64 - 1.0) * 100.0;
            let count_note = if previous.executed == summary.executed {
                String::new()
            } else {
                format!(
                    "; executed tests changed {} -> {}",
                    previous.executed, summary.executed
                )
            };
            println!(
                "per-test time vs previous local run: {change_percent:+.1}% (previous {:.2} ms{count_note})",
                previous.per_test_ns as f64 / 1_000_000.0
            );
        }
        write_local_baseline(
            &baseline_path,
            &LocalBaseline {
                executed: summary.executed,
                per_test_ns,
            },
        );
    }
    match rss_growth_bytes {
        Some(growth) => assert!(
            growth <= MAX_RSS_GROWTH_BYTES,
            "process tree RSS grew by {:.1} MiB after settling (limit {:.1} MiB)",
            mib(growth),
            mib(MAX_RSS_GROWTH_BYTES)
        ),
        None => eprintln!(
            "warning: WPT run finished before the {MEMORY_SETTLE_DURATION:?} memory settle window; leak growth was not measured"
        ),
    }
    WalltimeBenchmark::collect_raw_walltime_results(
        SCOPE,
        BENCHMARK_NAME.to_owned(),
        BENCHMARK_NAME.to_owned(),
        vec![summary.executed as u128],
        vec![elapsed.as_nanos()],
        None,
    );
    WalltimeBenchmark::collect_raw_walltime_results(
        SCOPE,
        format!("{BENCHMARK_NAME}/peak_rss_bytes"),
        format!("{BENCHMARK_NAME}/peak_rss_bytes"),
        vec![1],
        vec![u128::from(peak_rss_bytes)],
        None,
    );
    if let Some(growth) = rss_growth_bytes {
        WalltimeBenchmark::collect_raw_walltime_results(
            SCOPE,
            format!("{BENCHMARK_NAME}/rss_growth_bytes"),
            format!("{BENCHMARK_NAME}/rss_growth_bytes"),
            vec![1],
            vec![u128::from(growth)],
            None,
        );
    }
    let remaining = match memory
        .tracker
        .wait_for_descendants_to_exit(DESCENDANT_EXIT_TIMEOUT)
    {
        Ok(remaining) => remaining,
        Err(error) => {
            eprintln!("failed to check helper processes: {error}");
            panic!("failed to check helper processes: {error}");
        }
    };
    assert!(
        remaining.is_empty(),
        "helper processes still running after the WPT run exited: {remaining:?}"
    );
}
