# SefiRAM — Build Specification v2

## Intelligent Windows Memory Optimization

You are a **Senior Windows Systems Engineer, Rust Engineer, Desktop Application Architect, Performance Engineer, Security Engineer, and UI/UX Engineer**.

Build a production-quality Windows desktop application called **SefiRAM**.

### Product tagline

> **Understand your memory. Optimize what matters.**

SefiRAM is an intelligent Windows memory monitoring and optimization utility.

It is NOT a gimmicky "RAM cleaner."

The application must understand Windows memory behavior, detect genuine memory pressure, identify problematic or unnecessarily memory-heavy processes, and perform safe, measurable optimization.

The primary objective is:

**LOWER MEMORY PRESSURE + LOWER PAGING + BETTER RESPONSIVENESS + SYSTEM STABILITY**

Do NOT optimize RAM simply to make the RAM percentage look smaller.

---

# 1. AUTONOMOUS EXECUTION

Treat this specification as the **complete product specification and source of truth**.

Do not ask the user to make basic implementation decisions.

Make reasonable engineering decisions yourself.

If multiple implementations are possible, prioritize:

1. Safety
2. Correctness
3. Native Windows compatibility
4. Performance
5. Maintainability
6. User experience
7. Visual polish

Do not add unnecessary dependencies.

Do not add features that conflict with the product philosophy.

Work autonomously through the development phases.

### Mandatory human checkpoints

Stop and request human review before merging changes to:

* `SafetyManager` classification logic
* The protected-process list
* Any code path that calls a Windows API which modifies process state
* Any change to elevation behavior

Everything else proceeds autonomously.

---

# 2. TARGET PLATFORM

Primary target:

* Windows 10 (1809+)
* Windows 11
* 64-bit x86-64

The application should detect:

* Windows version and build number
* OS architecture
* Total RAM
* CPU model and logical core count
* Pagefile configuration
* Administrator/elevation status

Core functionality must work completely offline.

### Build environment requirement

Tauri cannot reliably cross-compile a Windows installer from macOS or Linux.

Before starting, verify the development machine is Windows x86-64.

If the machine is NOT Windows:

* State this clearly.
* Continue development of platform-independent logic (intelligence layer, scoring, UI, tests) against the mock provider.
* Configure a GitHub Actions workflow using a `windows-latest` runner to produce the real build.
* Do not claim Definition of Done is met until a real Windows build has run.

---

# 3. REQUIRED TECHNOLOGY

Pin the following. Do not substitute.

### Backend

**Rust** (stable, 2021 edition)

### Windows API bindings

**`windows` crate (windows-rs)** — official Microsoft bindings.

Do NOT use `winapi`. Do NOT mix both.

### Desktop framework

**Tauri 2.x**

Use Tauri v2 plugin APIs specifically:

* `tauri-plugin-autostart`
* `tauri-plugin-notification`
* `tauri-plugin-single-instance`
* `tauri-plugin-store` (settings persistence)
* Tray via Tauri v2 `TrayIconBuilder`

Do not use Tauri v1 patterns (`SystemTray`, `tauri::Builder::system_tray`).

### Frontend

**React 18 + TypeScript** (strict mode on)

### Styling

**Tailwind CSS**

### Charts

**uPlot** with a thin React wrapper.

Do NOT use Recharts, Chart.js, or Victory. At a 1-second update rate they re-render the full component tree and will break the CPU budget in Section 24.

### Local persistence

* Settings and exclusions → `tauri-plugin-store` (JSON)
* Memory history → in-memory ring buffers, optionally flushed to SQLite (`rusqlite`, bundled feature) only for the 24-hour tier

Do NOT use:

* Cloud databases
* Authentication
* Remote backend servers
* API keys
* Required internet connectivity
* Telemetry of any kind

---

# 4. APPLICATION ARCHITECTURE

Use a clean separation between Windows APIs, business logic, and UI.

```text
SefiRAM
│
├── Platform Layer (trait-abstracted)
│   ├── SystemProvider trait
│   ├── WindowsProvider (real)
│   └── MockProvider (simulation + tests)
│
├── System Monitoring
│   ├── Memory Monitor
│   ├── Process Monitor
│   └── Performance Monitor
│
├── Intelligence Layer
│   ├── Memory Pressure Engine
│   ├── Process Risk Engine
│   ├── Candidate Scoring
│   ├── Memory Growth Detection
│   └── Health Score
│
├── Optimization Layer
│   ├── Optimization Engine
│   ├── SafetyManager
│   └── Before/After Analyzer
│
├── Persistence
│   ├── Settings
│   ├── History
│   └── Exclusions
│
└── Tauri / React UI
```

