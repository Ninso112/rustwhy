//! Boot performance analysis (bootwhy) - systemd-analyze, slow services, boot chain.

use crate::core::report::{DiagnosticReport, Finding, Metric, MetricValue, Recommendation};
use crate::core::severity::Severity;
use crate::core::traits::{DiagnosticModule, ModuleConfig};
use crate::utils::{command_exists, run_cmd};
use anyhow::Result;
use async_trait::async_trait;
use std::sync::Arc;

/// Returns the analyze boot performance and slow services via systemd diagnostic module.
#[must_use]
pub fn module() -> Arc<dyn DiagnosticModule> {
    Arc::new(BootModule)
}

struct BootModule;

/// Parse the leading systemd time span of `s` ("1min 2.345s foo") into seconds and the rest.
fn parse_time_span(s: &str) -> Option<(f64, &str)> {
    let mut rest = s.trim_start();
    let mut total = None;
    while let Some(token) = rest.split_whitespace().next() {
        let unit_at = token
            .find(|c: char| !c.is_ascii_digit() && c != '.')
            .unwrap_or(token.len());
        let factor = match &token[unit_at..] {
            "us" | "µs" => 0.000_001,
            "ms" => 0.001,
            "s" => 1.0,
            "min" => 60.0,
            "h" => 3600.0,
            _ => break,
        };
        let Ok(value) = token[..unit_at].parse::<f64>() else {
            break;
        };
        *total.get_or_insert(0.0) += value * factor;
        rest = rest[token.len()..].trim_start();
    }
    total.map(|t| (t, rest))
}

/// Parse `systemd-analyze time` into the total and its phases (firmware, kernel, ...).
fn parse_boot_time(out: &str) -> Option<(f64, Vec<(String, f64)>)> {
    let line = out.lines().find(|l| l.contains(" = "))?;
    let (phases, total) = line.rsplit_once(" = ")?;
    let (total, _) = parse_time_span(total)?;
    let phases = phases
        .trim_start_matches("Startup finished in ")
        .split(" + ")
        .filter_map(|p| {
            let (secs, name) = parse_time_span(p)?;
            Some((name.trim_matches(['(', ')']).to_string(), secs))
        })
        .collect();
    Some((total, phases))
}

/// Parse a `systemd-analyze blame` line into seconds and service name.
fn parse_blame_line(line: &str) -> Option<(f64, &str)> {
    let (secs, unit) = parse_time_span(line)?;
    Some((secs, unit.trim().strip_suffix(".service")?))
}

