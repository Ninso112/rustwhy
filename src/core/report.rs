//! Diagnostic report structures for module output.

use crate::core::severity::Severity;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

/// Top-level report produced by a diagnostic module.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiagnosticReport {
    /// Module name that produced this report.
    pub module: String,
    /// When the report was generated.
    pub timestamp: DateTime<Utc>,
    /// Overall severity (worst of all findings).
    pub overall_severity: Severity,
    /// Short human-readable summary.
    pub summary: String,
    /// Individual findings.
    pub findings: Vec<Finding>,
    /// Recommended actions.
    pub recommendations: Vec<Recommendation>,
    /// Numeric/text metrics (e.g. CPU %, load).
    pub metrics: Vec<Metric>,
    /// Optional raw data for debugging or scripting.
    pub raw_data: Option<serde_json::Value>,
}

/// A single finding (observation) from the diagnostic.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Finding {
    pub severity: Severity,
    pub category: String,
    pub message: String,
    pub details: Option<String>,
}

/// A recommended action for the user.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Recommendation {
    /// 1 = highest priority.
    pub priority: u8,
    pub action: String,
    pub command: Option<String>,
    pub explanation: String,
}

/// A named metric with optional unit and thresholds.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Metric {
    pub name: String,
    pub value: MetricValue,
    pub unit: Option<String>,
    pub threshold: Option<Threshold>,
}

/// Value of a metric (supports multiple types).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(untagged)]
pub enum MetricValue {
    Integer(i64),
    Float(f64),
    Text(String),
    Boolean(bool),
    List(Vec<String>),
}

/// Warning and critical thresholds for numeric metrics.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Threshold {
    pub warning: f64,
    pub critical: f64,
}

impl DiagnosticReport {
    /// Build a report with the given module name and summary; other fields default.
    pub fn new(module: impl Into<String>, summary: impl Into<String>) -> Self {
        Self {
            module: module.into(),
            timestamp: Utc::now(),
            overall_severity: Severity::Ok,
            summary: summary.into(),
            findings: Vec::new(),
            recommendations: Vec::new(),
            metrics: Vec::new(),
            raw_data: None,
        }
    }

    /// Set overall severity from the maximum of findings.
    pub fn compute_overall_severity(&mut self) {
        self.overall_severity = self
            .findings
            .iter()
            .map(|f| f.severity)
            .fold(Severity::Ok, Severity::max);
    }

    /// Add a finding and optionally recompute overall severity.
    pub fn add_finding(&mut self, finding: Finding) {
        self.overall_severity = self.overall_severity.max(finding.severity);
        self.findings.push(finding);
    }

    /// Drop everything except findings that need attention (`--quiet`).
    pub fn keep_only_problems(&mut self) {
        self.findings.retain(|f| f.severity >= Severity::Warning);
        self.metrics.clear();
        self.recommendations.clear();
    }

    /// Add a recommendation.
    pub fn add_recommendation(&mut self, rec: Recommendation) {
        self.recommendations.push(rec);
    }

    /// Add a metric.
    pub fn add_metric(&mut self, metric: Metric) {
        self.metrics.push(metric);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn new_report_defaults() {
        let report = DiagnosticReport::new("cpu", "ok");
        assert_eq!(report.module, "cpu");
        assert_eq!(report.summary, "ok");
        assert_eq!(report.overall_severity, Severity::Ok);
        assert!(report.findings.is_empty());
        assert!(report.recommendations.is_empty());
        assert!(report.metrics.is_empty());
    }

    #[test]
    fn add_finding_raises_severity() {
        let mut report = DiagnosticReport::new("cpu", "ok");
        report.add_finding(Finding {
            severity: Severity::Warning,
            category: "cpu".into(),
            message: "high".into(),
            details: None,
        });
        assert_eq!(report.overall_severity, Severity::Warning);
        assert_eq!(report.findings.len(), 1);
    }

    #[test]
    fn keep_only_problems_drops_info() {
        let mut report = DiagnosticReport::new("cpu", "ok");
        for severity in [Severity::Info, Severity::Warning] {
            report.add_finding(Finding {
                severity,
                category: "cpu".into(),
                message: "m".into(),
                details: None,
            });
        }
        report.keep_only_problems();
        assert_eq!(report.findings.len(), 1);
        assert_eq!(report.overall_severity, Severity::Warning);
    }

    #[test]
    fn compute_overall_severity_picks_max() {
        let mut report = DiagnosticReport::new("cpu", "ok");
        report.add_finding(Finding {
            severity: Severity::Info,
            category: "cpu".into(),
            message: "info".into(),
            details: None,
        });
        report.add_finding(Finding {
            severity: Severity::Critical,
            category: "cpu".into(),
            message: "crit".into(),
            details: None,
        });
        report.compute_overall_severity();
        assert_eq!(report.overall_severity, Severity::Critical);
    }
}
