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
const BENCHMARK_NAME: &str = "default_selection";
const SUMMARY_PREFIX: &str = "Summary: executed=";
const MEMORY_SAMPLE_INTERVAL: Duration = Duration::from_millis(500);
const DESCENDANT_EXIT_TIMEOUT: Duration = Duration::from_secs(5);

struct MemorySummary {
    baseline_rss_bytes: u64,
    peak_rss_bytes: u64,
    peak_process_count: usize,
    samples: usize,
    tracker: ProcessTreeMemory,
}

fn monitor_memory(root_pid: u32, stop: Arc<AtomicBool>) -> MemorySummary {
    let mut tracker = ProcessTreeMemory::new(root_pid);
    let mut baseline_rss_bytes = None;
    let mut peak_rss_bytes = 0_u64;
    let mut peak_process_count = 0_usize;
    let mut samples = 0_usize;
    loop {
        let snapshot = tracker.snapshot();
        baseline_rss_bytes.get_or_insert(snapshot.total_rss_bytes);
        peak_rss_bytes = peak_rss_bytes.max(snapshot.total_rss_bytes);
        peak_process_count = peak_process_count.max(snapshot.process_count);
        samples += 1;
        let deadline = Instant::now() + MEMORY_SAMPLE_INTERVAL;
        while Instant::now() < deadline {
            if stop.load(Ordering::Relaxed) {
                return MemorySummary {
                    baseline_rss_bytes: baseline_rss_bytes.unwrap_or(0),
                    peak_rss_bytes,
                    peak_process_count,
                    samples,
                    tracker,
                };
            }
            thread::sleep(Duration::from_millis(25));
        }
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
    let memory = monitor
        .join()
        .unwrap_or_else(|error| panic!("memory monitor thread failed: {error:?}"));
    let output = fs::read_to_string(&output_path)
        .unwrap_or_else(|error| panic!("failed to read {}: {error}", output_path.display()));
    if let Err(error) = fs::remove_file(&output_path) {
        eprintln!("failed to remove {}: {error}", output_path.display());
    }
    print!("{output}");
    assert!(
        output.lines().any(|line| line.starts_with(SUMMARY_PREFIX)),
        "WPT run did not complete (exit status {status})"
    );
    assert!(
        status.success(),
        "WPT run failed with unexpected results (exit status {status})"
    );
    println!(
        "WPT run completed in {elapsed:?} (exit status {status}); process tree memory: baseline {:.1} MiB, peak {:.1} MiB, peak processes {}, samples {}",
        mib(memory.baseline_rss_bytes),
        mib(memory.peak_rss_bytes),
        memory.peak_process_count,
        memory.samples
    );
    WalltimeBenchmark::collect_raw_walltime_results(
        SCOPE,
        BENCHMARK_NAME.to_owned(),
        BENCHMARK_NAME.to_owned(),
        vec![1],
        vec![elapsed.as_nanos()],
        None,
    );
    WalltimeBenchmark::collect_raw_walltime_results(
        SCOPE,
        format!("{BENCHMARK_NAME}/peak_rss_bytes"),
        format!("{BENCHMARK_NAME}/peak_rss_bytes"),
        vec![1],
        vec![u128::from(memory.peak_rss_bytes)],
        None,
    );
    let remaining = memory
        .tracker
        .wait_for_descendants_to_exit(DESCENDANT_EXIT_TIMEOUT);
    assert!(
        remaining.is_empty(),
        "helper processes still running after the WPT run exited: {remaining:?}"
    );
}
