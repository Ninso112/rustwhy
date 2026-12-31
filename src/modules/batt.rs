//! Battery drain explanation (battwhy) - power draw, remaining time, wear and consumers.

use crate::core::report::{
    DiagnosticReport, Finding, Metric, MetricValue, Recommendation, Threshold,
};
use crate::core::severity::Severity;
use crate::core::traits::{DiagnosticModule, ModuleConfig};
use crate::utils::{cpu_snapshot, format_duration, list_dir, read_first_line};
use anyhow::Result;
use async_trait::async_trait;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

/// Returns the explain battery drain and power-hungry processes diagnostic module.
#[must_use]
pub fn module() -> Arc<dyn DiagnosticModule> {
    Arc::new(BattModule)
}

struct BattModule;

/// One battery from `/sys/class/power_supply`, converted to W and Wh.
#[derive(Debug, Default)]
struct Battery {
    name: String,
    /// Belongs to a mouse, headset etc. instead of powering the system.
    peripheral: bool,
    status: String,
    percent: Option<i64>,
    power: Option<f64>,
    energy: Option<f64>,
    energy_full: Option<f64>,
    energy_design: Option<f64>,
    cycles: Option<i64>,
}

impl Battery {
    /// Read a power supply directory; `None` if it is not a battery.
    fn read(dir: &Path) -> Option<Self> {
        let text = |file: &str| {
            let line = read_first_line(&dir.join(file)).ok().flatten()?;
            Some(line.trim().to_string())
        };
        let number = |file: &str| text(file)?.parse::<f64>().ok();
        if text("type")? != "Battery" {
            return None;
        }
        // Drivers report either energy (µWh, µW) or charge (µAh, µA), never mixed.
        let volts = number("voltage_now").map(|v| v / 1e6);
        let value = |energy: &str, charge: &str| {
            number(energy)
                .map(|e| e / 1e6)
                .or_else(|| Some(number(charge)? / 1e6 * volts?))
        };
        Some(Self {
            name: dir.file_name()?.to_string_lossy().into_owned(),
            peripheral: text("scope").is_some_and(|s| s == "Device"),
            status: text("status").unwrap_or_else(|| "Unknown".into()),
            percent: text("capacity").and_then(|c| c.parse().ok()),
            // Some drivers report a negative value while discharging.
            power: value("power_now", "current_now")
                .map(f64::abs)
                .filter(|w| *w > 0.0),
            energy: value("energy_now", "charge_now"),
            energy_full: value("energy_full", "charge_full"),
            energy_design: value("energy_full_design", "charge_full_design"),
            cycles: text("cycle_count")
                .and_then(|c| c.parse().ok())
                .filter(|c| *c > 0),
        })
    }

    /// Time until empty while discharging or until full while charging.
    fn time_left(&self) -> Option<Duration> {
        let energy = match self.status.as_str() {
            "Discharging" => self.energy?,
            "Charging" => self.energy_full? - self.energy?,
            _ => return None,
        };
        let minutes = (energy / self.power? * 60.0).round();
        Duration::try_from_secs_f64(minutes * 60.0).ok()
    }

    /// Remaining share of the original capacity in percent.
    fn health(&self) -> Option<f64> {
        let design = self.energy_design.filter(|d| *d > 0.0)?;
        Some(self.energy_full? / design * 100.0)
    }
}

/// Screen brightness in percent, if a backlight is exposed.
fn brightness() -> Option<f64> {
    let dir = list_dir(Path::new("/sys/class/backlight"))
        .ok()?
        .into_iter()
        .next()?;
    let read = |file: &str| -> Option<f64> {
        read_first_line(&dir.join(file))
            .ok()
            .flatten()?
            .trim()
            .parse()
            .ok()
    };
    let max = read("max_brightness").filter(|m| *m > 0.0)?;
    Some(read("brightness")? / max * 100.0)
}

