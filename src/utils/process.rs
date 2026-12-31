//! Process-related utilities.

use anyhow::Result;
use std::collections::HashMap;
use sysinfo::System;

/// Get process name from PID by reading /proc/[pid]/comm (or cmdline fallback).
///
/// # Errors
///
/// Returns an error if the process information cannot be read.
pub fn process_name(pid: u32) -> Result<String> {
    let comm_path = format!("/proc/{pid}/comm");
    let name = std::fs::read_to_string(&comm_path)
        .map(|s| s.trim_end_matches('\n').to_string())
        .or_else(|_| {
            let cmdline = format!("/proc/{pid}/cmdline");
            std::fs::read_to_string(&cmdline).map(|s| {
                s.replace('\0', " ")
                    .split_whitespace()
                    .next()
                    .unwrap_or("")
                    .to_string()
            })
        })?;
    Ok(if name.is_empty() {
        format!("[pid {pid}]")
    } else {
        name
    })
}

/// Get process user (UID) and optionally resolve to username.
///
/// # Errors
///
/// Returns an error if `/proc/{pid}/status` cannot be read.
pub fn process_user(pid: u32) -> Result<u32> {
    let status_path = format!("/proc/{pid}/status");
    let content = std::fs::read_to_string(&status_path)?;
    for line in content.lines() {
        if line.starts_with("Uid:") {
            let parts: Vec<&str> = line.split_whitespace().collect();
            if parts.len() >= 2 {
                return Ok(parts[1].parse().unwrap_or(0));
            }
        }
    }
    Ok(0)
}

/// Parse key-value pairs from /proc/[pid]/status.
///
/// # Errors
///
/// Returns an error if `/proc/{pid}/status` cannot be read.
pub fn parse_status(pid: u32) -> Result<HashMap<String, String>> {
    let path = format!("/proc/{pid}/status");
    let content = std::fs::read_to_string(&path)?;
    let mut map = HashMap::new();
    for line in content.lines() {
        if let Some((k, v)) = line.split_once(':') {
            map.insert(k.trim().to_string(), v.trim().to_string());
        }
    }
    Ok(map)
}

/// Overall CPU usage and the busiest processes.
#[derive(Debug, Default)]
pub struct CpuSnapshot {
    /// Usage of all cores together, 0 to 100 percent.
    pub usage: f32,
    /// Name and usage of the busiest processes; 100 percent equals one core.
    pub top: Vec<(String, f32)>,
}

/// Measure the CPU load for a short moment, leaving out this process and idle ones.
#[must_use]
pub fn cpu_snapshot(top_n: usize) -> CpuSnapshot {
    let mut sys = System::new_all();
    std::thread::sleep(std::time::Duration::from_millis(500));
    sys.refresh_all();
    let own_pid = std::process::id();
    let mut top: Vec<(String, f32)> = sys
        .processes()
        .iter()
        .filter(|(pid, p)| {
            p.thread_kind().is_none() && pid.as_u32() != own_pid && p.cpu_usage() >= 5.0
        })
        .map(|(_, p)| (p.name().to_string_lossy().into_owned(), p.cpu_usage()))
        .collect();
    top.sort_by(|a, b| b.1.total_cmp(&a.1));
    top.truncate(top_n);
    CpuSnapshot {
        usage: sys.global_cpu_usage(),
        top,
    }
}
