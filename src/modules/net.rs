//! Network diagnostics (netwhy) - where latency, packet loss and DNS problems arise.

use crate::core::report::{
    DiagnosticReport, Finding, Metric, MetricValue, Recommendation, Threshold,
};
use crate::core::severity::Severity;
use crate::core::traits::{DiagnosticModule, ModuleConfig};
use crate::utils::{command_exists, format_bytes};
use anyhow::Result;
use async_trait::async_trait;
use std::net::Ipv4Addr;
use std::process::Command;
use std::sync::Arc;
use std::time::Instant;

/// Returns the diagnose network issues: connectivity, DNS, interfaces diagnostic module.
#[must_use]
pub fn module() -> Arc<dyn DiagnosticModule> {
    Arc::new(NetModule)
}

struct NetModule;

/// Result of pinging one host.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Ping {
    loss_percent: f64,
    avg_ms: Option<f64>,
}

impl Ping {
    fn answered(self) -> bool {
        self.loss_percent < 100.0
    }
}

/// Parse the statistics `ping` prints at the end (in the C locale).
fn parse_ping(out: &str) -> Option<Ping> {
    let (before, _) = out.split_once("% packet loss")?;
    let loss_percent = before.rsplit(' ').next()?.parse().ok()?;
    // rtt min/avg/max/mdev = 12.6/15.5/18.3/2.8 ms
    let avg_ms = out
        .lines()
        .find(|l| l.contains("min/avg/max"))
        .and_then(|l| l.split_once("= ")?.1.split('/').nth(1)?.parse().ok());
    Some(Ping {
        loss_percent,
        avg_ms,
    })
}

fn ping(host: &str, count: &str) -> Option<Ping> {
    let output = Command::new("ping")
        .env("LC_ALL", "C")
        .args(["-c", count, "-W", "2", "--", host])
        .output()
        .ok()?;
    parse_ping(&String::from_utf8_lossy(&output.stdout))
}

/// The IPv4 default gateway from `/proc/net/route` with the lowest metric.
fn parse_gateway(routes: &str) -> Option<Ipv4Addr> {
    routes
        .lines()
        .skip(1)
        .filter_map(|line| {
            let fields: Vec<&str> = line.split_whitespace().collect();
            let gateway = u32::from_str_radix(fields.get(2)?, 16).ok()?;
            let metric: u32 = fields.get(6)?.parse().ok()?;
            let is_default = fields[1] == "00000000" && fields.get(7) == Some(&"00000000");
            // The kernel prints the address in memory order.
            (is_default && gateway != 0).then(|| (metric, Ipv4Addr::from(gateway.to_ne_bytes())))
        })
        .min_by_key(|(metric, _)| *metric)
        .map(|(_, gateway)| gateway)
}

/// Compare the target with the router to tell where a problem arises.
fn locate_problem(host: &str, target: Ping, router: Option<Ping>) -> Option<(String, String)> {
    let local = "The problem starts between this computer and the router: check cable, WiFi signal and router.";
    let beyond =
        "The router answers fine, so the cause lies beyond it: provider, route or the host itself.";
    let router_ok = router.is_some_and(|r| r.loss_percent == 0.0);

    if !target.answered() {
        return Some(match router {
            Some(r) if r.answered() => (
                format!("{host} does not answer, but your router does"),
                format!("{beyond} Some hosts also ignore ping."),
            ),
            Some(_) => (
                format!("Neither {host} nor your router answers"),
                local.into(),
            ),
            None => (
                format!("{host} does not answer and there is no IPv4 default route"),
                "No router is configured: check the connection and DHCP.".into(),
            ),
        });
    }
    if target.loss_percent > 0.0 {
        let place = match router {
            Some(r) if r.answered() && r.loss_percent > 0.0 => local,
            _ if router_ok => beyond,
            _ => "Your router does not answer ping, so the place cannot be narrowed down.",
        };
        return Some((
            format!(
                "{:.0}% of the packets to {host} got lost",
                target.loss_percent
            ),
            place.into(),
        ));
    }
    let avg = target.avg_ms.filter(|ms| *ms > 100.0)?;
    let place = match router.and_then(|r| r.avg_ms) {
        Some(ms) if ms > 30.0 => {
            format!("The router alone already takes {ms:.0} ms. {local}")
        }
        Some(_) => beyond.into(),
        None => "Your router does not answer ping, so the place cannot be narrowed down.".into(),
    };
    Some((format!("High latency to {host} ({avg:.0} ms)"), place))
}

