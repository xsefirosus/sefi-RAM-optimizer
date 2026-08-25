# SefiRAM Optimizer

**Audience:** Windows users who want to understand real memory pressure and apply safe, measured optimization.
You will install the app, see live memory and process data, and run optimization that reports honest results.
Developers get a second quick path to build from source and run the same checks CI runs.

**What it is not:** a gimmicky RAM cleaner.
SefiRAM never frees RAM to make a percentage look small.
It measures pressure, paging, and working sets, then trims only when the data supports it.

## Quickstart (users)

### Install a released build (Windows 10 1809+ or Windows 11, x64)

1. Download the installer from the Releases page.
2. Run the installer.
3. Launch SefiRAM from Start.

Unsigned development builds are **unsigned** and show a Windows SmartScreen prompt
(`Windows protected your PC` — click `More info` → `Run anyway`).
This is expected until a signing certificate is configured via the
`WINDOWS_CERTIFICATE` (base64 PFX) and `WINDOWS_CERTIFICATE_PASSWORD` env vars
(the CI workflow at `.github/workflows/build.yml` imports them and exports
`TAURI_CERTIFICATE_THUMBPRINT` for `tauri build`; locally when absent the
installer is produced unsigned).
See `docs/SECURITY.md` Section 3 for the full signing note.

### Run from source (developers)

Prerequisites:
- Windows 10 1809+ or Windows 11 on x64 (spec Section 2, `src-tauri/src/platform/windows/mod.rs` checks version via registry and `GetNativeSystemInfo`).
- Rust stable 1.98 or newer (`src-tauri/Cargo.toml` sets `edition = "2021"` and `tauri = "2"`).
- Node 20+ (the repo uses Node 24 LTS in CI, `package.json` engines are not pinned).
- WebView2 runtime (required by Tauri).

```bash
git clone https://github.com/your-org/sefiram.git
cd Sefi-RAM-Optimizer
npm ci
npm run tauri dev
```

The app opens with live tiles.
No command-line polling is used.
The Rust sampler owns polling and emits `memory://snapshot` and `process://snapshot` (`src-tauri/src/monitor/sampler.rs`, `src/lib/events.ts`).

### Build an installer locally

```bash
npm run tauri build        # release bundle (NSIS .exe + MSI via WiX)
npm run tauri build -- --debug   # faster debug bundle for local verification
```

Artifacts appear under `src-tauri/target/release/bundle/` (`nsis/` holds the
`.exe` installer, `msi/` the `.msi` via WiX; `targets: all` plus explicit
`bundle.windows.nsis` in `src-tauri/tauri.conf.json` ensures NSIS is enabled
and icons from `src-tauri/icons/` are bundled; `src-tauri/build.rs` is the
standard `tauri_build::build()` — no custom plugin bundling needed as plugins
are wired at runtime in `src-tauri/src/lib.rs`).
CI produces the same bundle on `windows-latest` (`.github/workflows/build.yml`).

**Signing:** identical to CI — when `WINDOWS_CERTIFICATE` and
`WINDOWS_CERTIFICATE_PASSWORD` are present the workflow decodes the PFX to
`RUNNER_TEMP/sefiram-signing.pfx`, imports to `Cert:\CurrentUser\My`, and
exports `TAURI_CERTIFICATE_THUMBPRINT` for `tauri build`; when absent the
bundle is unsigned (SmartScreen note above).

### Use the CLI (single instance)

```bash
sefiram --status
sefiram --memory
sefiram --processes
sefiram --optimize
sefiram --diagnostics
sefiram --json      # machine-readable output for any command
```

If the GUI is running, the CLI forwards to it over the loopback channel.
If no instance is running, it runs headless and exits.
Exit codes are 0 success, 1 failure, 2 usage, 3 insufficient privileges (`src-tauri/src/cli/mod.rs`, `src-tauri/src/cli/output.rs`).

## Features at a glance

- Real Windows memory monitoring.
  Sources are `GlobalMemoryStatusEx` and `GetPerformanceInfo` for totals, commit, paged and nonpaged pool, and system cache (`src-tauri/src/platform/windows/mod.rs`).
  PDH counters supply `Memory\Page Faults/sec`, `Memory\Pages Input/sec`, `Memory\Standby Cache * Bytes`, and `Paging File\% Usage` (`src-tauri/src/platform/windows/pdh.rs`).
  Unavailable metrics render as `-` and never as fabricated numbers (`src-tauri/src/platform/types.rs` uses `Option<T>` for every optional field).
- Real process enumeration with least-privilege handles.
  `PROCESS_QUERY_LIMITED_INFORMATION` is tried first, then `PROCESS_QUERY_INFORMATION` on access denied (`src-tauri/src/platform/windows/mod.rs` via `CreateToolhelp32Snapshot` and `GetProcessMemoryInfo` with `PROCESS_MEMORY_COUNTERS_EX`).
  CPU percent is a delta, not a snapshot (`src-tauri/src/monitor/cpu.rs`).
