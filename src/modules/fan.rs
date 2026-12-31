//! Fan activity explanation (fanwhy) - hwmon fan speeds, correlation with temp.

use super::temp::read_hwmon_temps;
use crate::core::report::{DiagnosticReport, Finding, Metric, MetricValue};
use crate::core::severity::Severity;
use crate::core::traits::{DiagnosticModule, ModuleConfig};
use crate::utils::{cpu_snapshot, list_dir, read_first_line, CpuSnapshot};
use anyhow::Result;
use async_trait::async_trait;
use std::path::Path;
use std::sync::Arc;

/// Returns the explain fan activity and correlate with temperature/load diagnostic module.
#[must_use]
pub fn module() -> Arc<dyn DiagnosticModule> {
    Arc::new(FanModule)
}

struct FanModule;

/// Explain from the hottest sensor and the CPU load why fans are spinning.
fn explain(hottest: &(String, i32), cpu: &CpuSnapshot) -> (String, String) {
    let (sensor, temp) = hottest;
    let busy = cpu.usage >= 30.0;
    let is_gpu = ["amdgpu", "nouveau", "nvidia", "radeon", "i915", "xe "]
        .iter()
        .any(|chip| sensor.starts_with(chip));
    let load = match cpu.top.first() {
        Some((name, usage)) => format!(
            "CPU load is {:.0}%, mostly {name} ({usage:.0}% of one core).",
            cpu.usage
        ),
        None => format!("CPU load is {:.0}%.", cpu.usage),
    };
    if *temp < 60 {
        return (
            format!("No heat behind the fan speed: the hottest sensor is {sensor} at {temp}°C"),
            format!("{load} The speed then comes from the fan curve in the BIOS/UEFI or driver."),
        );
    }
    let level = if *temp >= 80 { "hot" } else { "warm" };
    let reason = if is_gpu {
        "The GPU is the hottest part; see 'rustwhy gpu'."
    } else if busy {
        "The load explains the heat."
    } else if *temp >= 80 {
        "That is little load for this heat: check dust, airflow and thermal paste."
    } else {
        "The system may still be cooling down after load."
    };
    (
        format!("Fans are cooling a {level} system: {sensor} is at {temp}°C"),
        format!("{load} {reason}"),
    )
}

fn read_hwmon_fans() -> Vec<(String, u64)> {
    let mut out = Vec::new();
    let hwmon = Path::new("/sys/class/hwmon");
    if !hwmon.exists() {
        return out;
    }
    let Ok(entries) = list_dir(hwmon) else {
        return out;
    };
    for entry in entries {
        let name_path = entry.join("name");
        let name = read_first_line(&name_path)
            .ok()
            .flatten()
            .unwrap_or_else(|| {
                entry
                    .file_name()
                    .map(|o| o.to_string_lossy().into_owned())
                    .unwrap_or_default()
            });
        for fan_entry in list_dir(&entry).unwrap_or_default() {
            let fname = fan_entry
                .file_name()
                .map(|o| o.to_string_lossy().into_owned())
                .unwrap_or_default();
            if fname.starts_with("fan") && fname.ends_with("_input") {
                if let Ok(Some(s)) = read_first_line(&fan_entry) {
                    if let Ok(rpm) = s.trim().parse::<u64>() {
                        let label = format!("{} {}", name, fname.replace("_input", ""));
                        out.push((label, rpm));
                    }
                }
            }
        }
    }
    out
}

#[async_trait]
impl DiagnosticModule for FanModule {
    fn name(&self) -> &'static str {
        "fan"
    }

    fn description(&self) -> &'static str {
        "Explain fan activity and correlate with temperature/load"
    }

    async fn run(&self, config: &ModuleConfig) -> Result<DiagnosticReport> {
        let mut report = DiagnosticReport::new("fan", "Fan diagnostics");
        let threshold = config
            .extra_args
            .get("threshold")
            .and_then(|s| s.parse::<u64>().ok());

        let fans = read_hwmon_fans();
        if fans.is_empty() {
            report.add_finding(Finding {
                severity: Severity::Info,
                category: "fan".into(),
                message: "No fan sensors found under /sys/class/hwmon.".into(),
                details: Some("Some laptops expose fans via ACPI or other interfaces.".into()),
            });
            return Ok(report);
        }

        for (label, rpm) in &fans {
            report.add_metric(Metric {
                name: label.clone(),
                value: MetricValue::Integer(i64::try_from(*rpm).unwrap_or(i64::MAX)),
                unit: Some("RPM".into()),
                threshold: None,
            });
        }

        if let Some(rpm_threshold) = threshold {
            for (label, rpm) in &fans {
                if *rpm > rpm_threshold {
                    report.add_finding(Finding {
                        severity: Severity::Info,
                        category: "fan".into(),
                        message: format!(
                            "{label} running at {rpm} RPM (above {rpm_threshold} RPM threshold)"
                        ),
                        details: Some("High fan speed usually indicates thermal load.".into()),
                    });
                }
            }
        }

        if fans.iter().all(|(_, rpm)| *rpm == 0) {
            report.summary = "All fans are off".into();
        } else if let Some(hottest) = read_hwmon_temps()
            .into_iter()
            // Graphics memory is at 60 to 70°C even when idle and says nothing about the load.
            .filter(|(sensor, _)| sensor != "amdgpu mem")
            .max_by_key(|t| t.1)
        {
            let cpu = cpu_snapshot(1);
            report.add_metric(Metric {
                name: format!("Hottest sensor ({})", hottest.0),
                value: MetricValue::Integer(i64::from(hottest.1)),
                unit: Some("°C".into()),
                threshold: None,
            });
            report.add_metric(Metric {
                name: "CPU load".into(),
                value: MetricValue::Float(f64::from(cpu.usage)),
                unit: Some("%".into()),
                threshold: None,
            });
            let (message, details) = explain(&hottest, &cpu);
            report.summary.clone_from(&message);
            report.add_finding(Finding {
                severity: Severity::Info,
                category: "cause".into(),
                message,
                details: Some(details),
            });
        }

        report.compute_overall_severity();
        Ok(report)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cpu(usage: f32) -> CpuSnapshot {
        CpuSnapshot {
            usage,
            top: vec![("java".into(), 800.0)],
        }
    }

    #[test]
    fn explains_load_dust_gpu_and_fan_curve() {
        let case = |sensor: &str, temp, load| explain(&(sensor.into(), temp), &cpu(load));
        let (message, details) = case("k10temp Tctl", 85, 90.0);
        assert!(message.contains("hot system") && details.contains("mostly java"));
        assert!(case("k10temp Tctl", 85, 5.0).1.contains("dust"));
        assert!(case("amdgpu junction", 85, 5.0).1.contains("rustwhy gpu"));
        assert!(case("k10temp Tctl", 45, 5.0).1.contains("fan curve"));
    }
}
