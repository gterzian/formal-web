use std::collections::HashMap;
#[cfg(target_os = "linux")]
use std::fs;
#[cfg(target_os = "linux")]
use std::path::Path;
#[cfg(not(target_os = "linux"))]
use std::process::Command;
use std::thread;
use std::time::{Duration, Instant};

pub struct ProcessTreeSnapshot {
    pub total_rss_bytes: u64,
    pub process_count: usize,
}

#[derive(Clone)]
struct ProcessEntry {
    parent_pid: u32,
    name: String,
    rss_bytes: u64,
}

pub struct ProcessTreeMemory {
    root_pid: u32,
    seen_descendants: HashMap<u32, String>,
}

impl ProcessTreeMemory {
    pub fn new(root_pid: u32) -> Self {
        Self {
            root_pid,
            seen_descendants: HashMap::new(),
        }
    }

    pub fn snapshot(&mut self) -> Result<ProcessTreeSnapshot, String> {
        let processes = snapshot_processes()?;
        if !processes.contains_key(&self.root_pid) {
            return Err(format!(
                "root process {} missing from the process snapshot",
                self.root_pid
            ));
        }
        let tree = descendants_of(self.root_pid, &processes);
        for pid in &tree {
            if *pid == self.root_pid {
                continue;
            }
            let name = processes
                .get(pid)
                .map(|entry| entry.name.clone())
                .unwrap_or_default();
            self.seen_descendants.insert(*pid, name);
        }
        let total_rss_bytes = tree
            .iter()
            .filter_map(|pid| processes.get(pid).map(|entry| entry.rss_bytes))
            .sum();
        Ok(ProcessTreeSnapshot {
            total_rss_bytes,
            process_count: tree.len(),
        })
    }

    pub fn wait_for_descendants_to_exit(
        &self,
        timeout: Duration,
    ) -> Result<Vec<(u32, String)>, String> {
        let deadline = Instant::now() + timeout;
        loop {
            let mut remaining = Vec::new();
            for (pid, name) in &self.seen_descendants {
                if process_is_alive(*pid)? {
                    remaining.push((*pid, name.clone()));
                }
            }
            remaining.sort_by_key(|(pid, _)| *pid);
            if remaining.is_empty() || Instant::now() >= deadline {
                return Ok(remaining);
            }
            thread::sleep(Duration::from_millis(50));
        }
    }
}

fn descendants_of(root_pid: u32, processes: &HashMap<u32, ProcessEntry>) -> Vec<u32> {
    let mut children: HashMap<u32, Vec<u32>> = HashMap::new();
    for (pid, entry) in processes {
        children.entry(entry.parent_pid).or_default().push(*pid);
    }
    let mut tree = Vec::new();
    if !processes.contains_key(&root_pid) {
        return tree;
    }
    let mut pending = vec![root_pid];
    while let Some(pid) = pending.pop() {
        tree.push(pid);
        if let Some(child_pids) = children.get(&pid) {
            pending.extend(child_pids.iter().copied());
        }
    }
    tree
}

#[cfg(target_os = "linux")]
fn snapshot_processes() -> Result<HashMap<u32, ProcessEntry>, String> {
    let entries =
        fs::read_dir("/proc").map_err(|error| format!("failed to read /proc: {error}"))?;
    let mut processes = HashMap::new();
    for entry in entries.flatten() {
        let file_name = entry.file_name();
        let Some(pid) = file_name.to_str().and_then(|name| name.parse::<u32>().ok()) else {
            continue;
        };
        let stat = match fs::read_to_string(format!("/proc/{pid}/stat")) {
            Ok(stat) => stat,
            Err(_) => continue,
        };
        let Some(open) = stat.find('(') else {
            continue;
        };
        let Some(close) = stat.rfind(')') else {
            continue;
        };
        let name = stat[open + 1..close].to_owned();
        let mut fields = stat[close + 1..].split_whitespace();
        let _state = fields.next();
        let Some(parent_pid) = fields.next().and_then(|value| value.parse().ok()) else {
            continue;
        };
        let rss_bytes = read_vm_rss_bytes(pid);
        processes.insert(
            pid,
            ProcessEntry {
                parent_pid,
                name,
                rss_bytes,
            },
        );
    }
    if processes.is_empty() {
        return Err(String::from("process snapshot from /proc is empty"));
    }
    Ok(processes)
}

#[cfg(target_os = "linux")]
fn read_vm_rss_bytes(pid: u32) -> u64 {
    let Ok(status) = fs::read_to_string(format!("/proc/{pid}/status")) else {
        return 0;
    };
    for line in status.lines() {
        if let Some(rest) = line.strip_prefix("VmRSS:") {
            let mut parts = rest.split_whitespace();
            if let Some(kib) = parts.next().and_then(|value| value.parse::<u64>().ok()) {
                return kib * 1024;
            }
        }
    }
    0
}

#[cfg(not(target_os = "linux"))]
fn snapshot_processes() -> Result<HashMap<u32, ProcessEntry>, String> {
    let output = Command::new("ps")
        .args(["-axo", "pid=,ppid=,rss=,comm="])
        .output()
        .map_err(|error| format!("failed to run ps: {error}"))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(format!(
            "ps exited with status {}: {}",
            output.status,
            stderr.trim()
        ));
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    let mut processes = HashMap::new();
    for line in stdout.lines() {
        let mut parts = line.split_whitespace();
        let Some(pid) = parts.next().and_then(|value| value.parse::<u32>().ok()) else {
            continue;
        };
        let Some(parent_pid) = parts.next().and_then(|value| value.parse::<u32>().ok()) else {
            continue;
        };
        let Some(rss_kib) = parts.next().and_then(|value| value.parse::<u64>().ok()) else {
            continue;
        };
        let name = parts.collect::<Vec<_>>().join(" ");
        processes.insert(
            pid,
            ProcessEntry {
                parent_pid,
                name,
                rss_bytes: rss_kib * 1024,
            },
        );
    }
    if processes.is_empty() {
        return Err(String::from("ps reported no processes"));
    }
    Ok(processes)
}

#[cfg(target_os = "linux")]
fn process_is_alive(pid: u32) -> Result<bool, String> {
    Ok(Path::new("/proc").join(pid.to_string()).exists())
}

#[cfg(not(target_os = "linux"))]
fn process_is_alive(pid: u32) -> Result<bool, String> {
    let output = Command::new("ps")
        .args(["-p", &pid.to_string(), "-o", "pid="])
        .output()
        .map_err(|error| format!("failed to run ps for pid {pid}: {error}"))?;
    if !output.status.success() && output.status.code() != Some(1) {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(format!(
            "ps exited with status {} checking pid {pid}: {}",
            output.status,
            stderr.trim()
        ));
    }
    Ok(!String::from_utf8_lossy(&output.stdout).trim().is_empty())
}