### SystemProvider trait — mandatory

Define a single trait that abstracts every Windows call:

```rust
pub trait SystemProvider: Send + Sync {
    fn system_info(&self) -> Result<SystemInfo, ProviderError>;
    fn memory_snapshot(&self) -> Result<MemorySnapshot, ProviderError>;
    fn enumerate_processes(&self) -> Result<Vec<ProcessSnapshot>, ProviderError>;
    fn process_detail(&self, pid: u32) -> Result<ProcessDetail, ProviderError>;
    fn foreground_pid(&self) -> Option<u32>;
    fn user_idle_millis(&self) -> u64;
    fn trim_working_set(&self, pid: u32) -> Result<TrimOutcome, ProviderError>;
}
```

This trait serves three requirements at once: unit testing without Windows, simulation mode (Section 26), and clean separation of concerns.

The intelligence layer, optimization layer, and UI must depend only on the trait — never on `windows-rs` types directly.

The frontend must NEVER directly execute Windows operations.

All system-changing operations must go through the backend and `SafetyManager`.

---

# 5. POLLING ARCHITECTURE

Polling belongs in Rust, not the frontend.

Requirements:

* A single background thread (or Tokio task) owns the sampling loop.
* It emits Tauri events to the frontend (`memory://snapshot`, `process://snapshot`).
* The frontend NEVER uses `setInterval` to invoke Tauri commands.
* Sampling pauses when the window is hidden and only the tray is active — reduce to the slowest tier.

### Tiered sampling rates

Memory counters and process enumeration have very different costs. Do not run them at the same rate.

```text
Memory counters:        1s   (configurable 500ms / 1s / 2s / 5s)
Process enumeration:    3s   (configurable 2s / 3s / 5s / 10s)
Publisher/signature:    lazy, on-demand, cached permanently per path
Full process detail:    on-demand only (detail view open)
```

Full authenticode verification (`WinVerifyTrust`) is expensive. Never run it during enumeration. Resolve it lazily when a process detail view opens, and cache the result keyed by executable path + file size + mtime.

---

# 6. REAL WINDOWS MEMORY MONITORING

Monitor, where available:

```text
Total Physical Memory
Used Memory
Available Memory
Free Memory
Active Memory
Standby Memory
Modified Memory
Commit Usage
Commit Limit
Commit Percentage
Pagefile Usage
Paged Pool
Nonpaged Pool
System Cache
Page Fault Activity
Hard Page Fault Activity
```

### Data source rules

* Physical/commit totals → `GlobalMemoryStatusEx` and `GetPerformanceInfo`
* Paged/nonpaged pool, system cache → `GetPerformanceInfo`
* Page faults / sec, hard faults (`Memory\Pages Input/sec`), pagefile usage → PDH performance counters
* Per-process metrics → direct Win32 calls (Section 7)

### Undocumented APIs — forbidden

Standby, Modified, and Zeroed page list sizes are only exposed through `NtQuerySystemInformation(SystemMemoryListInformation)`, which is undocumented and unstable across builds.

Do NOT call it.

Instead:

* Source what is available from PDH (`Memory\Standby Cache * Bytes` counters expose standby cache tiers on supported builds).
* Where a metric genuinely cannot be obtained through documented APIs, return `Unavailable` and render it in the UI as `—` with a tooltip explaining why.

Never fake, estimate, interpolate, or hardcode a memory statistic. An honest `—` is correct. An invented number is a defect.

The RAMMap reference in Section 35 is for conceptual understanding of the memory lists only — not a mandate to replicate its undocumented data access.

---

# 7. PROCESS MONITORING

Enumerate running processes and collect, where permitted:

```text
Process Name
PID
Executable Path
Publisher (lazy)
CPU Usage
Working Set
Private Bytes
Commit Size
Peak Working Set
Paged Pool
Nonpaged Pool
Page Fault Count
Thread Count
Handle Count
Process Start Time
```

### Access mask rules

Always request the least privilege that works, and fall back:

1. Try `PROCESS_QUERY_LIMITED_INFORMATION` first — it succeeds unelevated on far more processes than `PROCESS_QUERY_INFORMATION`.
2. Fall back to `PROCESS_QUERY_INFORMATION` only if the limited mask fails and the metric requires it.
3. For trimming, request `PROCESS_SET_QUOTA` separately and only at the moment of the operation. Never hold it open.

Close every handle. Use an RAII wrapper type for handles — no manual `CloseHandle` calls scattered through the codebase.

### CPU usage calculation

Per-process CPU must be computed as a delta, not a snapshot:

```text
cpu_percent = (kernel_delta + user_delta)
              / (elapsed_100ns * logical_core_count)
              * 100
```

Use `GetProcessTimes` and store the previous sample per PID. Discard the first sample for a newly seen PID (no baseline yet). Handle PID reuse by also comparing process start time.

### Error handling — non-negotiable

Gracefully handle:

* Access denied
* Protected processes
* Elevated processes
* Processes terminating mid-enumeration
* Invalid handles
* Missing metrics

**No `.unwrap()`, `.expect()`, or panicking indexing is permitted anywhere in the platform layer.** Every Windows call returns a `Result`. A process disappearing during inspection must degrade to a skipped row, never a crash.

Add a CI lint (`clippy::unwrap_used`, `clippy::expect_used`) denied at module level for the platform layer.

---

# 8. MEMORY PRESSURE ENGINE

Do NOT define memory health using RAM percentage alone.

Consider:

* Available memory (absolute MB, not just %)
* Commit pressure (commit / commit limit)
* Paging activity (pages input/sec sustained)
* Hard page faults
* Sustained pressure over a rolling window
* Working-set pressure
* Pagefile pressure
* Kernel pool behavior
* Process memory growth

Classify system state:

```text
NORMAL
LOW
MODERATE
HIGH
CRITICAL
```

### Determinism requirement

All thresholds and weights must live as named constants in a single module (`intelligence/thresholds.rs`), documented with the reasoning for each value.

Do not scatter magic numbers. Do not let the classifier drift between builds. Tests assert against these constants.

Pressure classification must require a sustained window (default 15 seconds) before escalating a level, and a longer window (default 30 seconds) before de-escalating. This prevents flapping.

Example:

A system using 90% RAM with low paging and healthy available memory may be completely normal.

A system using 70% RAM while continuously paging is experiencing real memory pressure.

The system must understand this difference.

---

# 9. MEMORY HEALTH SCORE

Create a 0–100 memory health score.

Do NOT calculate it from RAM percentage alone.

Weighted inputs (define exact weights as constants, document them in `WINDOWS-MEMORY.md`):

```text
Memory Pressure
Available Memory
Commit Pressure
Paging Activity
Sustained Pressure
Kernel Pool Behavior
Abnormal Process Growth
```

The score function must be pure and unit-testable: `fn health_score(inputs: &HealthInputs) -> ScoreResult`.

`ScoreResult` must carry both the number and the ordered list of contributing factors, so the UI explanation is generated from real data — never a hardcoded string.

Example output:

```text
92 / 100
Excellent

Memory pressure is low.
Paging activity is minimal.
No abnormal process growth detected.
```

Or:

```text
41 / 100
Needs Attention

Memory pressure is high.
Available memory is low.
Docker and Chrome are consuming significant memory.
```

Always explain why the score has its current value.

---

# 10. PROCESS RISK CLASSIFICATION

Create a centralized `SafetyManager`.

Every optimization operation MUST pass through it. No exceptions, no bypass path, no "force" flag.

Classify processes:

```text
SAFE
LOW_RISK
MODERATE_RISK
HIGH_RISK
PROTECTED
UNKNOWN
```

Protect critical Windows processes and system components:

```text
System
Registry
Memory Compression
smss.exe
csrss.exe
wininit.exe
services.exe
lsass.exe
winlogon.exe
svchost.exe
dwm.exe
fontdrvhost.exe
ctfmon.exe
```

### Do not rely on process names alone

Name matching alone is spoofable. Combine:

* Executable path resides under `%SystemRoot%\System32` or `%SystemRoot%`
* Process is running as `SYSTEM` / `LOCAL SERVICE` / `NETWORK SERVICE`
* `IsProcessCritical` returns true
* Process is a protected process light (PPL) — handle open fails with a specific error
* Session 0 membership

