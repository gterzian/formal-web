use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Instant;

use codspeed::walltime_results::WalltimeBenchmark;

const SCOPE: &str = "wpt";
const BENCHMARK_NAME: &str = "default_selection";
const SUMMARY_PREFIX: &str = "Summary: executed=";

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
    let status = child
        .wait()
        .unwrap_or_else(|error| panic!("failed to wait for {}: {error}", runner.display()));
    let elapsed = started.elapsed();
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
    println!("WPT run completed in {elapsed:?} (exit status {status})");
    WalltimeBenchmark::collect_raw_walltime_results(
        SCOPE,
        BENCHMARK_NAME.to_owned(),
        BENCHMARK_NAME.to_owned(),
        vec![1],
        vec![elapsed.as_nanos()],
        None,
    );
}
