//! Wakeup history (wakewhy) - when and why the system woke from sleep.

use crate::core::report::{DiagnosticReport, Finding, Metric, MetricValue, Recommendation};
use crate::core::severity::Severity;
use crate::core::traits::{DiagnosticModule, ModuleConfig};
use crate::utils::{command_exists, format_duration, list_dir, read_first_line};
use anyhow::{Context, Result};
use async_trait::async_trait;
use chrono::{Local, TimeZone};
use std::path::Path;
use std::process::Command;
use std::sync::Arc;
use std::time::Duration;

/// Returns the explain when and why the system woke from sleep diagnostic module.
#[must_use]
pub fn module() -> Arc<dyn DiagnosticModule> {
    Arc::new(WakeModule)
}

struct WakeModule;

/// Wakeups shown when neither `--last` nor `--since` is given.
const DEFAULT_LAST: usize = 5;

/// Kernel messages that mark falling asleep, waking up and the interrupt that caused it.
const PATTERN: &str =
    "PM: suspend (entry|exit)|hibernation (entry|exit)|Triggering wakeup from IRQ";

/// One wakeup from suspend or hibernation. Times are in seconds since the epoch.
#[derive(Debug, PartialEq)]
struct Wakeup {
    time: i64,
    asleep_since: Option<i64>,
    /// e.g. "suspend (deep)" or "hibernation"
    state: String,
    irq: Option<u32>,
}

/// Parse `journalctl -o short-unix` output into wakeups, oldest first.
fn parse_wakeups(log: &str) -> Vec<Wakeup> {
    let mut wakeups = Vec::new();
    let mut entry: Option<(i64, String)> = None;
    let mut irq = None;
    for line in log.lines() {
        if line.starts_with("-- Boot") {
            // Fell asleep but never woke up: the next message is from another boot.
            entry = None;
            irq = None;
            continue;
        }
        let Some(time) = line
            .split(['.', ' '])
            .next()
            .and_then(|t| t.parse::<i64>().ok())
        else {
            continue;
        };
        if let Some((_, number)) = line.split_once("Triggering wakeup from IRQ ") {
            irq = number.trim().parse().ok();
        } else if let Some((_, kind)) = line.split_once("PM: suspend entry") {
            entry = Some((time, format!("suspend{kind}")));
            irq = None;
        } else if line.contains("hibernation entry") {
            entry = Some((time, "hibernation".into()));
            irq = None;
        } else if line.contains("PM: suspend exit") || line.contains("hibernation exit") {
            let (asleep_since, state) = match entry.take() {
                Some((since, state)) => (Some(since), state),
                None if line.contains("hibernation") => (None, "hibernation".into()),
                None => (None, "suspend".into()),
            };
            wakeups.push(Wakeup {
                time,
                asleep_since,
                state,
                irq: irq.take(),
            });
        }
    }
    wakeups
}

/// Device names behind an interrupt according to `/proc/interrupts`.
fn irq_device(interrupts: &str, irq: u32) -> Option<String> {
    let prefix = format!("{irq}:");
    let cpus = interrupts.lines().next()?.split_whitespace().count();
    let line = interrupts
        .lines()
        .find(|l| l.trim_start().starts_with(&prefix))?;
    // number, one counter per CPU, controller, hardware IRQ, then the devices
    let device: Vec<&str> = line.split_whitespace().skip(cpus + 3).collect();
    (!device.is_empty()).then(|| device.join(" "))
}