/// Returns whether a problem on the way to a reachable address was found.
fn check_connection(report: &mut DiagnosticReport, host: &str, count: &str) -> bool {
    if !command_exists("ping") {
        report.add_finding(Finding {
            severity: Severity::Info,
            category: "connectivity".into(),
            message: "ping is not installed; latency and packet loss were not measured.".into(),
            details: None,
        });
        return false;
    }
    let gateway = std::fs::read_to_string("/proc/net/route")
        .ok()
        .and_then(|routes| parse_gateway(&routes));
    // At the same time, so that both see the same conditions.
    let (target, router) = std::thread::scope(|scope| {
        let router = scope.spawn(|| gateway.and_then(|ip| ping(&ip.to_string(), count)));
        (ping(host, count), router.join().ok().flatten())
    });

    let router_name = gateway.map_or_else(String::new, |ip| format!("Router {ip}"));
    for (name, result) in [(host, target), (router_name.as_str(), router)] {
        let Some(result) = result else { continue };
        if let Some(avg) = result.avg_ms {
            report.add_metric(Metric {
                name: format!("{name} latency (avg)"),
                value: MetricValue::Float(avg),
                unit: Some("ms".into()),
                threshold: Some(Threshold {
                    warning: 100.0,
                    critical: 500.0,
                }),
            });
        }
        report.add_metric(Metric {
            name: format!("{name} packet loss"),
            value: MetricValue::Float(result.loss_percent),
            unit: Some("%".into()),
            threshold: None,
        });
    }

    let problem = match target {
        Some(target) => locate_problem(host, target, router),
        None => Some((
            format!("Could not ping {host}"),
            "The name cannot be resolved or there is no route to it.".into(),
        )),
    };
    let Some((message, details)) = problem else {
        if let Some(avg) = target.and_then(|t| t.avg_ms) {
            report.summary = format!("Connection is fine ({avg:.0} ms, no packet loss)");
        }
        return false;
    };
    report.summary.clone_from(&message);
    report.add_finding(Finding {
        severity: Severity::Warning,
        category: "connectivity".into(),
        message,
        details: Some(details),
    });
    target.is_some()
}

fn check_dns_resolution(report: &mut DiagnosticReport, host: &str) {
    let hostname = if host.parse::<std::net::IpAddr>().is_ok() {
        "google.com"
    } else {
        host
    };
    let start = Instant::now();
    let Ok(output) = Command::new("getent").args(["hosts", hostname]).output() else {
        report.add_finding(Finding {
            severity: Severity::Info,
            category: "dns".into(),
            message: "Could not verify DNS (getent not available).".into(),
            details: None,
        });
        return;
    };
    let elapsed_ms = start.elapsed().as_secs_f64() * 1000.0;
    let resolved = String::from_utf8_lossy(&output.stdout);
    let Some(address) = resolved.split_whitespace().next() else {
        report.add_finding(Finding {
            severity: Severity::Warning,
            category: "dns".into(),
            message: format!("DNS cannot resolve {hostname}"),
            details: Some(
                "If ping to an IP address works, only DNS is broken: check 'resolvectl status' or /etc/resolv.conf."
                    .into(),
            ),
        });
        return;
    };
    report.add_metric(Metric {
        name: format!("DNS {hostname}"),
        value: MetricValue::Text(address.to_string()),
        unit: None,
        threshold: None,
    });
    report.add_metric(Metric {
        name: "DNS lookup time".into(),
        value: MetricValue::Float(elapsed_ms),
        unit: Some("ms".into()),
        threshold: None,
    });
    if elapsed_ms > 500.0 {
        report.add_finding(Finding {
            severity: Severity::Warning,
            category: "dns".into(),
            message: format!("DNS is slow ({elapsed_ms:.0} ms for {hostname})"),
            details: Some("Websites open with a delay; try another DNS server.".into()),
        });
    }
}

