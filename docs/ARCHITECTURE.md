# SefiRAM -- Architecture

**Audience:** contributors and reviewers who need to navigate the codebase and understand how Windows data flows to the UI without bypassing safety.

**What you will do:** locate any feature by layer, trace a metric from OS call to pixel, and verify that optimization cannot bypass the safety gate.

## Quickstart

File tree target from the implementation plan is the real tree:

```text
src-tauri/src/
  lib.rs                # Tauri setup, managed state, setup order
  commands.rs           # Thin Tauri command bridges
  platform/
    mod.rs              # SystemProvider trait (the sole OS seam)
    types.rs            # MemorySnapshot, ProcessSnapshot, ProcessDetail, TrimOutcome
    error.rs            # ProviderError variants
    handle.rs           # SafeHandle RAII wrapper
    windows/
      mod.rs            # WindowsProvider (real implementation)
      pdh.rs            # PDH counters with locale fallback
      process.rs        # EmptyWorkingSet primitive
      input.rs          # foreground PID and user idle
      risk.rs           # risk signal collection
      elevation.rs      # ShellExecuteEx runas path
      sysinfo.rs        # included in mod.rs in this tree
    mock/
      mod.rs            # MockProvider
      fixtures/*.json   # declarative scenarios
    simulation.rs       # SimulationProvider wrapper
  monitor/
    sampler.rs          # tiered sampling loop, event emission
    cpu.rs              # delta CPU with PID-reuse guard
    history.rs          # three-tier history and SQLite cap
    idle.rs             # per-PID idle tracking
    self_monitor.rs     # own process working set and CPU
  intelligence/
    thresholds.rs       # single source for every tunable constant
    pressure.rs         # classify + hysteresis
    health.rs           # health_score pure function
    risk.rs             # risk classification
    growth.rs           # regression + R2 guard
    candidates.rs       # weighted candidate ranking
  optimize/
    safety.rs           # SafetyManager (single gate)
    engine.rs           # Smart Optimize workflow
    analyzer.rs         # T+0/T+10/T+30 with REVERTED rule
    cooldown.rs         # per-process, global, freeze windows
    manual.rs           # manual optimization runner
  persistence/
    settings.rs         # versioned Settings store
    exclusions.rs       # path-keyed exclusions
  cli/
    args.rs, output.rs, mod.rs  # CLI parsing, forwarding, headless execute
  tray.rs               # TrayIconBuilder menu
  notify.rs             # cooldown-aware notifications

src/
  lib/types.ts          # TS mirror of platform/types.rs
  lib/events.ts         # event name constants
  lib/format.ts         # bytes and percent helpers
  lib/diagnostics.ts    # unavailable tooltip + budget helpers
  hooks/useMemoryStream.ts, useProcessStream.ts, useSelfMetrics.ts
  components/dashboard/ # tiles, table, recommendations
  components/diagnostics/ # metric cards, process table, self panel
  components/charts/    # uPlot wrapper and range selector
```

Check that Tauri is v2 in `src-tauri/Cargo.toml` (`tauri = { version = "2" }`) and in `src-tauri/tauri.conf.json` (`$schema` points to `tauri.app/config/2`).

## Layer diagram (from spec Section 4)

```text
SefiRAM
  Platform Layer (trait-abstracted)
    SystemProvider trait
    WindowsProvider (real)
    MockProvider (simulation + tests)
    SimulationProvider (settings-gated wrapper)
  System Monitoring
    Memory Monitor (sampler memory tier)
    Process Monitor (sampler process tier)
    Performance Monitor (PDH session)
  Intelligence Layer
    Memory Pressure Engine
    Process Risk Engine
    Candidate Scoring
    Memory Growth Detection
    Health Score
  Optimization Layer
    Optimization Engine (SmartEngine + ManualRunner)
    SafetyManager
    Before/After Analyzer
  Persistence
    Settings (SharedSettings + SettingsStore)
    History (HistoryStore with tiers)
    Exclusions (ExclusionStore)
  Tauri / React UI
```

## Platform layer -- the sole seam

`SystemProvider` in `src-tauri/src/platform/mod.rs` defines seven methods:

```rust
system_info
memory_snapshot
enumerate_processes
process_detail
foreground_pid
user_idle_millis
trim_working_set
```

Rules:

- Only `src-tauri/src/platform/` may import `windows` crate types.
  Integration test `tests/no_windows_outside_platform.rs` walks every `.rs` file outside `platform/` and fails on any `windows::` path.
- Every Windows call returns `Result`.
  The module is annotated `#![deny(clippy::unwrap_used, clippy::expect_used)]`.
  A vanishing process degrades to a skipped row, never a panic.