Any single strong signal → `PROTECTED`.

`UNKNOWN` must be treated as `HIGH_RISK` for optimization purposes. Fail closed, never open.

Never automatically terminate any process. SefiRAM does not have a kill feature at all in v1.

---

# 11. SAFE RAM OPTIMIZATION

Implement targeted, evidence-based optimization.

### Primary optimization technique

Working-set trim via `EmptyWorkingSet` (psapi) on appropriate non-critical background processes.

Requires a handle with `PROCESS_QUERY_INFORMATION | PROCESS_SET_QUOTA`.

### The soft-fault caveat — must be implemented

On modern Windows, trimming a working set frequently results in the process immediately soft-faulting the same pages back in from the standby list. The RAM number drops, then returns within seconds, and nothing improved.

This is exactly the cosmetic behavior this product exists to avoid.

Therefore the Before/After Analyzer MUST:

1. Sample immediately after the trim (T+0).
2. Sample again at T+10s and T+30s.
3. Compare working set at T+30s to the pre-trim baseline.
4. If the working set has returned to within 80% of baseline, classify the outcome as **`REVERTED`**, not a success.
5. Record `REVERTED` outcomes per process and de-prioritize that process in future candidate ranking.
6. Report honestly to the user.

Example honest reporting:

```text
Trimmed 4 processes.
3 reverted within 30 seconds — those pages were actively in use.
1 sustained: Slack released 340 MB.

Net sustained recovery: 340 MB.
```

### Forbidden operations

Do NOT:

* Kill any process
* Continuously trim working sets
* Empty RAM on a timer
* Purge the standby list (this destroys the file cache and causes disk thrash — it is the single most common gimmick-cleaner behavior and is explicitly banned)
* Call `SetSystemFileCacheSize` to flush cache
* Disable Windows services
* Modify the registry for optimization purposes
* Manipulate the pagefile
* Claim performance improvements not present in the measured data
* Perform "RAM boosts"
* Optimize simply because RAM exceeds a percentage threshold

Working-set trimming is an optimization tool, not a magic RAM generator.

Use it only when there is a measurable reason and a measurable result.

---

# 12. SMART OPTIMIZE

Workflow:

```text
Monitor
   ↓
Detect sustained memory pressure (≥ 30s at HIGH or above)
   ↓
Identify candidate processes
   ↓
Exclude protected processes (SafetyManager)
   ↓
Exclude foreground process
   ↓
Exclude processes active in last N seconds
   ↓
Apply user exclusions
   ↓
Rank candidates
   ↓
Apply safest optimization, one at a time
   ↓
Measure result (T+0, T+10s, T+30s)
   ↓
Stop as soon as pressure improves a level
```

### Foreground and idle detection

* Foreground process → `GetForegroundWindow` + `GetWindowThreadProcessId`
* User idle time → `GetLastInputInfo`
* Process idle → CPU below threshold for a sustained window, tracked per PID

If the user has been active in the last 5 seconds, never trim the foreground process or its children.

### Candidate ranking

Rank on:

* Working set size (higher = better candidate)
* Idle duration (longer = better candidate)
* CPU activity (lower = better candidate)
* Memory growth trend
* Process risk (SAFE > LOW_RISK; nothing above MODERATE_RISK is eligible)
* User preferences
* Previous optimization results — a process that produced `REVERTED` twice is demoted heavily

A large inactive background application should generally rank above an actively used application.

### Cooldown defaults

```text
Per-process cooldown:        5 minutes
Global Smart Optimize:       10 minutes
Post-optimization freeze:    60 seconds (no new runs while measuring)
```

---

# 13. BEFORE/AFTER ANALYSIS

Every optimization captures snapshots before, at T+0, T+10s, and T+30s.

```text
BEFORE

RAM Used:       14.2 GB
Available:       1.8 GB
Commit:         17.1 GB
Pressure:       HIGH
```

```text
AFTER (T+30s, sustained)

RAM Used:       11.9 GB
Available:       4.1 GB
Commit:         16.9 GB
Pressure:       MODERATE
```

Report:

* Sustained memory recovered
* Memory that reverted
* Available memory change
* Commit change
* Pressure change
* Processes optimized
* Processes skipped, with the reason for each skip

Only report "memory recovered" when the T+30s measurement supports it.

If optimization has little effect:

> Windows is already managing memory efficiently. Optimization produced minimal improvement.

That is a successful and acceptable outcome. Present it as such — not as a failure state, and not with a retry prompt.

---

# 14. MEMORY HISTORY

Maintain lightweight historical data with explicit downsampling. Do not store 86,400 raw samples per day.

```text
Tier 1:  1s resolution,  in-memory ring buffer, last 5 minutes
Tier 2:  10s aggregates, in-memory ring buffer, last 1 hour
Tier 3:  60s aggregates, SQLite,                last 24 hours
```

Aggregates store min / max / mean per window, not just the last value — otherwise spikes vanish from the chart.

Track:

```text
Timestamp
RAM Usage
Available RAM
Commit
Pagefile
Memory Pressure
Top Processes (top 5 only)
```

UI time ranges: 5 minutes, 30 minutes, 1 hour, 6 hours, 24 hours.

Hard cap the SQLite file at 20 MB. Prune oldest rows on write. Vacuum weekly.

---

# 15. ABNORMAL MEMORY GROWTH DETECTION

Track process private bytes over time.

```text
Chrome

1:00 PM    850 MB
1:10 PM    920 MB
1:20 PM    1.05 GB
1:30 PM    1.24 GB
1:40 PM    1.43 GB
```

Detect:

* Sustained monotonic growth over a minimum window (default 20 minutes)
* Growth rate (MB/min)
* Peak memory
* Growth while CPU is idle (stronger signal)
* Long-term trend via linear regression slope + R²

Require both a minimum slope AND a minimum R² before flagging — a noisy sawtooth is not growth.

Report:

> Potential abnormal memory growth detected.

Do NOT claim a confirmed memory leak. Ever. The wording is always "potential" and the UI must state that normal applications legitimately grow under load.

---

# 16. MAIN DASHBOARD

Create a premium Windows 11-style dashboard.

```text
RAM

12.4 / 16 GB
77%

Memory Pressure
LOW

Available
3.6 GB

Commit
14.2 / 24 GB

Pagefile
2.1 GB
```

### Top Memory Consumers

```text
Chrome       2.4 GB
Docker       1.1 GB
Discord      620 MB
VS Code      580 MB
```

Each process row displays: Memory, CPU, Trend, Risk, Action.

Main actions: **Optimize RAM**, **Smart Optimize**.

When health is good, the dashboard must say so plainly and de-emphasize the optimize buttons. Do not manufacture urgency.

---

# 17. OPTIMIZATION RESULT SCREEN

```text
Optimization Complete

Available RAM
1.2 GB → 4.1 GB

Memory Pressure
HIGH → MODERATE

Processes Optimized
4

Processes Skipped
17
```

Skipped processes must be expandable, showing the reason per process (protected / foreground / excluded / cooldown / recently reverted / insufficient memory).

Make optimization completely transparent. The user must be able to understand exactly what SefiRAM did and did not do.

---

# 18. PROCESS DETAILS

```text
Process Name
PID
Executable Path
Publisher

CPU
Working Set
Private Bytes
Commit
Peak Working Set

Threads
Handles
Start Time

Memory Trend
Risk Level
```

Actions:

```text
Optimize
Add to Exclusions
Stop Monitoring
Open File Location
```

Any state-changing operation requires explicit confirmation.

If a metric is unavailable due to permissions, show `—` plus an inline **"Requires elevation"** affordance (Section 25) — do not show zero.

---

# 19. USER EXCLUSIONS

Allow users to configure per process:

```text
Never Optimize
Always Optimize When Idle
Ignore (hide from lists)
```

Exclusions match on executable path, not process name, to avoid spoofing and PID reuse issues.

Respect exclusions everywhere: manual optimization, Smart Optimize, automatic optimization, CLI.

Exclusions are enforced inside `SafetyManager`, not at the call site — so no code path can forget them.

---

# 20. SYSTEM TRAY

Implement a Windows system tray using Tauri v2 `TrayIconBuilder`.

```text
SefiRAM

RAM: 72%
Pressure: LOW

Optimize RAM
Smart Optimize ✓

Open Dashboard
Settings
Exit
```

Support:

* Start with Windows
* Minimize to tray
* Tray tooltip status
* Pause monitoring

Update the tray icon/tooltip at most once per 5 seconds regardless of poll rate — tray updates are surprisingly expensive.

---

