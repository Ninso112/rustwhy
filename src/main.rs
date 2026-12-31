//! `RustWhy` - Unified Linux System Diagnostics
//!
//! Entry point: parse CLI, run selected module(s), output report.

use clap::CommandFactory;
use clap::Parser;
use rustwhy::cli::{Cli, Commands, Shell};
use rustwhy::core::{run_module, DiagnosticModule, ModuleConfig};
use rustwhy::modules::{all_modules, get_module};
use rustwhy::output::{write_report_json, write_report_terminal};
use std::io::{self, Write};
use std::sync::Arc;
use std::time::Duration;

fn main() -> anyhow::Result<()> {
    let cli = Cli::parse();

    match &cli.command {
        Commands::Completions { shell } => {
            let mut cmd = Cli::command();
            match shell {
                Shell::Bash => rustwhy::cli::print_completion(clap_complete::Shell::Bash, &mut cmd),
                Shell::Zsh => rustwhy::cli::print_completion(clap_complete::Shell::Zsh, &mut cmd),
                Shell::Fish => rustwhy::cli::print_completion(clap_complete::Shell::Fish, &mut cmd),
                Shell::PowerShell => {
                    rustwhy::cli::print_completion(clap_complete::Shell::PowerShell, &mut cmd);
                }
            }
            return Ok(());
        }
        Commands::All { format } => {
            return run_all_and_output(&cli, format);
        }
        _ => {}
    }

    let (module_name, config) = command_to_module_config(&cli)?;
    let module =
        get_module(module_name).ok_or_else(|| anyhow::anyhow!("Unknown module: {module_name}"))?;
    let rt = tokio::runtime::Runtime::new()?;

    if config.watch {
        run_watch_mode(&rt, &module, &config, &cli)?;
    } else {
        let mut report = rt.block_on(run_module(module, &config))?;
        if cli.quiet {
            report.keep_only_problems();
        }
        let mut stdout = io::stdout().lock();
        if cli.json {
            write_report_json(&mut stdout, &report)?;
        } else {
            write_report_terminal(&mut stdout, &report, !cli.no_color)?;
        }
        stdout.flush()?;
    }
    Ok(())
}

fn run_watch_mode(
    rt: &tokio::runtime::Runtime,
    module: &Arc<dyn DiagnosticModule>,
    config: &ModuleConfig,
    cli: &Cli,
) -> anyhow::Result<()> {
    let (json, use_color) = (cli.json, !cli.no_color);
    let interval = Duration::from_secs(config.interval.max(1));
    let mut stdout = io::stdout().lock();
    let mut stderr = io::stderr().lock();

    loop {
        if !json && use_color {
            // Clear screen + move cursor home for live updates
            let _ = write!(stdout, "\x1b[2J\x1b[H");
        }

        match rt.block_on(run_module(module.clone(), config)) {
            Ok(mut report) => {
                if cli.quiet {
                    report.keep_only_problems();
                }
                if json {
                    write_report_json(&mut stdout, &report)?;
                } else {
                    write_report_terminal(&mut stdout, &report, use_color)?;
                }
                let _ = writeln!(
                    stderr,
                    "[watch] next update in {}s — Ctrl+C to stop",
                    interval.as_secs()
                );
            }
            Err(e) => {
                let _ = writeln!(stderr, "[watch] module {} failed: {e}", module.name());
            }
        }

        let _ = stdout.flush();
        std::thread::sleep(interval);
    }
}