- Handles are RAII.
  `src-tauri/src/platform/handle.rs` wraps `HANDLE` and closes exactly once on `Drop`.
  No `CloseHandle` appears elsewhere in the codebase (guarded by `tests/no_closehandle_outside_handle.rs`).
- Access masks follow least privilege.
  Enumeration tries `PROCESS_QUERY_LIMITED_INFORMATION` first, then `PROCESS_QUERY_INFORMATION` (`src-tauri/src/platform/windows/mod.rs:try_open_process`).
  Trimming requests `PROCESS_QUERY_INFORMATION | PROCESS_SET_QUOTA` once at call time (`src-tauri/src/platform/windows/process.rs:trim_working_set`).

### WindowsProvider real sources

Documented APIs only (see `src-tauri/src/platform/windows/mod.rs` header table):

- OS version and build: registry `HKLM\SOFTWARE\Microsoft\Windows NT\CurrentVersion` (`CurrentMajorVersionNumber`, `CurrentBuildNumber`, `UBR`).
- CPU model: registry `HKLM\HARDWARE\DESCRIPTION\System\CentralProcessor\0` `ProcessorNameString`.
- Architecture and logical cores: `GetNativeSystemInfo`.
- Total RAM: `GlobalMemoryStatusEx` `ullTotalPhys`.
- Pagefile config: registry `PagingFiles` `REG_MULTI_SZ` under `HKLM\SYSTEM\CurrentControlSet\Control\Session Manager\Memory Management`.
- Elevation: `OpenProcessToken` + `GetTokenInformation(TokenElevation)`.
- Memory totals and commit: `GlobalMemoryStatusEx` fields `ullTotalPhys`, `ullAvailPhys`, `ullTotalPageFile`, `ullAvailPageFile`.
- Kernel pools and system cache: `GetPerformanceInfo` fields `KernelPaged`, `KernelNonpaged`, `SystemCache` multiplied by `PageSize` from the same struct.
- Process list: `CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS)` plus `Process32FirstW` and `Process32NextW`.
- Per-process memory: `GetProcessMemoryInfo` with `PROCESS_MEMORY_COUNTERS_EX` where `cb` is set and `PrivateUsage` carries private bytes.
- Per-process times: `GetProcessTimes` with `FILETIME` to Unix millis conversion.
- Executable path: `QueryFullProcessImageNameW(PROCESS_NAME_WIN32)` with grow on `ERROR_MORE_DATA`.
- Handle count: `GetProcessHandleCount`.
- Standby bytes: PDH sum of `Memory\Standby Cache Core Bytes`, `Normal Priority Bytes`, `Reserve Bytes` (all three required, else `None`).
- Pagefile usage percent: PDH `Paging File(_Total)\% Usage`.
- Fault rates: PDH `Memory\Page Faults/sec` and `Memory\Pages Input/sec` (first sample is `None` until a second collection provides a delta).
- Foreground PID: `GetForegroundWindow` + `GetWindowThreadProcessId` (`src-tauri/src/platform/windows/input.rs`).
- User idle: `GetLastInputInfo` versus `GetTickCount` with wrapping subtraction.
- Working set trim: `EmptyWorkingSet` (`src-tauri/src/platform/windows/process.rs`).

Undocumented `NtQuerySystemInformation(SystemMemoryListInformation)` is never called.
Standby, Modified, and Zeroed list sizes that lack a documented source remain `None` and render as `-` (`src-tauri/src/platform/types.rs` documents each field as permanently `None`).

### MockProvider and SimulationProvider

- `MockProvider` in `src-tauri/src/platform/mock/mod.rs` loads JSON fixtures from `src-tauri/src/platform/mock/fixtures/` (`normal_16gb`, `pressure_high_16gb`, `critical_8gb`, plus `trim_reverts` and `trim_sustains`).
  It implements `SystemProvider` deterministically and halves working set on mock trim for predictable analyzer tests.
- `SimulationProvider` in `src-tauri/src/platform/simulation.rs` wraps a real provider and a mock provider.
  When `settings.simulation_mode` is true and the `simulation` Cargo feature is enabled, calls delegate to the mock.
  The UI shows a persistent `SIMULATION MODE -- data is synthetic` banner (`src/components/SimulationBanner.tsx`), and the `simulation` feature is compiled out of release builds (`src-tauri/Cargo.toml` `[features] simulation = []`).

## Polling architecture

Polling belongs in Rust, not the frontend (spec Section 5).

`src-tauri/src/monitor/sampler.rs` owns one background thread:

