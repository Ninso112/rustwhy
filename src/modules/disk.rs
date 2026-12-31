//! Disk space analysis (diskwhy) - directory sizes, large/old files.

use crate::core::report::{DiagnosticReport, Finding, Metric, MetricValue, Recommendation};
use crate::core::severity::Severity;
use crate::core::traits::{DiagnosticModule, ModuleConfig};
use crate::utils::{format_bytes, parse_size_human};
use anyhow::Result;
use async_trait::async_trait;
use std::collections::{HashMap, HashSet};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime};
use sysinfo::{Disk, Disks};
use walkdir::WalkDir;

/// Returns the analyze disk space usage and find large or old files diagnostic module.
#[must_use]
pub fn module() -> Arc<dyn DiagnosticModule> {
    Arc::new(DiskModule)
}

struct DiskModule;

/// What to look for while walking a directory tree.
struct ScanOptions {
    /// Directory levels below the root that are reported; the walk itself is never cut off.
    depth: usize,
    /// List hidden files and directories individually. They always count towards the totals.
    list_hidden: bool,
    min_size: Option<u64>,
    min_age: Option<Duration>,
    /// Device numbers besides the root's own that belong to the same filesystem.
    devices: HashSet<u64>,
}

#[derive(Default)]
struct Scan {
    total: u64,
    hidden: u64,
    unreadable: u64,
    dirs: HashMap<PathBuf, u64>,
    files: Vec<(PathBuf, u64)>,
}

/// Add up the allocated space below `root`, staying on its filesystem.
fn scan(root: &Path, opts: &ScanOptions) -> Scan {
    let mut result = Scan::default();
    let mut seen: HashSet<(u64, u64)> = HashSet::new();
    let root_dev = std::fs::metadata(root).map_or(0, |m| m.dev());
    let now = SystemTime::now();

    let mut walk = WalkDir::new(root).into_iter();
    while let Some(entry) = walk.next() {
        let Ok((entry, meta)) = entry.and_then(|e| e.metadata().map(|m| (e, m))) else {
            result.unreadable += 1;
            continue;
        };
        let foreign = meta.dev() != root_dev && !opts.devices.contains(&meta.dev());
        // Directories repeat through bind mounts, files through hard links.
        let repeated =
            (meta.is_dir() || meta.nlink() > 1) && !seen.insert((meta.dev(), meta.ino()));
        if foreign || repeated {
            if meta.is_dir() {
                walk.skip_current_dir();
            }
            continue;
        }

        let size = meta.blocks() * 512;
        let relative = entry.path().strip_prefix(root).unwrap_or(entry.path());
        let hidden = relative
            .components()
            .any(|c| c.as_os_str().to_string_lossy().starts_with('.'));
        result.total += size;
        if hidden {
            result.hidden += size;
        }

        let mut dir = root.to_path_buf();
        let parents = relative.components().count().saturating_sub(1);
        for part in relative.components().take(parents.min(opts.depth)) {
            if !opts.list_hidden && part.as_os_str().to_string_lossy().starts_with('.') {
                break;
            }
            dir.push(part);
            if let Some(sum) = result.dirs.get_mut(&dir) {
                *sum += size;
            } else {
                result.dirs.insert(dir.clone(), size);
            }
        }

        let wanted = opts.min_size.is_some() || opts.min_age.is_some();
        if wanted && meta.is_file() && (opts.list_hidden || !hidden) {
            let big = opts.min_size.is_none_or(|min| size >= min);
            let old = opts.min_age.is_none_or(|min| {
                meta.modified()
                    .is_ok_and(|t| now.duration_since(t).is_ok_and(|age| age >= min))
            });
            if big && old {
                result.files.push((entry.path().to_path_buf(), size));
            }
        }
    }
    result
}

/// The mounted filesystem that contains `path`.
fn filesystem_of<'a>(disks: &'a Disks, path: &Path) -> Option<&'a Disk> {
    disks
        .iter()
        .filter(|d| path.starts_with(d.mount_point()))
        .max_by_key(|d| d.mount_point().components().count())
}