/// Counters of one interface from `/proc/net/dev`.
#[derive(Debug, PartialEq)]
struct Interface<'a> {
    name: &'a str,
    rx_bytes: u64,
    tx_bytes: u64,
    packets: u64,
    /// Broken or dropped packets.
    bad: u64,
}

fn parse_interfaces(dev: &str) -> Vec<Interface<'_>> {
    dev.lines()
        .filter_map(|line| {
            let (name, counters) = line.split_once(':')?;
            let n: Vec<u64> = counters
                .split_whitespace()
                .map_while(|c| c.parse().ok())
                .collect();
            (n.len() >= 12).then(|| Interface {
                name: name.trim(),
                rx_bytes: n[0],
                tx_bytes: n[8],
                packets: n[1] + n[9],
                bad: n[2] + n[3] + n[10] + n[11],
            })
        })
        .filter(|i| i.name != "lo" && i.rx_bytes + i.tx_bytes > 0)
        .collect()
}

/// Signal level in dBm per WiFi interface from `/proc/net/wireless`.
fn parse_wifi_signal(wireless: &str) -> Vec<(&str, f64)> {
    wireless
        .lines()
        .filter_map(|line| {
            let (name, values) = line.split_once(':')?;
            let level = values.split_whitespace().nth(2)?;
            let dbm: f64 = level.trim_end_matches('.').parse().ok()?;
            (dbm < 0.0).then_some((name.trim(), dbm))
        })
        .collect()
}

fn check_interfaces(report: &mut DiagnosticReport) {
    let dev = std::fs::read_to_string("/proc/net/dev").unwrap_or_default();
    for interface in parse_interfaces(&dev) {
        let name = interface.name;
        for (kind, bytes) in [
            ("received", interface.rx_bytes),
            ("sent", interface.tx_bytes),
        ] {
            report.add_metric(Metric {
                name: format!("{name} {kind}"),
                value: MetricValue::Text(format_bytes(bytes)),
                unit: None,
                threshold: None,
            });
        }
        #[allow(clippy::cast_precision_loss)]
        let percent = interface.bad as f64 / interface.packets.max(1) as f64 * 100.0;
        if percent >= 0.1 && interface.bad >= 100 {
            report.add_finding(Finding {
                severity: Severity::Warning,
                category: "interface".into(),
                message: format!("{name}: {percent:.1}% of the packets were broken or dropped"),
                details: Some(
                    "Counted since boot. Typical causes: bad cable, weak WiFi or an overloaded system."
                        .into(),
                ),
            });
        }
    }

    let wireless = std::fs::read_to_string("/proc/net/wireless").unwrap_or_default();
    for (name, dbm) in parse_wifi_signal(&wireless) {
        report.add_metric(Metric {
            name: format!("{name} WiFi signal"),
            value: MetricValue::Float(dbm),
            unit: Some("dBm".into()),
            threshold: None,
        });
        if dbm < -70.0 {
            report.add_finding(Finding {
                severity: Severity::Warning,
                category: "wifi".into(),
                message: format!("Weak WiFi signal on {name} ({dbm:.0} dBm)"),
                details: Some("Move closer to the router or use a cable.".into()),
            });
        }
    }
}

