# SefiRAM — Implementation Plan

Companion to `SEFIRAM-SPEC-v2.md`. The spec is **what** and **why**. This plan is **order** and **done-when**.

Both files must sit in the repo root. Read the spec first. When the two disagree, the spec wins.

---

## 0. OPERATING RULES

### Progress tracking

Create `PROGRESS.md` in repo root before Task P0-T1. After every completed task, append:

```
- [x] P1-T3  Memory snapshot via GlobalMemoryStatusEx   2026-08-22  commit abc1234
```

If context is lost mid-run, re-read `PROGRESS.md` and resume at the first unchecked task. Never restart from Phase 1.

### Per-task loop

```
READ task → IMPLEMENT → RUN verify command → FIX until green → COMMIT → UPDATE PROGRESS.md → NEXT
```

Never move to the next task with a failing verify command. Never batch five tasks then build once.

### Verify commands

```bash
# Rust
cd src-tauri && cargo fmt --check && cargo clippy --all-targets -- -D warnings && cargo test

# Frontend
npm run typecheck && npm run lint && npm run test

# Full app
npm run tauri dev      # must launch and render
npm run tauri build    # Phase 6 only
```

### Commit convention

`feat(P2-T4): memory pressure classifier with hysteresis`

One commit per task. Never one giant commit per phase.

### Hard stops

Stop and ask the human before merging changes to:

- `src-tauri/src/optimize/safety.rs`
- `src-tauri/src/intelligence/risk.rs`
- The protected-process list
- Any new Windows API call that modifies process state
- Elevation behavior

Everything else: proceed without asking.

### Forbidden throughout

- `.unwrap()` / `.expect()` anywhere in `src-tauri/src/platform/**` — enforced by `#![deny(clippy::unwrap_used, clippy::expect_used)]` at module root
- `NtQuerySystemInformation` or any undocumented NT API
- Standby list purging
- Process termination — SefiRAM has no kill feature in v1
- Fabricated metric values — unavailable means `None`, rendered `—`
- Frontend `setInterval` calling Tauri commands

---

## 1. TARGET FILE TREE

Build toward this. Do not invent a different layout.

```
sefiram/
├── SEFIRAM-SPEC-v2.md
├── SEFIRAM-IMPLEMENTATION-PLAN.md
├── PROGRESS.md
├── package.json
├── tsconfig.json
├── tailwind.config.ts
├── vite.config.ts
├── .github/workflows/build.yml
│
├── src-tauri/
│   ├── Cargo.toml
│   ├── build.rs
│   ├── tauri.conf.json
│   ├── icons/
│   └── src/
│       ├── main.rs
│       ├── lib.rs
│       ├── commands.rs
│       ├── state.rs
│       │
│       ├── platform/
│       │   ├── mod.rs          # SystemProvider trait
│       │   ├── types.rs        # MemorySnapshot, ProcessSnapshot, ProcessDetail, TrimOutcome
│       │   ├── error.rs        # ProviderError
│       │   ├── handle.rs       # RAII SafeHandle
│       │   ├── windows/
│       │   │   ├── mod.rs      # WindowsProvider
│       │   │   ├── memory.rs
│       │   │   ├── process.rs
│       │   │   ├── pdh.rs
│       │   │   ├── signature.rs
│       │   │   ├── input.rs
│       │   │   └── sysinfo.rs
│       │   └── mock/
│       │       ├── mod.rs      # MockProvider
│       │       ├── scenario.rs
│       │       └── fixtures/   # *.json scenarios
│       │
│       ├── monitor/
│       │   ├── mod.rs
│       │   ├── sampler.rs      # tiered loop, event emission
│       │   ├── cpu.rs          # delta calc, PID reuse guard
│       │   └── history.rs      # ring buffers + downsampling
│       │
│       ├── intelligence/
│       │   ├── mod.rs
│       │   ├── thresholds.rs   # EVERY constant lives here
│       │   ├── pressure.rs
│       │   ├── health.rs
│       │   ├── risk.rs
│       │   ├── growth.rs
│       │   └── candidates.rs
│       │
│       ├── optimize/
│       │   ├── mod.rs
│       │   ├── safety.rs       # SafetyManager
│       │   ├── engine.rs
│       │   ├── analyzer.rs     # T+0 / T+10s / T+30s
│       │   └── cooldown.rs
│       │
│       ├── persistence/
│       │   ├── mod.rs
│       │   ├── settings.rs
│       │   ├── exclusions.rs
│       │   └── db.rs
│       │
│       ├── cli/
│       │   ├── mod.rs
│       │   ├── args.rs
│       │   └── output.rs
│       │
│       ├── tray.rs
│       └── notify.rs
│
├── src/
│   ├── main.tsx
│   ├── App.tsx
│   ├── lib/
│   │   ├── types.ts            # mirrors platform/types.rs
│   │   ├── events.ts
│   │   ├── ipc.ts
│   │   └── format.ts
│   ├── hooks/
│   │   ├── useMemoryStream.ts
│   │   ├── useProcessStream.ts
│   │   └── useSettings.ts
│   ├── components/
│   │   ├── charts/UPlotChart.tsx
│   │   ├── dashboard/
│   │   ├── process/
│   │   ├── optimize/
│   │   ├── diagnostics/
│   │   ├── settings/
│   │   └── ui/
│   └── styles/index.css
│
└── docs/
    ├── ARCHITECTURE.md
    ├── WINDOWS-MEMORY.md
    ├── SECURITY.md
    ├── DEVELOPMENT.md
    └── TESTING.md
```