fn metric(report: &mut DiagnosticReport, name: String, value: MetricValue, unit: Option<&str>) {
    report.add_metric(Metric {
        name,
        value,
        unit: unit.map(String::from),
        threshold: None,
    });
}

fn add_battery(report: &mut DiagnosticReport, battery: &Battery, detailed: bool) {
    let name = &battery.name;
    metric(
        report,
        format!("{name} status"),
        MetricValue::Text(battery.status.clone()),
        None,
    );
    if let Some(percent) = battery.percent {
        report.add_metric(Metric {
            name: format!("{name} capacity"),
            value: MetricValue::Integer(percent),
            unit: Some("%".into()),
            threshold: Some(Threshold {
                warning: 20.0,
                critical: 10.0,
            }),
        });
        if percent < 20 && battery.status != "Charging" {
            report.add_finding(Finding {
                severity: if percent < 10 {
                    Severity::Warning
                } else {
                    Severity::Info
                },
                category: "batt".into(),
                message: format!("{name} is at {percent}%"),
                details: Some("Charge it soon.".into()),
            });
        }
    }
    if battery.peripheral {
        return;
    }

    if let Some(watts) = battery.power {
        metric(
            report,
            format!("{name} power"),
            MetricValue::Float(watts),
            Some("W"),
        );
    }
    if let Some(left) = battery.time_left() {
        let label = if battery.status == "Charging" {
            "time until full"
        } else {
            "time left"
        };
        metric(
            report,
            format!("{name} {label}"),
            MetricValue::Text(format_duration(left)),
            None,
        );
    }
    if let Some(health) = battery.health() {
        metric(
            report,
            format!("{name} health"),
            MetricValue::Float(health),
            Some("%"),
        );
        if health < 80.0 {
            report.add_finding(Finding {
                severity: Severity::Warning,
                category: "wear".into(),
                message: format!(
                    "{name} is worn: it holds only {health:.0}% of its original capacity"
                ),
                details: Some(
                    "It runs empty faster no matter what you do; replacing it helps.".into(),
                ),
            });
        }
    }
    if detailed {
        for (label, value) in [
            ("energy now", battery.energy),
            ("energy when full", battery.energy_full),
            ("energy when new", battery.energy_design),
        ] {
            if let Some(wh) = value {
                metric(
                    report,
                    format!("{name} {label}"),
                    MetricValue::Float(wh),
                    Some("Wh"),
                );
            }
        }
        if let Some(cycles) = battery.cycles {
            metric(
                report,
                format!("{name} charge cycles"),
                MetricValue::Integer(cycles),
                None,
            );
        }
    }
}

/// Name what draws power while the system runs on battery.
fn explain_drain(report: &mut DiagnosticReport, watts: Option<f64>) {
    let cpu = cpu_snapshot(3);
    if let Some(watts) = watts {
        report.summary = format!("Running on battery, drawing {watts:.1} W");
    }
    if cpu.top.is_empty() {
        report.add_finding(Finding {
            severity: Severity::Info,
            category: "drain".into(),
            message: format!("No program keeps the CPU busy (load {:.0}%)", cpu.usage),
            details: Some("The rest goes to screen, radio and hardware.".into()),
        });
    } else {
        let names: Vec<String> = cpu
            .top
            .iter()
            .map(|(name, usage)| format!("{name} ({usage:.0}%)"))
            .collect();
        report.add_finding(Finding {
            severity: Severity::Info,
            category: "drain".into(),
            message: format!("Programs using the CPU: {}", names.join(", ")),
            details: Some("Close what you do not need; 100% equals one core.".into()),
        });
    }
    if let Some(percent) = brightness() {
        metric(
            report,
            "Screen brightness".into(),
            MetricValue::Float(percent),
            Some("%"),
        );
        if percent > 70.0 {
            report.add_finding(Finding {
                severity: Severity::Info,
                category: "drain".into(),
                message: format!("The screen is bright ({percent:.0}%)"),
                details: Some("The screen is often the largest consumer; dimming helps.".into()),
            });
        }
    }
    report.add_recommendation(Recommendation {
        priority: 3,
        action: "Measure the consumption of single devices and programs.".into(),
        command: Some("sudo powertop".into()),
        explanation: "powertop also lists settings that save power.".into(),
    });
}

