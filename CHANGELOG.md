# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Removed

- Cargo features `nvidia` and `all`: they had no effect. NVIDIA GPUs are supported without them through `nvidia-smi`; builds that pass `--features nvidia` must drop the flag.
- `docs/PROJECT_STATUS.md`, which was outdated.

## [0.3.0] - 2026-12-31

### Added

- `net` module: measures packet loss and also pings the router, so it can tell whether a problem starts in the local network or beyond it. Shows DNS lookup time and WiFi signal, and warns about slow DNS, weak WiFi and broken or dropped packets.
- `fan` module: explains fan activity from the hottest sensor, the CPU load and the busiest program.
- `batt` module: shows power draw, remaining time and battery health, and names what drains the battery (programs, screen). Works with drivers that report charge instead of energy. Batteries of mice and headsets are no longer treated as the system battery.

### Changed

- `net` module: interface counters are shown in readable units and named `received`/`sent` instead of `rx`/`tx`; `Ping latency (avg)` is now named after the host. This also changes the JSON output.
- `temp` module: sensors are named after their label if there is one, e.g. `k10temp Tctl` instead of `k10temp temp1`.
- `batt --detailed` shows energy in Wh instead of raw µWh, plus charge cycles.

### Fixed

- `net` module: a failed DNS lookup was only reported as information instead of a warning.

## [0.2.0] - 2026-12-31

### Added

- `wake` module: shows when the system woke from suspend or hibernation, how long it slept and what woke it, as far as the kernel recorded it. Supports `--last` and `--since`. Replaces the Python tool `wakewhy`.

## [0.1.0] - 2026-12-31

First release. Entries under Changed and Fixed, including the breaking ones, refer to earlier builds from git (e.g. `rustwhy-git`).

### Added

- Unified CLI with 13 diagnostic modules: `boot`, `cpu`, `mem`, `disk`, `io`, `net`, `fan`, `temp`, `gpu`, `batt`, `sleep`, `usb`, `mount`.
- CPU module: load average, overall CPU usage, top processes, actionable recommendations.
- **GPU module: comprehensive multi-vendor support**
  - Automatic detection for NVIDIA, AMD, and Intel GPUs.
  - Vendor-specific backends: `nvidia-smi` (NVIDIA), sysfs (AMD), `intel_gpu_top` (Intel).
  - Graceful fallback to sysfs when vendor tools are unavailable.
  - Metrics: utilization, VRAM usage, temperature, power draw, fan speed, clock speed.
  - Multi-GPU support with per-device statistics.
  - Temperature and utilization thresholds with severity levels.
  - Vendor-specific recommendations and monitoring commands.
- Terminal (colored) and JSON output formats.
- Shell completions for bash, zsh, fish, and PowerShell.
- Real-time watch mode for `cpu`, `io`, `fan`, `temp`, `gpu`, and `batt`.
- CI workflows: `check`, `fmt`, `clippy`, `test`, `build`.
- Security audit workflow (`cargo audit`) and release workflow (builds Linux binaries on tag).
- Documentation: `ARCHITECTURE`, `MODULES`, `DEVELOPMENT`, `CONTRIBUTING`, `API`, `GPU_SUPPORT`.
- Security policy (`SECURITY.md`) and community guidelines.
- Comprehensive project status documentation.
- Flags that were accepted but ignored now work: `--quiet`, `boot --critical`, `cpu --by-user`, `mem --detailed`, `net --count`, `net --dns-only`, `gpu --watch`, `batt --watch` and `sleep --wake-sources`. `gpu` and `batt` also accept `--interval`.
- Unit tests for `core::severity`, `core::report`, `utils::parse`, and `utils::format`.

### Changed