---

## PHASE 0 — ENVIRONMENT

### P0-T1 — Verify build host

Detect OS and architecture.

If **not** Windows x86-64: print a clear warning, set `SEFIRAM_HOST_NOT_WINDOWS=1` in `PROGRESS.md`, and plan to develop against `MockProvider` with real builds delegated to CI (P0-T4). Do not fake a Windows build. Do not claim Definition of Done.

Also verify: Rust stable toolchain, Node 20+, `cargo-tauri` v2 CLI, and on Windows the MSVC build tools + WebView2 runtime.

**Done when:** environment report printed and recorded in `PROGRESS.md`.

### P0-T2 — Scaffold

```bash
npm create tauri-app@latest sefiram -- --template react-ts --manager npm
```

Confirm Tauri **2.x** in `src-tauri/Cargo.toml`. If the template pulled v1, stop and correct it.

Add Tailwind, uPlot, Vitest, ESLint. TypeScript `strict: true`, `noUncheckedIndexedAccess: true`.

Rust deps: `windows` (features per module), `serde`, `serde_json`, `thiserror`, `parking_lot`, `tracing`, `tracing-subscriber`, `rusqlite` (bundled), `clap`, plus `tauri-plugin-store`, `-autostart`, `-notification`, `-single-instance`.

**Verify:** `npm run tauri dev` opens a window.

### P0-T3 — Lint gates

Add clippy denies, `cargo fmt`, ESLint, `typecheck` script. Add `#![deny(clippy::unwrap_used, clippy::expect_used)]` to `platform/mod.rs`.

**Verify:** all verify commands green on empty project.

### P0-T4 — CI

`.github/workflows/build.yml` on `windows-latest`: fmt, clippy, cargo test, typecheck, vitest, `tauri build`. Accept optional signing cert from secrets; skip signing when absent.

**Verify:** workflow file valid; passes on push.

**→ STOP. Report Phase 0 complete.**

---

## PHASE 1 — FOUNDATION

### P1-T1 — Platform types and error

`platform/types.rs`, `platform/error.rs`.

Every optional metric is `Option<T>`. `ProviderError` variants: `AccessDenied`, `ProcessGone`, `InvalidHandle`, `Unsupported`, `CounterUnavailable`, `Os(u32)`.

Derive `serde::Serialize` on all snapshot types.

**Done when:** types compile, mirrored in `src/lib/types.ts`.

### P1-T2 — SystemProvider trait

`platform/mod.rs`. Exact signature from spec Section 4. Nothing outside `platform/` may import `windows::` types.

**Done when:** trait compiles; add a doc comment stating the no-leak rule.

### P1-T3 — SafeHandle

`platform/handle.rs`. RAII wrapper, `Drop` closes, no `CloseHandle` anywhere else in the codebase.

**Test:** double-drop safety, invalid handle handling.

### P1-T4 — WindowsProvider: system info

