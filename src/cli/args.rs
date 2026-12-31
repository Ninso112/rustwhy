//! CLI argument definitions using Clap.

use clap::{Parser, Subcommand, ValueEnum};

#[derive(Parser)]
#[command(
    name = "rustwhy",
    author = "Ninso112",
    version,
    about = "🔍 Unified Linux System Diagnostics - Understand WHY things happen",
    long_about = "RustWhy is a comprehensive system diagnostic tool that explains \
                  why your Linux system behaves a certain way. It combines 14 \
                  specialized diagnostic modules into one powerful CLI.",
    after_help = "EXAMPLES:\n    \
                  rustwhy cpu                  # Quick CPU analysis\n    \
                  rustwhy mem --detailed       # Detailed memory breakdown\n    \
                  rustwhy net --host google.com # Network diagnostics\n    \
                  rustwhy fan --watch          # Live fan monitoring\n    \
                  rustwhy all                  # Run all diagnostics\n\n\
                  For more information, visit: https://github.com/Ninso112/rustwhy"
)]
#[allow(clippy::struct_excessive_bools)]
pub struct Cli {
    #[command(subcommand)]
    pub command: Commands,

    /// Output in JSON format
    #[arg(long, global = true)]
    pub json: bool,

    /// Disable colored output
    #[arg(long, global = true)]
    pub no_color: bool,

    /// Show only the status and findings that need attention
    #[arg(short, long, global = true)]
    pub quiet: bool,
}

#[derive(Subcommand)]
pub enum Commands {
    /// Analyze boot performance and slow services
    Boot {
        /// Show critical boot chain
        #[arg(long)]
        critical: bool,

        /// Number of slowest services to show
        #[arg(long, default_value = "10")]
        top: usize,
    },

    /// Explain high CPU usage
    Cpu {
        /// Continuous monitoring mode
        #[arg(short, long)]
        watch: bool,

        /// Number of top processes to show
        #[arg(long, default_value = "10")]
        top: usize,

        /// Update interval in seconds
        #[arg(long, default_value = "2")]
        interval: u64,

        /// Show CPU usage per user instead of per process
        #[arg(long)]
        by_user: bool,
    },

    /// Explain memory usage
    Mem {
        /// Show detailed memory breakdown
        #[arg(short, long)]
        detailed: bool,

        /// Show swap usage details
        #[arg(long)]
        swap: bool,

        /// Number of top processes to show
        #[arg(long, default_value = "10")]
        top: usize,
    },

    /// Analyze disk space usage
    Disk {
        /// Path to analyze (default: /)
        path: Option<String>,

        /// Directory levels to list (the scan itself always covers everything)
        #[arg(long, default_value = "3")]
        depth: usize,

        /// Find files older than N days
        #[arg(long)]
        old: Option<u64>,

        /// Find files larger than SIZE (e.g., 100M, 1G)
        #[arg(long)]
        large: Option<String>,

        /// List hidden files and directories individually (they always count in the total)
        #[arg(long)]
        hidden: bool,
    },

    /// Explain high disk I/O
    Io {
        /// Continuous monitoring mode
        #[arg(short, long)]
        watch: bool,

        /// Filter by device (e.g., sda, nvme0n1)
        #[arg(long)]
        device: Option<String>,

        /// Number of top processes to show
        #[arg(long, default_value = "10")]
        top: usize,

        /// Update interval in seconds
        #[arg(long, default_value = "2")]
        interval: u64,
    },

    /// Diagnose network issues
    Net {
        /// Target host for connectivity tests
        #[arg(long, default_value = "8.8.8.8")]
        host: String,

        /// Only test DNS resolution, skip ping and interfaces
        #[arg(long)]
        dns_only: bool,

        /// Number of ping packets
        #[arg(long, default_value = "3", value_parser = clap::value_parser!(u32).range(1..=100))]
        count: u32,
    },

    /// Explain fan activity
    Fan {
        /// Continuous monitoring mode
        #[arg(short, long)]
        watch: bool,

        /// Update interval in seconds
        #[arg(long, default_value = "2")]
        interval: u64,

        /// Report fans running faster than this (RPM)
        #[arg(long)]
        threshold: Option<u64>,
    },

    /// Analyze system temperature
    Temp {
        /// Continuous monitoring mode
        #[arg(short, long)]
        watch: bool,

        /// Only show critical temperatures
        #[arg(long)]
        critical: bool,

        /// Update interval in seconds
        #[arg(long, default_value = "2")]
        interval: u64,
    },

    /// Analyze GPU usage
    Gpu {
        /// Continuous monitoring mode
        #[arg(short, long)]
        watch: bool,

        /// Update interval in seconds
        #[arg(long, default_value = "2")]
        interval: u64,
    },

    /// Explain battery drain
    Batt {
        /// Continuous monitoring mode
        #[arg(short, long)]
        watch: bool,

        /// Show detailed power breakdown
        #[arg(short, long)]
        detailed: bool,

        /// Update interval in seconds
        #[arg(long, default_value = "2")]
        interval: u64,
    },

    /// Diagnose sleep/suspend issues
    Sleep {
        /// List all inhibitors, not only those that prevent suspend
        #[arg(long)]
        inhibitors: bool,

        /// Show devices that may wake the system
        #[arg(long)]
        wake_sources: bool,
    },

    /// Explain when and why the system woke from sleep
    Wake {
        /// Show only the last N wakeups (default: 5, or all with --since)
        #[arg(long, value_name = "N")]
        last: Option<usize>,

        /// Show wakeups since a time, e.g. "2 days ago" or "2026-01-31 08:00"
        #[arg(long, value_name = "TIME")]
        since: Option<String>,
    },

    /// Diagnose USB device issues
    Usb {
        /// Filter by device ID (vendor:product)
        #[arg(long)]
        device: Option<String>,

        /// Show recent dmesg for USB
        #[arg(long)]
        dmesg: bool,
    },

    /// Diagnose mount point issues
    Mount {
        /// Specific mountpoint to analyze
        mountpoint: Option<String>,

        /// Check NFS mounts
        #[arg(long)]
        nfs: bool,

        /// Show mount options
        #[arg(long)]
        options: bool,
    },

    /// Run all diagnostic modules
    All {
        /// Output format
        #[arg(long, value_enum, default_value = "terminal")]
        format: OutputFormat,
    },

    /// Generate shell completions
    Completions {
        /// Shell to generate completions for
        #[arg(value_enum)]
        shell: Shell,
    },
}

#[derive(Clone, ValueEnum)]
pub enum OutputFormat {
    Terminal,
    Json,
}

#[derive(Clone, ValueEnum)]
pub enum Shell {
    Bash,
    Zsh,
    Fish,
    PowerShell,
}