# 21. STARTUP & REGISTRY POLICY

Section 11 forbids registry modification. That ban applies to **optimization** operations only.

Autostart is the single permitted exception:

* Use `tauri-plugin-autostart`, which writes `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`.
* Only after explicit user opt-in via a settings toggle.
* Only under HKCU. Never HKLM.
* Removing the toggle must fully remove the key.
* No scheduled tasks. No services. No other persistence mechanism.

Document this exception explicitly in `SECURITY.md`.

---

# 22. NOTIFICATIONS

Use `tauri-plugin-notification`.

```text
High Memory Pressure

Your system has been under high memory pressure for 45 seconds.

RAM: 15.2 / 16 GB
Available: 620 MB

[Optimize Now]
[Ignore]
```

Notify for: high pressure, critical pressure, abnormal memory growth, optimization completed.

### Cooldown defaults

```text
High pressure:        15 minutes
Critical pressure:     5 minutes
Abnormal growth:       60 minutes per process
Optimization done:     no cooldown (user-initiated)
```

"Ignore" suppresses that notification type for 1 hour. Provide a "don't show again" option per type.

---

# 23. SETTINGS

### General
* Start with Windows
* Minimize to tray
* Theme (system / dark / light)

### Monitoring
* Memory poll interval
* Process poll interval
* History retention

### Smart Optimization
* Enable/disable
* Minimum idle duration
* Minimum memory threshold
* Optimization cooldown

### Notifications
* Enable/disable each type

### Exclusions
* Process whitelist/blacklist

### Advanced
* Simulation mode (dev builds only)
* Export diagnostics bundle (local file, never uploaded)

---

# 24. DIAGNOSTICS & PERFORMANCE BUDGET

### Diagnostics page

**Physical Memory:** Active, Standby, Modified, Free, Zeroed (mark unavailable metrics as `—`)

**Kernel:** Paged Pool, Nonpaged Pool

**Commit:** Committed, Commit Limit, Commit %

**Pagefile:** Used, Available, Usage %

**Processes:** Sortable, filterable table

### SefiRAM's own budget — enforced, not aspirational

```text
Idle RSS:            < 100 MB
Average CPU:         < 1% on a 4-core machine
Startup to first paint: < 2s
```

Add a self-monitoring panel in Diagnostics showing SefiRAM's own working set and CPU. If a RAM optimizer cannot show its own numbers, it has no credibility.

Add an integration test that runs the app for 10 minutes under the mock provider and asserts RSS growth is under 10 MB — this catches leaks in the history buffers.

---

# 25. SECURITY, PRIVACY & ELEVATION

SefiRAM must be local-first.

* No telemetry, ever — not opt-out, not present
* No cloud dependency
* No user account
* No process information leaves the machine
* No arbitrary command execution
* No hidden privilege escalation
* No remote process control
* Full functionality offline

### Elevation model — resolves the Section 7 / Section 25 tension

Full per-process metrics for processes owned by other users require elevation. Blanket-requesting admin at launch is unacceptable.

Therefore:

1. Launch unelevated by default. Always.
2. Collect everything obtainable unelevated (which is most user-owned processes).
3. Where a metric is inaccessible, display `—` with a per-row **"Requires elevation"** affordance.
4. Relaunching elevated uses `ShellExecuteEx` with the `runas` verb, triggered only by explicit user action, with a dialog explaining exactly what elevation enables.
5. Never install a helper service, driver, or scheduled task to obtain persistent privilege.
6. The manifest must NOT set `requireAdministrator`. Use `asInvoker`.

### Code signing

An unsigned Tauri installer will trigger SmartScreen and be flagged by some EDR products. Additionally, an application that opens handles to many processes and calls `EmptyWorkingSet` matches heuristic malware behavior.

Required:

* Document this risk in `SECURITY.md`.
* Structure the build to accept a signing certificate via environment variable (`WINDOWS_CERTIFICATE`, `WINDOWS_CERTIFICATE_PASSWORD`) in the Tauri config.
* If no certificate is available, produce an unsigned build and state clearly in `README.md` that it is a development build which will show a SmartScreen warning.

### No auto-update in v1

Do not implement, scaffold, or configure the Tauri updater. Ship a static installer.

---

# 26. MOCK / SIMULATION MODE

Implemented as `MockProvider` behind the `SystemProvider` trait — no branching inside real code paths.