`GetVersionEx`/registry build, `GetNativeSystemInfo`, `GlobalMemoryStatusEx` total, logical core count, pagefile config, elevation check via `GetTokenInformation(TokenElevation)`.

Manifest is `asInvoker`. Never `requireAdministrator`.

**Verify:** values match Task Manager.

### P1-T5 — WindowsProvider: memory snapshot

`GlobalMemoryStatusEx` + `GetPerformanceInfo`. Populate what's documented. Standby/Modified/Zeroed → `None` for now.

**Verify:** commit and pool figures match Task Manager → Performance → Memory.

### P1-T6 — WindowsProvider: process enumeration

`CreateToolhelp32Snapshot` or `EnumProcesses`, then per PID:

1. Open with `PROCESS_QUERY_LIMITED_INFORMATION`
2. Fall back to `PROCESS_QUERY_INFORMATION`
3. On failure record the process with name+PID only and `access_denied: true`

Collect via `GetProcessMemoryInfo` (PROCESS_MEMORY_COUNTERS_EX for private bytes), `GetProcessTimes`, `QueryFullProcessImageNameW`, handle/thread counts.

A process vanishing mid-loop is a skipped row, never an error return.

**Test (mock):** process disappears between enumerate and detail → no panic.

### P1-T7 — MockProvider skeleton

JSON fixture loading. Scenarios: `normal_16gb`, `pressure_high_16gb`, `critical_8gb`.

**Test:** provider trait satisfied by both impls; a generic test runs against either.

### P1-T8 — Sampler loop

`monitor/sampler.rs`. Background thread. Memory tier 1s, process tier 3s. Emits `memory://snapshot` and `process://snapshot`. Drops to slowest tier when window hidden.

No frontend polling. Frontend subscribes via `listen()`.

**Verify:** events arrive in devtools console at the right cadence.

### P1-T9 — CPU delta

`monitor/cpu.rs`. Formula from spec Section 7. Per-PID previous sample keyed by `(pid, start_time)` to defeat PID reuse. First sample for a new PID yields `None`.

**Test:** synthetic deltas produce known percentages; PID reuse does not produce a bogus spike.

### P1-T10 — Basic dashboard

React: total/used/available/commit tiles, top-10 process table sorted by working set. Live via event stream. Tailwind, dark, Fluent-leaning.

**Verify:** `npm run tauri dev` shows live-updating real numbers.

**→ STOP. Screenshot the running app. Report Phase 1 complete.**

---

## PHASE 2 — INTELLIGENCE

### P2-T1 — thresholds.rs

Every constant, named, documented with rationale. Pressure bands, hysteresis windows, health weights, growth minimums, cooldowns.

No magic numbers anywhere else in `intelligence/` or `optimize/`.

### P2-T2 — PDH counters

`platform/windows/pdh.rs`. Open a query, add counters: `Memory\Pages Input/sec`, `Memory\Page Faults/sec`, `Memory\Standby Cache * Bytes`, `Paging File\% Usage`.

Counter unavailable → `CounterUnavailable` → `None` → UI shows `—`.

**Test:** missing counter path degrades cleanly.

### P2-T3 — Pressure engine

`intelligence/pressure.rs`. Pure function over `PressureInputs`. Inputs: available MB, commit ratio, sustained pages-in, hard fault rate, working-set pressure.

Hysteresis: 15s sustained to escalate, 30s to de-escalate.

**Test:** 90% RAM + no paging → `NORMAL`. 70% RAM + sustained paging → `HIGH`. Oscillating input does not flap.

### P2-T4 — Health score

`intelligence/health.rs`. `fn health_score(&HealthInputs) -> ScoreResult`. `ScoreResult` carries score + ordered contributing factors as structured data.

UI explanation strings are generated from factors. No hardcoded sentences.

**Test:** table-driven, at least 12 cases including both spec examples.

### P2-T5 — Risk classification

`intelligence/risk.rs`. Multi-signal per spec Section 10: path under `%SystemRoot%`, SYSTEM/service account, `IsProcessCritical`, PPL detection, session 0.

`UNKNOWN` → treated as `HIGH_RISK`.