/// Read the sleep-related kernel messages of all boots.
fn read_journal(since: Option<&str>) -> Result<String> {
    let mut command = Command::new("journalctl");
    // `-k` would limit the search to the current boot.
    command.args(["_TRANSPORT=kernel", "--no-pager", "-o", "short-unix"]);
    command.args(["--grep", PATTERN]);
    if let Some(since) = since {
        command.arg(format!("--since={since}"));
    }
    let output = command.output().context("Failed to run journalctl")?;
    let stderr = String::from_utf8_lossy(&output.stderr);
    // Without matches journalctl also exits with 1, but prints no error.
    if !output.status.success() {
        if let Some(error) = stderr
            .lines()
            .find(|l| !l.trim().is_empty() && !l.starts_with("Hint:") && !l.starts_with(' '))
        {
            anyhow::bail!("journalctl: {error}");
        }
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

/// Devices whose wakeup events were counted since boot, from `/sys/class/wakeup`.
fn signalling_devices() -> Vec<String> {
    let mut devices: Vec<String> = list_dir(Path::new("/sys/class/wakeup"))
        .unwrap_or_default()
        .into_iter()
        .filter_map(|source| {
            let read = |file: &str| read_first_line(&source.join(file)).ok().flatten();
            let count: u64 = read("wakeup_count")?.trim().parse().ok()?;
            (count > 0).then(|| read("name"))?
        })
        .collect();
    devices.sort();
    devices.dedup();
    devices
}

fn format_time(seconds: i64) -> String {
    Local
        .timestamp_opt(seconds, 0)
        .single()
        .map_or_else(|| seconds.to_string(), |t| t.format("%F %T").to_string())
}

/// Explain what caused a wakeup, as far as the kernel recorded it.
fn describe_cause(irq: Option<u32>, this_boot: bool) -> String {
    let Some(irq) = irq else {
        return "The kernel recorded no cause.".into();
    };
    // Interrupt numbers can change with every boot.
    let device = this_boot
        .then(|| std::fs::read_to_string("/proc/interrupts").ok())
        .flatten()
        .and_then(|table| irq_device(&table, irq));
    match device {
        Some(device) => format!("Caused by {device} (IRQ {irq})"),
        None => format!("Caused by IRQ {irq}"),
    }
}

#[async_trait]
impl DiagnosticModule for WakeModule {
    fn name(&self) -> &'static str {
        "wake"
    }

    fn description(&self) -> &'static str {
        "Explain when and why the system woke from sleep"
    }

    async fn run(&self, config: &ModuleConfig) -> Result<DiagnosticReport> {
        let mut report = DiagnosticReport::new("wake", "Wakeup history");
        if !command_exists("journalctl") {
            report.add_finding(Finding {
                severity: Severity::Info,
                category: "wake".into(),
                message: "journalctl not found; the wakeup history requires systemd.".into(),
                details: None,
            });
            return Ok(report);
        }

        let since = config.extra_args.get("since").map(String::as_str);
        let last = config
            .extra_args
            .get("last")
            .and_then(|s| s.parse().ok())
            .unwrap_or(if since.is_some() {
                usize::MAX
            } else {
                DEFAULT_LAST
            });

        let wakeups = parse_wakeups(&read_journal(since)?);
        report.add_metric(Metric {
            name: "Wakeups in the journal".into(),
            value: MetricValue::Integer(i64::try_from(wakeups.len()).unwrap_or(i64::MAX)),
            unit: None,
            threshold: None,
        });
        let Some(latest) = wakeups.last() else {
            report.summary = "No wakeups found".into();
            report.add_finding(Finding {
                severity: Severity::Info,
                category: "wake".into(),
                message: "The journal contains no wakeup from suspend or hibernation.".into(),
                details: Some(
                    "Reading kernel messages may require root or the systemd-journal group.".into(),
                ),
            });
            return Ok(report);
        };
        report.summary = format!("Last woke at {}", format_time(latest.time));

        let boot_time = i64::try_from(sysinfo::System::boot_time()).unwrap_or(0);
        let latest_time = latest.time;
        let latest_this_boot = latest_time >= boot_time;
        let mut cause_missing = false;
        for wakeup in wakeups.iter().rev().take(last) {
            let mut irq = wakeup.irq;
            if irq.is_none() && wakeup.time == latest_time && latest_this_boot {
                // Only kept for the most recent wakeup.
                irq = read_first_line(Path::new("/sys/power/pm_wakeup_irq"))
                    .ok()
                    .flatten()
                    .and_then(|s| s.trim().parse().ok());
            }
            cause_missing |= irq.is_none();
            let slept = wakeup
                .asleep_since
                .and_then(|since| u64::try_from(wakeup.time - since).ok())
                .map(|secs| format!(" after {}", format_duration(Duration::from_secs(secs))))
                .unwrap_or_default();
            report.add_finding(Finding {
                severity: Severity::Info,
                category: "wake".into(),
                message: format!(
                    "{} woke from {}{slept}",
                    format_time(wakeup.time),
                    wakeup.state
                ),
                details: Some(describe_cause(irq, wakeup.time >= boot_time)),
            });
        }

        if latest_this_boot {
            let devices = signalling_devices();
            if !devices.is_empty() {
                report.add_finding(Finding {
                    severity: Severity::Info,
                    category: "device".into(),
                    message: format!("Possible causes since boot: {}", devices.join(", ")),
                    details: Some("These devices signalled wakeup events.".into()),
                });
            }
        }
        if cause_missing {
            report.add_recommendation(Recommendation {
                priority: 3,
                action: "Let the kernel log the cause of future wakeups (until reboot).".into(),
                command: Some("echo 1 | sudo tee /sys/power/pm_debug_messages".into()),
                explanation: "By default the kernel rarely logs what woke the system.".into(),
            });
        }
        report.add_recommendation(Recommendation {
            priority: 3,
            action: "List the devices that are allowed to wake the system.".into(),
            command: Some("rustwhy sleep --wake-sources".into()),
            explanation: "Unwanted wakeups often come from USB or network devices.".into(),
        });

        report.compute_overall_severity();
        Ok(report)
    }
}