#[async_trait]
impl DiagnosticModule for NetModule {
    fn name(&self) -> &'static str {
        "net"
    }

    fn description(&self) -> &'static str {
        "Diagnose network issues: connectivity, DNS, interfaces"
    }

    async fn run(&self, config: &ModuleConfig) -> Result<DiagnosticReport> {
        let args = &config.extra_args;
        let host = args.get("host").map_or("8.8.8.8", String::as_str);
        let count = args.get("count").map_or("3", String::as_str);
        let dns_only = args.get("dns_only").is_some_and(|s| s == "true");

        let mut report = DiagnosticReport::new("net", "Network diagnostics");
        if !dns_only && check_connection(&mut report, host, count) {
            report.add_recommendation(Recommendation {
                priority: 2,
                action: "Show at which hop the connection gets slow or breaks.".into(),
                command: Some(format!("tracepath {host}")),
                explanation: "The first slow or missing hop is where the problem starts.".into(),
            });
        }
        check_dns_resolution(&mut report, host);
        if !dns_only {
            check_interfaces(&mut report);
        }

        report.compute_overall_severity();
        Ok(report)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn result(loss_percent: f64, avg_ms: Option<f64>) -> Ping {
        Ping {
            loss_percent,
            avg_ms,
        }
    }

    #[test]
    fn ping_statistics() {
        let out = "3 packets transmitted, 2 received, 33.3333% packet loss, time 2003ms\nrtt min/avg/max/mdev = 12.627/15.502/18.377/2.875 ms\n";
        assert_eq!(parse_ping(out), Some(result(33.3333, Some(15.502))));
        let dead = "1 packets transmitted, 0 received, +1 errors, 100% packet loss, time 0ms\n";
        assert_eq!(parse_ping(dead), Some(result(100.0, None)));
        assert_eq!(parse_ping("ping: x: Name or service not known"), None);
    }

    #[cfg(target_endian = "little")]
    #[test]
    fn gateway_with_lowest_metric() {
        let routes = "Iface Destination Gateway Flags RefCnt Use Metric Mask MTU Window IRTT
wlan0 00000000 0100000A 0003 0 0 600 00000000 0 0 0
enp8s0 00000000 01B2A8C0 0003 0 0 100 00000000 0 0 0
enp8s0 00B2A8C0 00000000 0001 0 0 100 00FFFFFF 0 0 0
";
        assert_eq!(parse_gateway(routes), Some(Ipv4Addr::new(192, 168, 178, 1)));
    }

    #[test]
    fn tells_local_from_remote_problems() {
        let fine = Some(result(0.0, Some(1.0)));
        let details = |target, router| locate_problem("h", target, router).unwrap().1;
        assert!(details(result(100.0, None), fine).contains("beyond"));
        assert!(details(result(100.0, None), Some(result(100.0, None))).contains("between"));
        assert!(details(result(100.0, None), None).contains("DHCP"));
        assert!(
            details(result(33.0, Some(20.0)), Some(result(33.0, Some(5.0)))).contains("between")
        );
        assert!(details(result(33.0, Some(20.0)), fine).contains("beyond"));
        assert!(
            details(result(0.0, Some(300.0)), Some(result(0.0, Some(250.0)))).contains("between")
        );
        // A router that ignores ping is no problem while the target answers.
        assert!(locate_problem("h", result(0.0, Some(20.0)), Some(result(100.0, None))).is_none());
    }

    #[test]
    fn interface_counters_and_wifi() {
        let dev = "Inter-|   Receive  |  Transmit
 face |bytes    packets errs drop fifo frame compressed multicast|bytes    packets errs drop fifo colls carrier compressed
    lo: 5 5 0 0 0 0 0 0 5 5 0 0 0 0 0 0
wlan0:1000 100 1 2 0 0 0 0 500 50 3 4 0 0 0 0
";
        let interfaces = parse_interfaces(dev);
        assert_eq!(interfaces.len(), 1);
        assert_eq!((interfaces[0].packets, interfaces[0].bad), (150, 10));
        let wireless = " face | tus | link level noise |\n wlan0: 0000   54.  -76.  -256        0      0      0      0      0        0\n";
        assert_eq!(parse_wifi_signal(wireless), vec![("wlan0", -76.0)]);
    }
}