/// Translate the CLI arguments into the module name and its configuration.
///
/// The patterns deliberately avoid `..`: a flag that is added to the CLI but not
/// handled here is then a compile error instead of silently doing nothing.
fn command_to_module_config(cli: &Cli) -> anyhow::Result<(&'static str, ModuleConfig)> {
    let mut config = ModuleConfig {
        json_output: cli.json,
        ..ModuleConfig::default()
    };
    let mut set = |key: &str, value: String| config.extra_args.insert(key.into(), value);

    let name = match &cli.command {
        Commands::Boot { critical, top } => {
            set("critical", critical.to_string());
            config.top_n = *top;
            "boot"
        }
        Commands::Cpu {
            watch,
            top,
            interval,
            by_user,
        } => {
            set("by_user", by_user.to_string());
            config.top_n = *top;
            config.watch = *watch;
            config.interval = *interval;
            "cpu"
        }
        Commands::Mem {
            detailed,
            swap,
            top,
        } => {
            set("detailed", detailed.to_string());
            set("swap", swap.to_string());
            config.top_n = *top;
            "mem"
        }
        Commands::Disk {
            path,
            depth,
            old,
            large,
            hidden,
        } => {
            set("path", path.clone().unwrap_or_else(|| "/".into()));
            set("depth", depth.to_string());
            if let Some(days) = old {
                set("old", days.to_string());
            }
            if let Some(size) = large {
                set("large", size.clone());
            }
            set("hidden", hidden.to_string());
            "disk"
        }
        Commands::Io {
            watch,
            device,
            top,
            interval,
        } => {
            if let Some(device) = device {
                set("device", device.clone());
            }
            config.top_n = *top;
            config.watch = *watch;
            config.interval = *interval;
            "io"
        }
        Commands::Net {
            host,
            dns_only,
            count,
        } => {
            set("host", host.clone());
            set("dns_only", dns_only.to_string());
            set("count", count.to_string());
            "net"
        }
        Commands::Fan {
            watch,
            interval,
            threshold,
        } => {
            if let Some(rpm) = threshold {
                set("threshold", rpm.to_string());
            }
            config.watch = *watch;
            config.interval = *interval;
            "fan"
        }
        Commands::Temp {
            watch,
            critical,
            interval,
        } => {
            set("critical", critical.to_string());
            config.watch = *watch;
            config.interval = *interval;
            "temp"
        }
        Commands::Gpu { watch, interval } => {
            config.watch = *watch;
            config.interval = *interval;
            "gpu"
        }
        Commands::Batt {
            watch,
            detailed,
            interval,
        } => {
            set("detailed", detailed.to_string());
            config.watch = *watch;
            config.interval = *interval;
            "batt"
        }
        Commands::Sleep {
            inhibitors,
            wake_sources,
        } => {
            set("inhibitors", inhibitors.to_string());
            set("wake_sources", wake_sources.to_string());
            "sleep"
        }
        Commands::Wake { last, since } => {
            if let Some(last) = last {
                set("last", last.to_string());
            }
            if let Some(since) = since {
                set("since", since.clone());
            }
            "wake"
        }
        Commands::Usb { device, dmesg } => {
            if let Some(device) = device {
                set("device", device.clone());
            }
            set("dmesg", dmesg.to_string());
            "usb"
        }
        Commands::Mount {
            mountpoint,
            nfs,
            options,
        } => {
            if let Some(mountpoint) = mountpoint {
                set("mountpoint", mountpoint.clone());
            }
            set("nfs", nfs.to_string());
            set("options", options.to_string());
            "mount"
        }
        Commands::All { .. } | Commands::Completions { .. } => {
            anyhow::bail!("Unreachable")
        }
    };
    Ok((name, config))
}

fn run_all_and_output(cli: &Cli, format: &rustwhy::cli::OutputFormat) -> anyhow::Result<()> {
    let config = ModuleConfig {
        json_output: cli.json,
        ..ModuleConfig::default()
    };
    let modules = all_modules();
    let rt = tokio::runtime::Runtime::new()?;
    let mut stdout = io::stdout().lock();

    let use_json = cli.json || matches!(format, rustwhy::cli::OutputFormat::Json);

    if use_json {
        let mut reports = Vec::new();
        for module in &modules {
            if !module.is_available() {
                continue;
            }
            match rt.block_on(run_module(module.clone(), &config)) {
                Ok(mut r) => {
                    if cli.quiet {
                        r.keep_only_problems();
                    }
                    reports.push(r);
                }
                Err(e) => {
                    eprintln!("Module {} failed: {}", module.name(), e);
                }
            }
        }
        let json = serde_json::to_string_pretty(&reports)?;
        writeln!(stdout, "{json}")?;
    } else {
        for module in &modules {
            if !module.is_available() {
                continue;
            }
            match rt.block_on(run_module(module.clone(), &config)) {
                Ok(mut report) => {
                    if cli.quiet {
                        report.keep_only_problems();
                    }
                    write_report_terminal(&mut stdout, &report, !cli.no_color)?;
                }
                Err(e) => {
                    eprintln!("Module {} failed: {}", module.name(), e);
                }
            }
        }
    }
    stdout.flush()?;
    Ok(())
}