**Test:** `svchost.exe` in `C:\Users\x\Downloads\` is **not** protected but **is** high risk. Real `System32\svchost.exe` is `PROTECTED`.

**→ HARD STOP. Human review before merge.**

### P2-T6 — History

`monitor/history.rs`. Three tiers per spec Section 14. Aggregates store min/max/mean. SQLite tier 3, 20 MB cap, prune on write.

**Test:** 24h of synthetic samples stays under cap; spikes survive downsampling.

### P2-T7 — Charts

`UPlotChart.tsx` wrapper. Imperative update via `setData` — never re-mount on each sample. Range selector 5m/30m/1h/6h/24h.

**Verify:** 1s updates for 5 minutes with no visible CPU climb.

### P2-T8 — Growth detection

`intelligence/growth.rs`. Linear regression over private-bytes series. Require minimum slope AND minimum R². Minimum 20-minute window.

**Test:** sawtooth fixture does **not** flag. Monotonic ramp does.

**→ STOP. Report Phase 2 complete.**

---

## PHASE 3 — OPTIMIZATION

### P3-T1 — SafetyManager

`optimize/safety.rs`. Single gate. Signature:

```rust
pub fn evaluate(&self, p: &ProcessSnapshot, ctx: &OptimizeContext) -> Verdict
```

`Verdict` is `Allow` or `Deny(DenyReason)`. Reasons: `Protected`, `HighRisk`, `Unknown`, `Foreground`, `UserActive`, `Excluded`, `Cooldown`, `RecentlyReverted`, `BelowThreshold`.

No `force` parameter. No bypass. Exclusions are enforced *inside* this function, not at call sites.

**Test:** every deny reason has a case. Fuzz with random snapshots — protected processes never return `Allow`.

**→ HARD STOP. Human review before merge.**

### P3-T2 — trim_working_set

`platform/windows/process.rs`. Open with `PROCESS_QUERY_INFORMATION | PROCESS_SET_QUOTA` at the moment of call, `EmptyWorkingSet`, close immediately.

Returns `TrimOutcome { pre_ws, post_ws, error }`.

Access denied and process-gone are normal outcomes, not failures.

### P3-T3 — Before/after analyzer

`optimize/analyzer.rs`. Samples at T+0, T+10s, T+30s.

If T+30s working set ≥ 80% of pre-trim baseline → `TrimResult::Reverted`.

Persist revert history per executable path.

**Test:** mock scenario `trim_reverts` produces `Reverted`; `trim_sustains` produces `Sustained` with correct delta.

### P3-T4 — Cooldown

`optimize/cooldown.rs`. Per-process 5 min, global 10 min, post-run freeze 60s. Persisted across restart.

**Test:** cooldown blocks a second run; expiry permits it.

### P3-T5 — Exclusions

`persistence/exclusions.rs`. Match on executable path, not name. Modes: `NeverOptimize`, `AlwaysWhenIdle`, `Ignore`.

**Test:** exclusion honored through manual, smart, auto, and CLI entry points — four separate tests.

### P3-T6 — Manual optimize + result screen

Tauri command `optimize_manual`. Result screen per spec Section 17 with expandable skip reasons.

Minimal-improvement outcome renders as success, not failure. No retry prompt.

**Verify:** run on a real machine, confirm reported numbers match Task Manager deltas.

**→ STOP. Report Phase 3 complete.**

---

## PHASE 4 — SMART OPTIMIZE

### P4-T1 — Foreground and idle

`platform/windows/input.rs`. `GetForegroundWindow` + `GetWindowThreadProcessId`, `GetLastInputInfo`.

Per-process idle tracked from CPU history.

### P4-T2 — Candidate ranking

`intelligence/candidates.rs`. Weighted score per spec Section 12. Revert history demotes heavily.

**Test:** large idle background app outranks smaller active app. Twice-reverted process sinks below an equivalent clean one.

### P4-T3 — Smart Optimize engine

`optimize/engine.rs`. Full workflow: sustained-pressure trigger (≥30s HIGH+), gate every candidate through `SafetyManager`, trim one at a time, measure, stop as soon as pressure improves one level.

**Test:** full workflow against mock `pressure_high_16gb`; asserts it stops early on improvement.

### P4-T4 — Recommendations

Non-blocking dashboard suggestions derived from health factors and growth detection. Never a modal. Never urgent styling when health is good.

**→ STOP. Report Phase 4 complete.**

---

## PHASE 5 — SYSTEM INTEGRATION

### P5-T1 — Tray

`tray.rs`, Tauri v2 `TrayIconBuilder`. Menu per spec Section 20. Tooltip updates throttled to 5s minimum.

### P5-T2 — Notifications

`notify.rs`, `tauri-plugin-notification`. Cooldowns per spec Section 22. "Ignore" suppresses type for 1 hour. Per-type "don't show again".

**Test:** cooldown suppression logic unit-tested.

### P5-T3 — Settings

`tauri-plugin-store`. All settings from spec Section 23. Schema version field + migration path.

**Test:** persist, restart, reload; unknown-version file falls back to defaults without crashing.

### P5-T4 — Autostart

`tauri-plugin-autostart`, HKCU only, opt-in only, toggle-off fully removes key.

Document the exception in `docs/SECURITY.md`.

**→ HARD STOP. Human review — this touches registry.**

### P5-T5 — Elevation flow

`ShellExecuteEx` + `runas`, user-initiated only, dialog explains what elevation enables. Per-row "Requires elevation" affordance in process table.

No helper service. No driver. No scheduled task.

**→ HARD STOP. Human review.**

### P5-T6 — CLI + single instance

`cli/`, `clap`, `tauri-plugin-single-instance`.

Running instance present → forward over IPC, print response, exit. No instance → run headless, no window.

Exit codes: 0 / 1 / 2 / 3 per spec Section 27.

`--json` on every subcommand.

**Test:** exit codes; exclusion honored via CLI path.

**→ STOP. Report Phase 5 complete.**

---

## PHASE 6 — DIAGNOSTICS & POLISH

### P6-T1 — Diagnostics page

All sections from spec Section 24. Unavailable metrics render `—` with tooltip explaining the documented-API limitation.

### P6-T2 — Self-monitoring panel

SefiRAM's own working set and CPU, live, in Diagnostics.

### P6-T3 — Leak test

Integration test: 10 minutes under MockProvider, assert RSS growth < 10 MB.

**This is a gate. Do not proceed if it fails.**

### P6-T4 — Performance pass

Measure idle RSS and average CPU. Targets: < 100 MB, < 1%.

If over: reduce process-tier frequency, trim history buffers, check for uPlot re-mounts, profile with `cargo flamegraph`.

### P6-T5 — Accessibility

WCAG 2.1 AA per spec Section 28. Contrast audit, keyboard nav, focus rings, `role="grid"` with sort announcements, `aria-live="polite"` on pressure changes, `prefers-reduced-motion`, chart text summaries.

**Verify:** axe-core clean, full keyboard traversal with no trap.

### P6-T6 — Simulation mode

All scenarios from spec Section 26 as JSON fixtures. Persistent `SIMULATION MODE — data is synthetic` banner. Compiled out of release builds via feature flag.

### P6-T7 — Docs

All six files. `WINDOWS-MEMORY.md` must explain soft vs hard faults and why trimming often produces no lasting benefit. `SECURITY.md` must cover elevation model, HKCU exception, signing status, EDR false-positive risk, forbidden operations list.

### P6-T8 — Installer

NSIS via `tauri build`. Signing cert from env when present; unsigned otherwise with a clear README note about SmartScreen.

### P6-T9 — Definition of Done audit

Walk spec Section 33 line by line. Produce `PROGRESS.md` final section marking each item pass/fail with evidence. Do not mark complete on items that were not actually verified on Windows.

**→ FINAL STOP. Full report.**

---

## 2. RISK NOTES

- **Trim reverts are the norm, not the exception.** If most results come back `Reverted`, that is correct behavior and honest reporting — not a bug to engineer around.
- **PDH counter names vary by locale** on some systems. Prefer counter indexes via `PdhLookupPerfNameByIndex` if name lookup fails.
- **`GetPerformanceInfo` returns pages, not bytes.** Multiply by `PageSize` from the same struct.
- **Private bytes requires `PROCESS_MEMORY_COUNTERS_EX`**, not the base struct. Set `cb` correctly or the call fails silently.
- **PPL processes** fail handle open even elevated. That is expected — classify as `PROTECTED`, do not retry.
