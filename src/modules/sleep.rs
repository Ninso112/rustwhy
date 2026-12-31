//! Sleep/suspend diagnostics (sleepwhy) - inhibitors, wake sources, journal.

use crate::core::report::{DiagnosticReport, Finding, Metric, MetricValue, Recommendation};
use crate::core::severity::Severity;
use crate::core::traits::{DiagnosticModule, ModuleConfig};
use crate::utils::{command_exists, run_cmd};
use anyhow::Result;
use async_trait::async_trait;
use std::path::Path;
use std::sync::Arc;

/// Returns the diagnose sleep/suspend issues and inhibitors diagnostic module.
#[must_use]
pub fn module() -> Arc<dyn DiagnosticModule> {
    Arc::new(SleepModule)
}

struct SleepModule;

/// One row of `systemd-inhibit --list`.
#[derive(Debug, PartialEq)]
struct Inhibitor {
    who: String,
    what: String,
    why: String,
    mode: String,
}

impl Inhibitor {
    fn blocks(&self, what: &str) -> bool {
        self.mode.starts_with("block") && self.what.split(':').any(|w| w == what)
    }
}

/// Parse the table of `systemd-inhibit --list` using the column positions of its header.
fn parse_inhibitors(out: &str) -> Vec<Inhibitor> {
    let mut lines = out.lines();
    let Some(header) = lines.find(|l| l.starts_with("WHO") && l.contains("MODE")) else {
        return Vec::new();
    };
    let col = |name: &str| header.find(name).unwrap_or(0);
    let (uid, what, why, mode) = (col("UID"), col("WHAT"), col("WHY"), col("MODE"));
    lines
        .take_while(|l| !l.trim().is_empty())
        .map(|line| {
            let field = |from: usize, to: usize| {
                let text: String = line.chars().skip(from).take(to - from).collect();
                text.trim().to_string()
            };
            Inhibitor {
                who: field(0, uid),
                what: field(what, why),
                why: field(why, mode),
                mode: field(mode, usize::MAX),
            }
        })
        .collect()
}

/// Enabled devices of `/proc/acpi/wakeup` with their sysfs node.
fn parse_wake_sources(table: &str) -> Vec<(&str, Option<&str>)> {
    table
        .lines()
        .skip(1)
        .filter_map(|line| {
            let mut fields = line.split_whitespace();
            let device = fields.next()?;
            let status = fields.nth(1)?;
            (status.trim_start_matches('*') == "enabled").then(|| (device, fields.next()))
        })
        .collect()
}