#[async_trait]
impl DiagnosticModule for BootModule {
    fn name(&self) -> &'static str {
        "boot"
    }

    fn description(&self) -> &'static str {
        "Analyze boot performance and slow services via systemd"
    }

    fn is_available(&self) -> bool {
        command_exists("systemd-analyze")
    }

    async fn run(&self, config: &ModuleConfig) -> Result<DiagnosticReport> {
        let mut report = DiagnosticReport::new("boot", "Boot analysis (systemd)");

        if !command_exists("systemd-analyze") {
            report.add_finding(Finding {
                severity: Severity::Warning,
                category: "boot".into(),
                message: "systemd-analyze not found; boot analysis requires systemd.".into(),
                details: Some("Install systemd or run on a systemd-based distribution.".into()),
            });
            return Ok(report);
        }

        // systemd-analyze time
        if let Ok(out) = run_cmd(&["systemd-analyze", "time"]) {
            if let Some((secs, phases)) = parse_boot_time(&out) {
                report.add_metric(Metric {
                    name: "Total boot time".into(),
                    value: MetricValue::Float(secs),
                    unit: Some("s".into()),
                    threshold: Some(crate::core::report::Threshold {
                        warning: 15.0,
                        critical: 30.0,
                    }),
                });
                for (name, phase_secs) in &phases {
                    report.add_metric(Metric {
                        name: format!("Boot phase {name}"),
                        value: MetricValue::Float(*phase_secs),
                        unit: Some("s".into()),
                        threshold: None,
                    });
                }
                if secs > 30.0 {
                    let slowest = phases.iter().max_by(|a, b| a.1.total_cmp(&b.1));
                    report.add_finding(Finding {
                        severity: Severity::Warning,
                        category: "boot".into(),
                        message: slowest.map_or_else(
                            || format!("Boot took {secs:.1}s"),
                            |(name, s)| {
                                format!("Boot took {secs:.1}s; slowest phase is {name} ({s:.1}s)")
                            },
                        ),
                        details: Some(
                            match slowest.map(|(name, _)| name.as_str()) {
                                Some("firmware" | "loader") => {
                                    "Spent before Linux starts: check BIOS/UEFI settings and the boot menu timeout."
                                }
                                _ => "Run 'systemd-analyze blame' to see slow units.",
                            }
                            .into(),
                        ),
                    });
                }
            }
        }

        // systemd-analyze blame – slow services (>1s)
        let top_n = config.top_n;
        if let Ok(out) = run_cmd(&["systemd-analyze", "blame", "--no-pager"]) {
            let mut entries: Vec<(f64, &str)> = out
                .lines()
                .filter_map(parse_blame_line)
                .filter(|(secs, _)| *secs >= 1.0)
                .collect();
            entries.sort_by(|a, b| b.0.total_cmp(&a.0));
            for (secs, name) in entries.into_iter().take(top_n) {
                report.add_finding(Finding {
                    severity: if secs > 5.0 {
                        Severity::Warning
                    } else {
                        Severity::Info
                    },
                    category: "service".into(),
                    message: format!("{name} took {secs:.2}s to start"),
                    details: Some(format!(
                        "Consider masking or disabling if not needed: systemctl disable {name}.service"
                    )),
                });
            }
        }

        if config
            .extra_args
            .get("critical")
            .is_some_and(|s| s == "true")
        {
            if let Ok(out) = run_cmd(&["systemd-analyze", "critical-chain", "--no-pager"]) {
                // The chain follows the two explanatory lines and a blank one.
                for line in out.lines().skip_while(|l| !l.is_empty()).skip(1) {
                    let unit = line.trim_start_matches([' ', '└', '├', '─', '│']);
                    if !unit.is_empty() {
                        report.add_finding(Finding {
                            severity: Severity::Info,
                            category: "critical-chain".into(),
                            message: unit.to_string(),
                            details: None,
                        });
                    }
                }
            }
        }

        if report.findings.is_empty() && report.metrics.is_empty() {
            report.summary = "Boot time within normal range; no slow services reported.".into();
        } else if report.overall_severity == Severity::Ok {
            report.add_recommendation(Recommendation {
                priority: 2,
                action:
                    "Review slow services with 'systemd-analyze blame' and disable unneeded ones."
                        .into(),
                command: Some("systemctl list-unit-files --state=enabled".into()),
                explanation: "Reducing enabled services can speed up boot.".into(),
            });
        }

        report.compute_overall_severity();
        Ok(report)
    }
}

#[cfg(test)]
mod tests {
    use super::{parse_blame_line, parse_boot_time};

    fn close(a: f64, b: f64) -> bool {
        (a - b).abs() < 1e-6
    }

    #[test]
    fn total_is_the_sum_not_the_first_phase() {
        let out = "Startup finished in 14.546s (firmware) + 5.912s (loader) + 6.579s (kernel) + 3.134s (userspace) = 30.172s \ngraphical.target reached after 3.111s in userspace.\n";
        let (total, phases) = parse_boot_time(out).unwrap();
        assert!(close(total, 30.172));
        assert_eq!(phases.len(), 4);
        assert_eq!(phases[0].0, "firmware");
        assert!(close(phases[3].1, 3.134));
    }

    #[test]
    fn minutes_and_milliseconds() {
        let out = "Startup finished in 900ms (kernel) + 1min 2.100s (userspace) = 1min 3.000s";
        let (total, phases) = parse_boot_time(out).unwrap();
        assert!(close(total, 63.0));
        assert!(close(phases[0].1, 0.9));
        assert!(close(phases[1].1, 62.1));
    }

    #[test]
    fn blame_lines() {
        let (secs, name) = parse_blame_line(" 1min 2.500s foo bar.service").unwrap();
        assert!(close(secs, 62.5));
        assert_eq!(name, "foo bar");
        assert!(close(
            parse_blame_line("  153ms a.service").unwrap().0,
            0.153
        ));
        assert!(parse_blame_line("1.2s dev-sda.device").is_none());
    }
}
