//! Disk I/O explanation (iowhy) - /proc/diskstats, per-process I/O.

use crate::core::report::{DiagnosticReport, Finding, Metric, MetricValue};
use crate::core::severity::Severity;
use crate::core::traits::{DiagnosticModule, ModuleConfig};
use crate::utils::{format_bytes, is_root, process_name};
use anyhow::Result;
use async_trait::async_trait;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Returns the explain high disk I/O and identify top readers/writers diagnostic module.
#[must_use]
pub fn module() -> Arc<dyn DiagnosticModule> {
    Arc::new(IoModule)
}

struct IoModule;

/// How long I/O is observed; /proc only has counters since boot or process start.
const SAMPLE: Duration = Duration::from_secs(1);

/// Bytes per second between two counter readings.
#[allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss
)]
fn rate(before: u64, after: u64, elapsed: Duration) -> u64 {
    (after.saturating_sub(before) as f64 / elapsed.as_secs_f64()) as u64
}

/// Read and written bytes of every process we may inspect.
fn read_all_process_io() -> HashMap<u32, (u64, u64)> {
    let Ok(entries) = std::fs::read_dir("/proc") else {
        return HashMap::new();
    };
    entries
        .flatten()
        .filter_map(|e| e.file_name().to_string_lossy().parse::<u32>().ok())
        .filter_map(|pid| Some((pid, read_process_io(pid)?)))
        .collect()
}

fn read_diskstats() -> Result<Vec<(String, u64, u64)>> {
    let content = std::fs::read_to_string("/proc/diskstats")?;
    let mut out = Vec::new();
    for line in content.lines() {
        let parts: Vec<&str> = line.split_whitespace().collect();
        if parts.len() < 14 {
            continue;
        }
        let name = parts[2].to_string();
        let read_sectors: u64 = parts[5].parse().unwrap_or(0);
        let write_sectors: u64 = parts[9].parse().unwrap_or(0);
        out.push((
            name,
            read_sectors.saturating_mul(512),
            write_sectors.saturating_mul(512),
        ));
    }
    Ok(out)
}

fn read_process_io(pid: u32) -> Option<(u64, u64)> {
    let path = format!("/proc/{pid}/io");
    let content = std::fs::read_to_string(&path).ok()?;
    let mut read_bytes = 0u64;
    let mut write_bytes = 0u64;
    for line in content.lines() {
        if line.starts_with("read_bytes:") {
            read_bytes = line.split_whitespace().nth(1)?.parse().ok()?;
        } else if line.starts_with("write_bytes:") {
            write_bytes = line.split_whitespace().nth(1)?.parse().ok()?;
        }
    }
    Some((read_bytes, write_bytes))
}

#[async_trait]
impl DiagnosticModule for IoModule {
    fn name(&self) -> &'static str {
        "io"
    }

    fn description(&self) -> &'static str {
        "Explain high disk I/O and identify top readers/writers"
    }

    async fn run(&self, config: &ModuleConfig) -> Result<DiagnosticReport> {
        let mut report = DiagnosticReport::new("io", "Disk I/O analysis");
        let device_filter = config.extra_args.get("device").map(String::as_str);

        let devices_before: HashMap<String, (u64, u64)> = read_diskstats()
            .unwrap_or_default()
            .into_iter()
            .map(|(name, r, w)| (name, (r, w)))
            .collect();
        let procs_before = read_all_process_io();
        let start = Instant::now();
        std::thread::sleep(SAMPLE);
        let devices_after = read_diskstats().unwrap_or_default();
        let procs_after = read_all_process_io();
        let elapsed = start.elapsed();

        for (name, read_bytes, write_bytes) in devices_after {
            if name.starts_with("ram") || name.starts_with("loop") {
                continue;
            }
            if device_filter.is_some_and(|dev| !name.contains(dev)) {
                continue;
            }
            let Some(&(read_before, write_before)) = devices_before.get(&name) else {
                continue;
            };
            let read = rate(read_before, read_bytes, elapsed);
            let write = rate(write_before, write_bytes, elapsed);
            if read + write == 0 {
                continue;
            }
            for (kind, value) in [("read", read), ("write", write)] {
                report.add_metric(Metric {
                    name: format!("{name} {kind}"),
                    value: MetricValue::Text(format!("{}/s", format_bytes(value))),
                    unit: None,
                    threshold: None,
                });
            }
        }

        let mut active: Vec<(u32, u64, u64, (u64, u64))> = procs_after
            .into_iter()
            .filter_map(|(pid, (r, w))| {
                let &(r0, w0) = procs_before.get(&pid)?;
                let (read, write) = (rate(r0, r, elapsed), rate(w0, w, elapsed));
                (read + write > 0).then_some((pid, read, write, (r, w)))
            })
            .collect();
        active.sort_by_key(|p| std::cmp::Reverse(p.1 + p.2));
        for (pid, read, write, (total_read, total_write)) in active.into_iter().take(config.top_n) {
            let name = process_name(pid).unwrap_or_else(|_| "?".into());
            report.add_finding(Finding {
                severity: Severity::Info,
                category: "process".into(),
                message: format!(
                    "{name} (PID {pid}) – read {}/s, write {}/s",
                    format_bytes(read),
                    format_bytes(write)
                ),
                details: Some(format!(
                    "Since process start: read {}, write {}",
                    format_bytes(total_read),
                    format_bytes(total_write)
                )),
            });
        }

        report.summary = if report.findings.is_empty() && report.metrics.is_empty() {
            "No disk I/O during the measurement".into()
        } else {
            "Current disk I/O, measured over 1 second".into()
        };
        if !is_root() {
            report
                .summary
                .push_str(" (other users' processes need root)");
        }

        report.compute_overall_severity();
        Ok(report)
    }
}

#[cfg(test)]
mod tests {
    use super::rate;
    use std::time::Duration;

    #[test]
    fn rate_is_per_second_and_never_negative() {
        assert_eq!(rate(1000, 5000, Duration::from_secs(2)), 2000);
        assert_eq!(rate(5000, 1000, Duration::from_secs(1)), 0);
    }
}