#[async_trait]
impl DiagnosticModule for BattModule {
    fn name(&self) -> &'static str {
        "batt"
    }

    fn description(&self) -> &'static str {
        "Explain battery drain and power-hungry processes"
    }

    async fn run(&self, config: &ModuleConfig) -> Result<DiagnosticReport> {
        let mut report = DiagnosticReport::new("batt", "Battery diagnostics");
        let detailed = config
            .extra_args
            .get("detailed")
            .is_some_and(|s| s == "true");
        let batteries: Vec<Battery> = list_dir(Path::new("/sys/class/power_supply"))
            .unwrap_or_default()
            .iter()
            .filter_map(|dir| Battery::read(dir))
            .collect();

        if batteries.is_empty() {
            report.summary = "No battery".into();
            report.add_finding(Finding {
                severity: Severity::Info,
                category: "batt".into(),
                message: "No battery found in /sys/class/power_supply.".into(),
                details: Some("This is normal on desktops.".into()),
            });
            return Ok(report);
        }

        for battery in &batteries {
            add_battery(&mut report, battery, detailed);
        }
        let draining: Vec<&Battery> = batteries
            .iter()
            .filter(|b| !b.peripheral && b.status == "Discharging")
            .collect();
        if draining.is_empty() {
            report.summary = "Not running on battery".into();
        } else {
            let watts: f64 = draining.iter().filter_map(|b| b.power).sum();
            explain_drain(&mut report, (watts > 0.0).then_some(watts));
        }

        report.compute_overall_severity();
        Ok(report)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn battery(files: &[(&str, &str)]) -> Option<Battery> {
        let dir = tempfile::tempdir().unwrap();
        for (file, content) in files {
            std::fs::write(dir.path().join(file), format!("{content}\n")).unwrap();
        }
        Battery::read(dir.path())
    }

    #[test]
    fn energy_based_battery() {
        let b = battery(&[
            ("type", "Battery"),
            ("status", "Discharging"),
            ("capacity", "60"),
            ("power_now", "12000000"),
            ("energy_now", "30000000"),
            ("energy_full", "35000000"),
            ("energy_full_design", "50000000"),
        ])
        .unwrap();
        assert_eq!(b.time_left(), Some(Duration::from_secs(150 * 60)));
        assert!((b.health().unwrap() - 70.0).abs() < 0.01);
        let mut report = DiagnosticReport::new("batt", "");
        add_battery(&mut report, &b, true);
        assert_eq!(report.overall_severity, Severity::Warning);
        assert!(report.findings[0].message.contains("70%"));
    }

    #[test]
    fn charge_based_battery_with_negative_current() {
        let b = battery(&[
            ("type", "Battery"),
            ("status", "Charging"),
            ("voltage_now", "10000000"),
            ("current_now", "-2000000"),
            ("charge_now", "1000000"),
            ("charge_full", "3000000"),
        ])
        .unwrap();
        assert!((b.power.unwrap() - 20.0).abs() < 0.01);
        assert_eq!(b.time_left(), Some(Duration::from_secs(3600)));
        assert_eq!(b.health(), None);
    }

    #[test]
    fn peripherals_and_chargers() {
        assert!(battery(&[("type", "Mains")]).is_none());
        let mouse = battery(&[("type", "Battery"), ("scope", "Device"), ("capacity", "5")]);
        let mouse = mouse.unwrap();
        assert!(mouse.peripheral);
        assert_eq!(mouse.time_left(), None);
        let idle = battery(&[
            ("type", "Battery"),
            ("status", "Discharging"),
            ("power_now", "0"),
            ("energy_now", "30000000"),
        ]);
        assert_eq!(idle.unwrap().time_left(), None);
    }
}