Simulate machine sizes: 8 GB, 16 GB, 32 GB, 64 GB.

Simulate scenarios:

* Normal memory
* High memory pressure
* Critical memory pressure
* Large background applications
* Abnormal memory growth
* Paging pressure
* Trim that reverts (soft-fault scenario)
* Access-denied processes
* Process disappearing mid-enumeration

Scenarios are declarative fixtures (RON or JSON), not hardcoded Rust, so new cases can be added without recompiling logic.

Simulation mode must be visually unmistakable — persistent banner reading `SIMULATION MODE — data is synthetic`. It must never be reachable in a release build.

---

# 27. CLI & SINGLE INSTANCE

```text
sefiram --status
sefiram --memory
sefiram --processes
sefiram --optimize
sefiram --diagnostics
sefiram --json          (machine-readable output for any command)
```

### Single-instance behavior

Use `tauri-plugin-single-instance`.

* If the GUI is already running, CLI commands must forward to the running instance over the single-instance IPC channel and print its response. Never spin up a second monitoring loop.
* If no instance is running, the CLI runs headless, performs the operation, prints, and exits without showing a window.
* CLI exit codes: `0` success, `1` operation failed, `2` invalid arguments, `3` insufficient privileges.

CLI operations use the exact same `SafetyManager` path as the GUI. No separate code path, no bypass flags.

---

# 28. UI DESIGN & ACCESSIBILITY

SefiRAM should look like a **professional Windows system utility**.

Visual direction:

* Windows 11 / Fluent-inspired
* Premium dark mode (light mode supported)
* Clean typography — Segoe UI Variable where available
* Subtle acrylic/mica, used sparingly
* Professional charts
* Minimal, purposeful animation
* Clear status indicators

Avoid:

* RGB gamer aesthetics
* Fake hacker interfaces
* Excessive neon or gradients
* Fake "RAM freed" animations
* Fake performance numbers
* Countdown timers or urgency manufacturing

### Accessibility target: WCAG 2.1 AA

* All text meets 4.5:1 contrast; large text 3:1
* Status is never communicated by color alone — always pair with text or icon
* Full keyboard navigation, visible focus rings, logical tab order
* Proper ARIA roles on the process table (`role="grid"`), sortable headers announce sort state
* Live regions for pressure-state changes, `aria-live="polite"`
* Respect `prefers-reduced-motion`
* Charts have accessible text summaries

---

# 29. TESTING

Unit and integration tests for:

* Memory pressure calculations (against fixed threshold constants)
* Health score (pure function, table-driven tests)
* Process scoring and ranking
* Safety classification, including spoofed-name cases
* Protected process list
* Exclusions enforced through every entry point (manual, smart, auto, CLI)
* Memory growth detection (including negative cases — sawtooth must not flag)
* Optimization cooldown
* Configuration persistence and migration
* Before/after measurement, including the `REVERTED` path
* History downsampling and retention pruning

Windows API failure cases, driven through `MockProvider`:

* Access denied
* Process disappears between enumeration and detail fetch
* Invalid handle
* Protected process
* Missing metric
* Insufficient permissions
* PID reuse

The application must never crash because a Windows process disappears. There must be a test proving this.

CI: `cargo clippy -- -D warnings`, `cargo test`, `cargo fmt --check`, `tsc --noEmit`, `vitest`.

---

# 30. DEVELOPMENT PHASES

## Phase 1 — Foundation
Tauri 2 app, React UI, `SystemProvider` trait + both impls, Windows detection, real RAM monitoring, real process enumeration, basic dashboard, Rust-side polling loop with event emission.

**Build and run before continuing.**

## Phase 2 — Intelligence
Memory pressure engine, health score, process risk classification, memory history with downsampling, uPlot charts.

## Phase 3 — Optimization
SafetyManager, working-set optimization, candidate scoring, before/after analysis with T+30s revert detection, exclusions.

## Phase 4 — Smart Optimization
Smart Optimize, foreground/idle detection, memory growth detection, cooldowns, recommendations.

## Phase 5 — System Integration
Tray, notifications, autostart, settings, CLI with single-instance forwarding.

## Phase 6 — Diagnostics & Polish
Advanced diagnostics, self-monitoring panel, performance tuning, security review, accessibility audit, simulation fixtures, NSIS installer.

---