#[cfg(test)]
mod tests {
    use super::{irq_device, parse_wakeups};

    #[test]
    fn pairs_entry_and_exit_with_irq() {
        let log = "\
1798600000.100000 host kernel: PM: suspend entry (deep)
1798628800.200000 host kernel: PM: Triggering wakeup from IRQ 9
1798628801.300000 host kernel: PM: suspend exit
1798630000.000000 host kernel: PM: hibernation: hibernation entry
1798640000.000000 host kernel: PM: hibernation: hibernation exit
";
        let wakeups = parse_wakeups(log);
        assert_eq!(wakeups.len(), 2);
        assert_eq!(wakeups[0].state, "suspend (deep)");
        assert_eq!(wakeups[0].asleep_since, Some(1_798_600_000));
        assert_eq!(wakeups[0].time, 1_798_628_801);
        assert_eq!(wakeups[0].irq, Some(9));
        assert_eq!(wakeups[1].state, "hibernation");
        assert_eq!(wakeups[1].irq, None);
    }

    #[test]
    fn entry_without_exit_does_not_leak_into_next_boot() {
        let log = "\
1000.0 host kernel: PM: suspend entry (s2idle)
-- Boot 966f36b1289e4b7786de63dbeab57b6c --
2000.0 host kernel: PM: suspend exit
-- No entries --
";
        let wakeups = parse_wakeups(log);
        assert_eq!(wakeups.len(), 1);
        assert_eq!(wakeups[0].asleep_since, None);
        assert_eq!(wakeups[0].state, "suspend");
    }

    #[test]
    fn irq_device_skips_counters_and_controller() {
        let table = "           CPU0       CPU1
   8:         0          0  IR-IO-APIC    8-edge      rtc0
  29:         0          3  IR-PCI-MSI-0000:00:01.1  0-edge  PCIe PME, PCIe bwctrl
";
        assert_eq!(irq_device(table, 8).as_deref(), Some("rtc0"));
        assert_eq!(
            irq_device(table, 29).as_deref(),
            Some("PCIe PME, PCIe bwctrl")
        );
        assert_eq!(irq_device(table, 9), None);
    }
}