- Memory pressure engine with hysteresis.
  Five axes are banded against constants in `src-tauri/src/intelligence/thresholds.rs` and the worst axis wins (`src-tauri/src/intelligence/pressure.rs`).
  Escalation requires 15 seconds of sustained worse readings.
  De-escalation requires 30 seconds of sustained better readings.
- Health score 0-100.
  Pure function `health_score` in `src-tauri/src/intelligence/health.rs` weights seven inputs from `thresholds.rs` and returns ordered factors for the UI.
- Safe optimization only.
  Every trim passes `SafetyManager` in `src-tauri/src/optimize/safety.rs`.
  No bypass flag exists.
  Working-set trim uses `EmptyWorkingSet` opened as `PROCESS_QUERY_INFORMATION | PROCESS_SET_QUOTA` at call time (`src-tauri/src/platform/windows/process.rs`).
  Results are measured at T+0, T+10, T+30.
  If T+30 working set is at least 80 percent of the pre-trim baseline, the result is `REVERTED` (`src-tauri/src/optimize/analyzer.rs`, `ANALYZER_REVERT_THRESHOLD_RATIO` in `thresholds.rs`).
- Smart Optimize, candidate ranking, cooldowns, and abnormal growth detection.
  See `src-tauri/src/intelligence/candidates.rs`, `src-tauri/src/optimize/cooldown.rs`, `src-tauri/src/optimize/engine.rs`, and `src-tauri/src/intelligence/growth.rs`.
- Diagnostics and self-monitoring.
  `Diagnostics` shows physical, kernel, commit, and pagefile cards plus a sortable process table (`src/components/diagnostics/DiagnosticsPage.tsx`).
  `Self-Monitor` shows SefiRAM's own working set and CPU against the Section 24 budgets (`src-tauri/src/monitor/self_monitor.rs`, `src/lib/diagnostics.ts`).
- System tray, notifications, settings, autostart, and CLI.
  Tray uses Tauri v2 `TrayIconBuilder` (`src-tauri/src/tray.rs`).
  Autostart is opt-in under `HKCU\Software\Microsoft\Windows\CurrentVersion\Run` (`docs/SECURITY.md`).

## Security model in brief

- Launch is `asInvoker`.
  No blanket admin request.
- Per-row `Requires elevation` affordance where metrics are access denied (`src/components/dashboard/ProcessTable.tsx`, `src-tauri/src/platform/windows/mod.rs`).
- Elevated relaunch is user-initiated only via `ShellExecuteExW` with `runas` (`src-tauri/src/platform/windows/elevation.rs`).
- No helper service, driver, or scheduled task.
- Code signing is optional via `WINDOWS_CERTIFICATE` and `WINDOWS_CERTIFICATE_PASSWORD` (` .github/workflows/build.yml`).
- Unsigned builds trigger SmartScreen.
- EDR false-positive risk is documented in `docs/SECURITY.md`.
- See `docs/SECURITY.md` for the exact HKCU autostart path, the EDR paragraph, and the exhaustive forbidden-operations list.

## Architecture

See `docs/ARCHITECTURE.md` for the layer diagram, the `SystemProvider` trait, the polling tiers, and the file map.
The single source of truth for constants is `src-tauri/src/intelligence/thresholds.rs`.

## Windows memory primer

See `docs/WINDOWS-MEMORY.md` for Working Set, Private Bytes, Commit and Commit Limit, Standby and Modified, Pagefile, Paged and Nonpaged Pool, Memory Pressure, Page Faults, soft versus hard faults, and why trimming often shows no lasting benefit.

## Development

See `docs/DEVELOPMENT.md` for environment setup, project structure, coding constraints, and verify commands.

## Testing

See `docs/TESTING.md` for `cargo test`, `vitest`, mock fixtures, and the leak-test gate.

## References

- Working Set: https://learn.microsoft.com/en-us/windows/win32/memory/working-set
- Memory Performance Information: https://learn.microsoft.com/en-us/windows/win32/api/psapi/nf-psapi-getperformanceinfo
- EmptyWorkingSet: https://learn.microsoft.com/en-us/windows/win32/api/psapi/nf-psapi-emptyworkingset
- Process Security and Access Rights: https://learn.microsoft.com/en-us/windows/win32/procthread/process-security-and-access-rights
- windows-rs: https://github.com/microsoft/windows-rs
- Tauri v2: https://v2.tauri.app
- RAMMap (conceptual only): https://learn.microsoft.com/en-us/sysinternals/downloads/rammap

## Version

Current version is 0.1.0 (`package.json`, `src-tauri/Cargo.toml`, `src-tauri/tauri.conf.json`).

## License

UNKNOWN (no license file was found in the repository at the time of writing).