# 31. DEVELOPMENT LOOP

```text
INSPECT → PLAN → IMPLEMENT → BUILD → RUN → TEST → DEBUG → REVIEW → IMPROVE → CONTINUE
```

Do not stop at scaffolding.

Actually build and test the application.

If something fails, diagnose and fix it before continuing.

Do not repeatedly ask for permission to proceed — except at the checkpoints defined in Section 1.

---

# 32. DOCUMENTATION

```text
README.md
ARCHITECTURE.md
WINDOWS-MEMORY.md
SECURITY.md
DEVELOPMENT.md
TESTING.md
```

`WINDOWS-MEMORY.md` must explain: Working Set, Private Bytes, Commit, Commit Limit, Standby Memory, Modified Memory, Pagefile, Paged Pool, Nonpaged Pool, Memory Pressure, Page Faults, soft vs hard faults, and why trimming a working set often produces no lasting benefit.

`SECURITY.md` must cover: the elevation model, the HKCU autostart exception, the code-signing situation, the EDR false-positive risk, and the explicit list of forbidden operations.

Use official Microsoft documentation as the primary technical reference.

---

# 33. DEFINITION OF DONE

SefiRAM is NOT complete when the UI has been generated.

Complete means:

* Compiles clean with `-D warnings`
* Launches on Windows 10 and Windows 11
* Real RAM metrics displayed; unavailable metrics show `—`, never fabricated values
* Real process metrics displayed
* Memory pressure works and does not flap
* Health score works and explains itself from real data
* Safe optimization works
* Before/after measurement works, including `REVERTED` detection at T+30s
* Smart Optimize works
* Protected processes are provably safe (tests pass, including spoofed-name cases)
* Exclusions enforced through all four entry points
* Memory history works with bounded storage
* Abnormal growth detection works, with no false positive on sawtooth fixture
* System tray works
* Notifications work with cooldowns
* Settings persist across restart
* CLI works, including forwarding to a running instance
* All tests pass
* No `unwrap`/`expect` in the platform layer
* 10-minute leak test passes
* Idle RSS < 100 MB, avg CPU < 1%
* Windows executable generated
* NSIS installer generated
* Documentation complete
* Accessibility audit passes WCAG 2.1 AA

---

# 34. FINAL PRODUCT PRINCIPLE

> **SefiRAM must optimize memory intelligently, not cosmetically.**

Never optimize just to reduce the RAM percentage.

Optimize for:

```text
LOWER MEMORY PRESSURE
+
LOWER PAGING
+
BETTER RESPONSIVENESS
+
SYSTEM STABILITY
```

A machine using 90% RAM can be perfectly healthy.

A machine using 70% RAM can be unhealthy if it is experiencing sustained paging or abnormal memory growth.

If the honest answer is "Windows is already handling this well," say that. Reporting no action needed is a feature, not a failure.

---

# 35. TECHNICAL REFERENCES

* Windows Working Set — https://learn.microsoft.com/en-us/windows/win32/memory/working-set
* Memory Performance Information — https://learn.microsoft.com/en-us/windows/win32/api/psapi/nf-psapi-getperformanceinfo
* EmptyWorkingSet — https://learn.microsoft.com/en-us/windows/win32/api/psapi/nf-psapi-emptyworkingset
* Process Security and Access Rights — https://learn.microsoft.com/en-us/windows/win32/procthread/process-security-and-access-rights
* windows-rs — https://github.com/microsoft/windows-rs
* Tauri v2 — https://v2.tauri.app
* RAMMap (conceptual reference only) — https://learn.microsoft.com/en-us/sysinternals/downloads/rammap
* Windows Performance Troubleshooting — https://learn.microsoft.com/en-us/troubleshoot/windows-server/performance/troubleshoot-performance-problems-in-windows

---

# START NOW

1. Verify the development machine is Windows x86-64. If not, follow Section 2.
2. Inspect the repository and existing environment.
3. If no suitable project exists, initialize with Rust + Tauri 2 + React + TypeScript.
4. Create the project structure, including the `SystemProvider` trait and both providers.
5. Implement Phase 1.
6. Build the application.
7. Run the application.
8. Test real Windows memory/process monitoring.
9. Fix any issues.
10. Continue through the remaining phases autonomously, stopping only at the Section 1 checkpoints.

Do not merely generate a plan.

**Build SefiRAM.**