/// Report how full the filesystem is; this is what "disk full" depends on.
fn add_filesystem_usage(report: &mut DiagnosticReport, disk: &Disk) {
    let total = disk.total_space();
    if total == 0 {
        return;
    }
    let used = total.saturating_sub(disk.available_space());
    #[allow(clippy::cast_precision_loss)]
    let percent = used as f64 / total as f64 * 100.0;
    report.add_metric(Metric {
        name: "Filesystem".into(),
        value: MetricValue::Text(format!(
            "{} used of {}, {} available",
            format_bytes(used),
            format_bytes(total),
            format_bytes(disk.available_space())
        )),
        unit: None,
        threshold: None,
    });
    report.add_metric(Metric {
        name: "Filesystem usage".into(),
        value: MetricValue::Float(percent),
        unit: Some("%".into()),
        threshold: Some(crate::core::report::Threshold {
            warning: 90.0,
            critical: 95.0,
        }),
    });
    report.summary = format!("Filesystem is {percent:.0}% full");
    if percent >= 90.0 {
        report.add_finding(Finding {
            severity: if percent >= 95.0 {
                Severity::Critical
            } else {
                Severity::Warning
            },
            category: "disk".into(),
            message: format!("Filesystem is {percent:.0}% full"),
            details: Some(format!("{} left", format_bytes(disk.available_space()))),
        });
    }
}