- Memory counters: 1 second default, configurable 500 ms / 1 s / 2 s / 5 s (`MEMORY_INTERVALS_MS`).
- Process enumeration: 3 seconds default, configurable 2 s / 3 s / 5 s / 10 s (`PROCESS_INTERVALS_MS`).
- When the main window is hidden or minimized, both tiers drop to the slowest values 5 s and 10 s (`SLOWEST_MEMORY_MS`, `SLOWEST_PROCESS_MS`, method `SamplerConfig::effective`).
- Events emitted are `memory://snapshot`, `process://snapshot`, and `self://metrics` (`MEMORY_EVENT`, `PROCESS_EVENT`, `SELF_METRICS_EVENT`).
- Frontend hooks `src/hooks/useMemoryStream.ts`, `useProcessStream.ts`, and `useSelfMetrics.ts` subscribe via `listen()`.
  `src/lib/events.ts` keeps the string constants 1:1 with the Rust side.
- Settings-driven cadence is resolved every tick by `current_config` reading `SharedSettings` (`src-tauri/src/persistence/settings.rs`).
- Every successful memory snapshot is fed to `HistoryStore`, `IdleTracker`, a `PressureRing`, the latest snapshot slot, and `GrowthTracker` (`src-tauri/src/monitor/sampler.rs:sampler_loop_with_hidden`).
- Tray tooltip updates are throttled to at most once per 5 seconds (`TRAY_TOOLTIP_THROTTLE_SECS` in `thresholds.rs`, `src-tauri/src/tray.rs`).

CPU percent is computed as a delta in `src-tauri/src/monitor/cpu.rs`:

```text
cpu_percent = (kernel_delta + user_delta) / (elapsed_100ns * logical_core_count) * 100
```

Per-PID state is keyed by `(pid, start_time_ms)` to defeat PID reuse.
The first sample for a new key yields `None`.
Zero elapsed or zero cores yields `None`.

## Intelligence layer

All thresholds live in `src-tauri/src/intelligence/thresholds.rs`.
No other file in `intelligence/` or `optimize/` introduces a bare numeric literal for these purposes (guarded by `tests/no_magic_outside_thresholds.rs`).

- Pressure engine (`pressure.rs`): pure `classify` over `PressureInputs` on five axes (available MB, commit ratio, sustained pages-in, hard faults, working-set pressure). Worst axis wins. `HysteresisState` requires 15 seconds of sustained worse readings to escalate one level and 30 seconds of sustained better readings to de-escalate one level. Inputs are built from a snapshot by `inputs_from_snapshot` so the sampler feed and the optimization report share one mapping.
- Health score (`health.rs`): pure `health_score(&HealthInputs) -> ScoreResult` over seven weighted inputs. Weights sum to 1.0 (`HEALTH_WEIGHT_*`). The result carries ordered `Factor`s so the UI generates explanations from data, not hardcoded strings.
- Risk classification (`intelligence/risk.rs` plus `platform/windows/risk.rs`): multi-signal check of path under `%SystemRoot%`, well-known SID service account, `IsProcessCritical`, PPL probe, and session 0. `UNKNOWN` maps to `HIGH_RISK` via `effective_risk`. Names alone never protect (spoof check expects path).
- Growth detection (`growth.rs`): linear regression over private bytes with slope and R2 gates. Minimum window is 20 minutes (`GROWTH_MIN_WINDOW_MILLIS`) and 10 samples. Wording is always `potential` abnormal growth.
- Candidate ranking (`candidates.rs`): weighted score of working set size, idle duration, CPU activity, growth trend, risk, user preference, and revert history. Revert demotions are 0.50 after one `REVERTED` and 0.20 after two.

## Optimization layer

- `SafetyManager` in `src-tauri/src/optimize/safety.rs` is the single gate.
  `evaluate(&ProcessSnapshot, &OptimizeContext) -> Verdict` denies in fixed security-first order: Protected, HighRisk, Unknown, Foreground, UserActive, Excluded, Cooldown, RecentlyReverted, BelowThreshold, then Allow.
  Exclusions are matched on executable path and enforced inside the manager.
  No `force` flag exists.