#[async_trait]
impl DiagnosticModule for SleepModule {
    fn name(&self) -> &'static str {
        "sleep"
    }

    fn description(&self) -> &'static str {
        "Diagnose sleep/suspend issues and inhibitors"
    }

    async fn run(&self, config: &ModuleConfig) -> Result<DiagnosticReport> {
        let mut report = DiagnosticReport::new("sleep", "Sleep/suspend diagnostics");

        let show_all = config
            .extra_args
            .get("inhibitors")
            .is_some_and(|s| s == "true");

        if command_exists("systemd-inhibit") {
            if let Ok(out) = run_cmd(&["systemd-inhibit", "--list", "--no-pager"]) {
                let inhibitors = parse_inhibitors(&out);
                let blocking = inhibitors.iter().filter(|i| i.blocks("sleep")).count();
                for (name, count) in [
                    ("Active inhibitors", inhibitors.len()),
                    ("Blocking suspend", blocking),
                ] {
                    report.add_metric(Metric {
                        name: name.into(),
                        value: MetricValue::Integer(i64::try_from(count).unwrap_or(i64::MAX)),
                        unit: None,
                        threshold: None,
                    });
                }
                report.summary = if blocking > 0 {
                    format!("{blocking} inhibitor(s) block suspend")
                } else {
                    "No inhibitor blocks suspend".into()
                };
                for i in &inhibitors {
                    let (severity, effect) = if i.blocks("sleep") {
                        (Severity::Warning, "blocks suspend".to_string())
                    } else if i.blocks("idle") {
                        (
                            Severity::Info,
                            "prevents automatic suspend when idle".into(),
                        )
                    } else if show_all {
                        (
                            Severity::Info,
                            format!("holds a {} lock on {}", i.mode, i.what),
                        )
                    } else {
                        continue;
                    };
                    report.add_finding(Finding {
                        severity,
                        category: "inhibit".into(),
                        message: format!("{} {effect}", i.who),
                        details: Some(i.why.clone()),
                    });
                }
                if blocking > 0 {
                    report.add_recommendation(Recommendation {
                        priority: 2,
                        action: "Close the programs that block suspend.".into(),
                        command: Some("systemd-inhibit --list".into()),
                        explanation: "The system cannot suspend while a block lock is held.".into(),
                    });
                }
            }
        }

        if config
            .extra_args
            .get("wake_sources")
            .is_some_and(|s| s == "true")
        {
            let table = std::fs::read_to_string("/proc/acpi/wakeup").unwrap_or_default();
            let sources = parse_wake_sources(&table);
            if sources.is_empty() {
                report.add_finding(Finding {
                    severity: Severity::Info,
                    category: "wake".into(),
                    message: "No enabled wake sources in /proc/acpi/wakeup.".into(),
                    details: None,
                });
            }
            for (device, node) in sources {
                report.add_finding(Finding {
                    severity: Severity::Info,
                    category: "wake".into(),
                    message: format!("{device} may wake the system"),
                    details: node.map(String::from),
                });
            }
        }

        let wakeup_path = Path::new("/sys/power/wakeup_count");
        if wakeup_path.exists() {
            if let Ok(s) = std::fs::read_to_string(wakeup_path) {
                let count = s.trim().parse::<i64>().unwrap_or(0);
                report.add_metric(Metric {
                    name: "Wakeup count".into(),
                    value: MetricValue::Integer(count),
                    unit: None,
                    threshold: None,
                });
            }
        }

        if report.findings.is_empty() && report.metrics.is_empty() {
            report.add_finding(Finding {
                severity: Severity::Info,
                category: "sleep".into(),
                message: "No inhibitor or wakeup data available (systemd-inhibit or /sys/power)."
                    .into(),
                details: None,
            });
        }

        report.add_recommendation(Recommendation {
            priority: 3,
            action: "See when and why the system last woke up.".into(),
            command: Some("rustwhy wake".into()),
            explanation: "Shows the last wakeups and their cause, if the kernel recorded it."
                .into(),
        });

        report.compute_overall_severity();
        Ok(report)
    }
}

#[cfg(test)]
mod tests {
    use super::{parse_inhibitors, parse_wake_sources};

    #[test]
    fn wake_sources_only_lists_enabled() {
        let table = "Device\tS-state\t  Status   Sysfs node\nGPP3\t  S4\t*disabled\nXHC0\t  S4\t*enabled   pci:0000:0e:00.3\n";
        assert_eq!(
            parse_wake_sources(table),
            vec![("XHC0", Some("pci:0000:0e:00.3"))]
        );
    }

    #[test]
    fn parses_table_without_header_and_footer() {
        let out = "\
WHO            UID  USER  PID    COMM    WHAT       WHY                  MODE
UPower         0    root  841    upowerd sleep      Pause device polling delay
Aeri Player    1000 user  596403 ytm-rs  idle       Playing music        block
Backup         1000 user  42     borg    sleep:idle Läuft noch           block

3 inhibitors listed.
";
        let list = parse_inhibitors(out);
        assert_eq!(list.len(), 3);
        assert!(!list[0].blocks("sleep"));
        assert_eq!(list[1].who, "Aeri Player");
        assert!(list[1].blocks("idle") && !list[1].blocks("sleep"));
        assert!(list[2].blocks("sleep"));
        assert_eq!(list[2].why, "Läuft noch");
        assert!(parse_inhibitors("No inhibitors.\n").is_empty());
    }
}