- **Breaking:** removed flags that had no useful effect: `--verbose`, `boot --blame/--time`, `mem --cache`, `net --full/--interfaces`, `fan --all-sensors`, `temp --all-sensors`, `gpu --nvidia/--amd/--intel/--processes`, `batt --wakeups/--history`, `sleep --history/--test`, `usb --tree/--power`, `mount --all/--check` and `all --format html`. What `--blame`, `--time`, `--interfaces`, `--all-sensors` and `mount --all` asked for is always shown.
- **Breaking:** `fan --threshold` takes RPM; it used to be documented as °C and was multiplied by 100.
- `rustwhy all` reports only filesystem usage for `disk`; run `rustwhy disk <path>` for a full scan.
- Removed the unused `regex` dependency.
- `run_module` now dispatches module work through `tokio::task::spawn_blocking` so synchronous procfs/sysfs reads never stall the async runtime.
- Removed unused dependencies from `Cargo.toml`: `nix`, `procfs`, `dns-lookup`, `surge-ping`, `reqwest`, `lazy_static`, `indicatif`, `console`, `tracing`, `tracing-subscriber`, `thiserror`, `toml`, `nvml-wrapper`, `mockall`. Keeps the `nvidia` feature as a no-op stub for now (NVML bindings are no longer wired in).
- Enhanced README with better GitHub formatting, expanded examples, and a roadmap section.
- Improved module documentation with a detailed GPU support guide.

### Fixed

- `disk` module: totals counted only files up to `--depth`, skipped hidden files and included pseudo filesystems (128 TiB for `/proc/kcore`). It now adds up allocated space on the whole filesystem, counts hard links once and shows how full the filesystem is. `--old` now filters; an invalid `--large` is an error.
- `boot` module: total boot time showed only the first phase (usually firmware); time spans such as `1min 2.3s` are parsed correctly and each phase is listed.
- `gpu` module: AMD utilization was missing and total VRAM was wrong; both now come from sysfs. GPUs are shown by name instead of PCI address. NVIDIA GPUs are queried by PCI address, and their fan speed is labelled `%` instead of `RPM`.
- `mount` module: options such as `errors=remount-ro` were reported as read-only.
- `sleep` module: inhibitors were only checked with `--inhibitors`. They are now always checked and rated by whether they block suspend.
- `cpu` and `mem` modules: threads were listed as separate processes.
- `usb` module: `--device` only searched the first 15 devices, and longer device lists were cut off.
- `io` module: showed totals since boot; it now measures current rates over one second.
- `mem` module: `--swap` flag was effectively always on; the inverted `is_none_or` check now correctly defaults to off.
- `batt` module: `upower` recommendation was always emitted, even when no battery was present.
- `net` module: DNS resolution emitted a `Severity::Ok` finding, which contradicted the severity ordering; now reported as a `Metric` and a real `Warning` finding on failure.
- `terminal` output: silently swallowed every `writeln!` error with `let _ = ...`; now returns `anyhow::Result` so the binary can surface broken pipes and disk-full conditions.
- Return full value in `parse_key_value` instead of only the first whitespace token.
- Enforce timeout in `run_cmd_timeout` instead of ignoring the parameter.
- Emit a finding for the battery warning level (10-20%).
- Correct threshold unit in fan finding message from °C to RPM.
- Parse time units (ms/s/min) from `systemd-analyze blame` output.
- Remove unused `--quick` flag from `Commands::All` (dead code).
- Skip unavailable modules silently in `run_all_and_output`.
- Prevent integer overflow in I/O byte totals, sort comparison, `diskstats` sector-to-byte conversion, `disk` `dir_sizes` accumulation, and `parse_size_human`.
- Prevent division by zero in GPU memory percentage and CPU-average calculations.
- Resolve cast warnings (`try_from`, targeted `#[allow]`).
- Apply simple clippy fixes (`sort_by_key`, `let_else`, `match_same_arms`, `unnecessary_wraps`, `match_wildcard`).

### Technical Notes

- GPU module refactored with trait-based vendor backends.
- Comprehensive sysfs parsing added for AMD and Intel GPUs.
- `hwmon` directory detection for thermal and power metrics.
- Enhanced error handling for missing vendor tools.
- PCI vendor ID detection (`0x10de`=NVIDIA, `0x1002`=AMD, `0x8086`=Intel).