- `trim_working_set` in `src-tauri/src/platform/windows/process.rs` opens the handle once at call time, reads pre working set, calls `EmptyWorkingSet`, reads post, and returns `TrimOutcome { pre, post, error }`. Access denied and process gone are recorded in `error` on `Ok`, not as `Err`.
- `BeforeAfterAnalyzer` in `src-tauri/src/optimize/analyzer.rs` samples at T+0, T+10, T+30. If T+30 working set is at least 80 percent of the pre-trim baseline (`ANALYZER_REVERT_THRESHOLD_RATIO`), the result is `REVERTED`. Reverts are persisted per executable path via `RevertHistoryStore` and read back through `RevertHistory` so the analyzer and the gate share one store.
- `Cooldown` in `src-tauri/src/optimize/cooldown.rs` enforces per-process 5 minutes, global Smart Optimize 10 minutes, and a 60-second post-run freeze. Stores are JSON files under the app data dir and fail loud on corrupt content.
- `ManualRunner` in `src-tauri/src/optimize/manual.rs` and `SmartEngine` in `src-tauri/src/optimize/engine.rs` drive the full workflows through the same gate and analyzer factory. Smart Optimize requires at least 30 seconds of sustained HIGH+ pressure before it looks at candidates.

## Persistence

- Settings: `src-tauri/src/persistence/settings.rs` (`SettingsStore` + `SharedSettings` `RwLock<Settings>`). Schema version is 1 today, with lenient load for missing files, v0 migration, and unknown future versions that fall back to defaults without crash. Numeric fields are clamped at every load and save. Theme and notification flags map directly to Tauri commands `get_settings` and `set_settings` in `src-tauri/src/commands.rs`.
- Exclusions: `src-tauri/src/persistence/exclusions.rs` (`ExclusionStore`). JSON map of folded path to `{ path, mode }` with values `NeverOptimize`, `AlwaysWhenIdle`, `Ignore`. Matching is case-insensitive path equality. Enforcement is inside `SafetyManager`.
- History: `src-tauri/src/monitor/history.rs` (`HistoryStore`). Tier 1 is a 5-minute ring at 1 Hz, Tier 2 is a 1-hour ring of 10-second min/max/mean windows, Tier 3 is SQLite at 60-second min/max/mean windows for 24 hours with a 20 MB cap and weekly vacuum.
- Revert history and cooldown files live beside these under the app data dir and are managed in `src-tauri/src/lib.rs` setup.

## Tauri and React UI

`src-tauri/src/lib.rs` setup order is intentional: settings first, then autostart re-application, tray state, provider choice, the three JSON stores, notification manager, `SafetyManager`, global cooldown, analyzer factory, both runners, sampler spawn, tray setup, and CLI forwarding server.

- Frontend entry is `src/main.tsx` and `src/App.tsx` with tabs for Dashboard, Diagnostics, and Settings (`src/components/nav/ViewTabs.tsx`).
- Dashboard (`src/components/dashboard/Dashboard.tsx`) shows four memory tiles (`MemoryTiles.tsx`), recommendations (`Recommendations.tsx`), history chart (`components/charts/MemoryHistoryChart.tsx` wrapping `UPlotChart.tsx` with `uPlot` 1.6.32), process table (`ProcessTable.tsx`), and elevation affordance (`components/diagnostics/ElevationSection.tsx`).
- Diagnostics (`src/components/diagnostics/DiagnosticsPage.tsx`) renders physical memory, kernel, commit, and pagefile cards (`MetricCard.tsx`), the diagnostics process table, and `SelfMonitorPanel.tsx`.
- Styling is Tailwind CSS 4.3.3 with Fluent-inspired dark defaults (`src/styles/index.css`).
- Charts use `uPlot` with an imperative `setData` path that never re-mounts the plot per sample.

## Security and single-instance notes

- Manifest is `asInvoker` (no `requireAdministrator`) verified at four compile points in `src-tauri/src/platform/windows/mod.rs` header comment.
- Elevation relaunch uses `ShellExecuteExW` with `runas` on the current executable plus the `--elevated-relaunch` marker (`src-tauri/src/platform/windows/elevation.rs`).
- Single-instance uses `tauri-plugin-single-instance` for window focus plus a localhost TCP forwarding channel for CLI request and response (`src-tauri/src/cli/mod.rs` `LoopbackTransport` on 127.0.0.1 with port file `cli-port` under the app data dir).
- Notifications go through `tauri-plugin-notification` with per-type cooldowns and suppression files (`src-tauri/src/notify.rs`).

## References

- Working Set: https://learn.microsoft.com/en-us/windows/win32/memory/working-set
- Memory Performance Information: https://learn.microsoft.com/en-us/windows/win32/api/psapi/nf-psapi-getperformanceinfo
- EmptyWorkingSet: https://learn.microsoft.com/en-us/windows/win32/api/psapi/nf-psapi-emptyworkingset
- Process Security and Access Rights: https://learn.microsoft.com/en-us/windows/win32/procthread/process-security-and-access-rights
- windows-rs: https://github.com/microsoft/windows-rs
- Tauri v2: https://v2.tauri.app