#[async_trait]
impl DiagnosticModule for DiskModule {
    fn name(&self) -> &'static str {
        "disk"
    }

    fn description(&self) -> &'static str {
        "Analyze disk space usage and find large or old files"
    }

    async fn run(&self, config: &ModuleConfig) -> Result<DiagnosticReport> {
        let args = &config.extra_args;
        // `rustwhy all` passes no path: only report the filesystem, a full scan takes too long.
        let scan_requested = args.contains_key("path");
        let path = Path::new(args.get("path").map_or("/", String::as_str));

        let mut report = DiagnosticReport::new("disk", "Disk space analysis");

        let Ok(real_path) = path.canonicalize() else {
            report.add_finding(Finding {
                severity: Severity::Critical,
                category: "disk".into(),
                message: format!("Path does not exist: {}", path.display()),
                details: None,
            });
            return Ok(report);
        };

        let min_size = match args.get("large") {
            Some(s) => Some(
                parse_size_human(s)
                    .ok_or_else(|| anyhow::anyhow!("Invalid size '{s}', use e.g. 100M or 1G"))?,
            ),
            None => None,
        };

        report.add_metric(Metric {
            name: "Path analyzed".into(),
            value: MetricValue::Text(path.display().to_string()),
            unit: None,
            threshold: None,
        });

        let disks = Disks::new_with_refreshed_list();
        let filesystem = filesystem_of(&disks, &real_path);
        if let Some(disk) = filesystem {
            add_filesystem_usage(&mut report, disk);
        }

        if !scan_requested {
            report.add_recommendation(Recommendation {
                priority: 3,
                action: "Scan a directory to see what uses the space.".into(),
                command: Some("rustwhy disk /".into()),
                explanation: "Skipped here because a full scan can take minutes.".into(),
            });
            report.compute_overall_severity();
            return Ok(report);
        }

        // btrfs subvolumes such as /home have their own device number on the same filesystem.
        let devices = disks
            .iter()
            .filter(|d| filesystem.is_some_and(|fs| fs.name() == d.name()))
            .filter_map(|d| Some(std::fs::metadata(d.mount_point()).ok()?.dev()))
            .collect();
        let mut result = scan(
            &real_path,
            &ScanOptions {
                depth: args.get("depth").and_then(|s| s.parse().ok()).unwrap_or(3),
                list_hidden: args.get("hidden").is_some_and(|s| s == "true"),
                min_size,
                min_age: args
                    .get("old")
                    .and_then(|s| s.parse::<u64>().ok())
                    .map(|days| Duration::from_secs(days.saturating_mul(86_400))),
                devices,
            },
        );

        for (name, value) in [
            ("Total size", format_bytes(result.total)),
            ("Of that in hidden files", format_bytes(result.hidden)),
        ] {
            report.add_metric(Metric {
                name: name.into(),
                value: MetricValue::Text(value),
                unit: None,
                threshold: None,
            });
        }
        if result.unreadable > 0 {
            report.add_finding(Finding {
                severity: Severity::Info,
                category: "disk".into(),
                message: format!("{} entries could not be read", result.unreadable),
                details: Some("The total is too low; run as root to include them.".into()),
            });
        }

        result.files.sort_by_key(|f| std::cmp::Reverse(f.1));
        for (file, size) in result.files.into_iter().take(config.top_n) {
            report.add_finding(Finding {
                severity: Severity::Info,
                category: "file".into(),
                message: format!("{} – {}", file.display(), format_bytes(size)),
                details: Some("Consider moving or compressing.".into()),
            });
        }

        let mut dirs: Vec<_> = result.dirs.into_iter().collect();
        dirs.sort_by_key(|d| std::cmp::Reverse(d.1));
        for (dir, size) in dirs.into_iter().take(10) {
            if size > 100 * 1024 * 1024 {
                report.add_finding(Finding {
                    severity: Severity::Info,
                    category: "directory".into(),
                    message: format!("{} uses {}", dir.display(), format_bytes(size)),
                    details: None,
                });
            }
        }

        if result.total > 50 * 1024 * 1024 * 1024 {
            report.add_recommendation(Recommendation {
                priority: 2,
                action: "Review large directories (e.g. /var/log, caches) and clean old data."
                    .into(),
                command: Some("du -sh /var/log/* 2>/dev/null | sort -hr | head -10".into()),
                explanation: "Logs and caches often consume significant space.".into(),
            });
        }

        report.compute_overall_severity();
        Ok(report)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn options() -> ScanOptions {
        ScanOptions {
            depth: 2,
            list_hidden: false,
            min_size: None,
            min_age: None,
            devices: HashSet::new(),
        }
    }

    /// deep: a/b/c/d/deep.bin, hidden: .cache/h.bin, plus a hard link to deep.bin
    fn tree() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::create_dir_all(root.join("a/b/c/d")).unwrap();
        std::fs::create_dir(root.join(".cache")).unwrap();
        std::fs::write(root.join("a/b/c/d/deep.bin"), vec![1u8; 4 << 20]).unwrap();
        std::fs::write(root.join(".cache/h.bin"), vec![1u8; 1 << 20]).unwrap();
        std::fs::hard_link(root.join("a/b/c/d/deep.bin"), root.join("link.bin")).unwrap();
        // Allocate delayed blocks (btrfs) so that st_blocks is final.
        for f in ["a/b/c/d/deep.bin", ".cache/h.bin"] {
            std::fs::File::open(root.join(f))
                .unwrap()
                .sync_all()
                .unwrap();
        }
        dir
    }

    #[test]
    fn counts_everything_once_regardless_of_depth() {
        let dir = tree();
        let sum = |depth| scan(dir.path(), &ScanOptions { depth, ..options() }).total;
        let entries = WalkDir::new(dir.path()).into_iter().flatten();
        let expected: u64 = entries
            .filter(|e| e.file_name() != "link.bin")
            .map(|e| e.metadata().unwrap().blocks() * 512)
            .sum();
        assert_eq!(sum(0), expected);
        assert_eq!(sum(9), expected);
    }

    #[test]
    fn reports_directories_down_to_depth_without_hidden() {
        let dir = tree();
        let result = scan(dir.path(), &options());
        assert!(result.dirs.contains_key(&dir.path().join("a/b")));
        assert!(!result.dirs.contains_key(&dir.path().join("a/b/c")));
        assert!(!result.dirs.contains_key(&dir.path().join(".cache")));
        assert!(result.hidden > 0);
    }

    #[test]
    fn age_filter_excludes_new_files() {
        let dir = tree();
        let old = std::fs::File::create(dir.path().join("old.txt")).unwrap();
        old.set_modified(SystemTime::now() - Duration::from_secs(100 * 86_400))
            .unwrap();
        let min_age = Some(Duration::from_secs(90 * 86_400));
        let result = scan(
            dir.path(),
            &ScanOptions {
                min_age,
                ..options()
            },
        );
        assert_eq!(result.files.len(), 1);
        assert!(result.files[0].0.ends_with("old.txt"));
    }
}
