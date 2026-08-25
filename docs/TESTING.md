# SefiRAM -- Testing Guide

**Audience:** contributors who need to run tests locally and understand what each suite covers before changing thresholds, safety logic, or Windows polling.

**What you will do:** run every suite with the exact commands CI runs, interpret which suite protects which guarantee, and add tests that fit the existing patterns.

## Quickstart

```bash
# Rust unit and integration tests
cd src-tauri
cargo test

# Frontend type, lint, and vitest
cd ..
npm run typecheck
npm run lint
npm run test
```

All three frontend gates and all three Rust gates must be green before commit.
CI runs the same commands on `windows-latest` plus `cargo fmt --check` and `cargo clippy --all-targets -- -D warnings` (` .github/workflows/build.yml`).

To run a single Rust test binary or a single test name:

```bash
cd src-tauri
cargo test --test windows_provider_memory_snapshot
cargo test growth -- --nocapture
```

To run a single vitest file:

```bash
npm run test -- src/lib/format.test.ts
```

## Where tests live

| Area | Framework | Entry |
|---|---|---|
| Rust unit tests | `cargo test` with `#[cfg(test)]` modules | beside each `src-tauri/src/**/*.rs` file |
| Rust integration tests | `cargo test` `tests/*.rs` | `src-tauri/tests/` |
| Platform no-leak guards | `cargo test` integration tests that scan the source tree | `src-tauri/tests/no_windows_outside_platform.rs`, `no_closehandle_outside_handle.rs`, `no_magic_outside_thresholds.rs` |
| Frontend unit and component tests | `vitest` on `jsdom` | `src/**/*.test.ts` and `src/**/*.test.tsx` |
| Config check | `tsc --noEmit` and `eslint .` | `tsconfig.json`, `eslint.config.js` |

`vite.config.ts` sets `test.environment` to `jsdom`, `globals` to `true`, and `pool` to `forks` with `singleFork: true`.

## Rust test taxonomy

### Platform and polling

- `platform/types.rs` asserts the JSON wire format (camelCase keys, `null` for unavailable metrics, flattened `ProcessDetail`).
- `platform/mod.rs` pins `SystemProvider` object safety and `Send + Sync` shareability.
- `platform/handle.rs` exercises RAII close behavior via `GetHandleInformation` probes on real kernel file handles.
- `monitor/cpu.rs` covers the delta formula `cpu_percent = (kernel_delta + user_delta) / (elapsed * logical_core_count) * 100`, first-sample `None`, PID reuse via distinct `(pid, start_time_ms)` keys, zero-elapsed and zero-cores guards, and `Instant` wall path.
- `monitor/sampler.rs` pins `SamplerConfig` tier validation, `effective(true)` dropping to `SLOWEST_MEMORY_MS` 5000 and `SLOWEST_PROCESS_MS` 10000, `expected_emissions` math, `current_config` overlay from `Settings`, and the pressure-ring push horizon and cap helper.
- `monitor/history.rs` covers downsampling, the five allowed UI ranges (300, 1800, 3600, 21600, 86400), SQLite hard cap at `HISTORY_SQLITE_MAX_BYTES` 20 MB, and pruning with `VACUUM`.
- `monitor/self_monitor.rs` covers own working set and CPU via the same `CpuTracker` formula, uptime from `start_time_ms`, and foreign-PID rejection.

### Intelligence

- `intelligence/thresholds.rs` asserts ordering of every band (available MB, commit ratio, paging bands, working-set ratio, pagefile percent) and that health weights sum to 1.0.
- `intelligence/pressure.rs` proves the two mandated stories: 90 percent RAM with low paging is `NORMAL` (64 GiB host with 6.4 GiB available), 70 percent RAM with sustained paging 600 pages per second is `HIGH`, oscillation between HIGH and NORMAL does not flap, and hysteresis needs exactly 15 seconds to escalate one level and 30 seconds to de-escalate one level.
- `intelligence/health.rs` is fully table-driven (at least 17 cases) including both spec examples: 92 Excellent from 3072 MB available and 0.08 sustained fraction, and 41 Needs Attention from HIGH pressure with 1536 MB available, commit 0.78, paging 84, and pool 0.05.
- `intelligence/risk.rs` proves multi-signal protection: each strong signal alone yields `Protected`, spoof names alone never protect (for example `svchost.exe` under `C:\Users\x\Downloads\` is `HighRisk`, while real `System32\svchost.exe` is `Protected`), and `UNKNOWN` maps to `HIGH_RISK` via `effective_risk`.
- `intelligence/growth.rs` covers the regression seam: sawtooth fixture does not flag, monotonic ramp flags near 29 MB per minute with `PotentialGrowth`, short 9-minute window reports `InsufficientWindow` even at leak-grade slopes, and the creeping-sawtooth passes the slope gate but fails the R2 guard (`PoorLinearFit`).
- `intelligence/candidates.rs` proves large idle background apps outrank small active ones and that twice-reverted processes sink below equivalent clean ones via 0.50 and 0.20 demotion factors.

### Optimization

- `optimize/safety.rs` enforces the single-gate contract.
  Every deny reason has a case, adjacent-pair precedence is pinned, and a seeded xorshift fuzz over 1000 random snapshots proves protected processes never receive `Allow` and that `Allow` requires every stage's condition to be false.
- `optimize/analyzer.rs` proves `REVERTED` at the inclusive 80 percent edge on a 1 GiB baseline (800000000 bytes is `REVERTED`, 799999999 is `SUSTAINED`), that analysis never really sleeps (virtual `ManualClock` and `StepSleeper`), and that missing working sets or refused trims refuse honestly (`Unmeasurable` or `TrimNotApplied`).
  TTL inclusiveness and JSON file roundtrip across reopen are also pinned.
- `optimize/cooldown.rs` pins the half-open window `[start, start+len)` where the exact until-millis is the first permitted instant, the `GlobalCooldown` busy-as-value with later-deadline reporting, and TTL prunes that physically remove expired keys from the file.
- `optimize/manual.rs` and `optimize/engine.rs` are exercised through `src-tauri/src/commands.rs` wire seams that keep busy-as-value and empty-report passthrough without a Tauri runtime.
- `persistence/exclusions.rs` mirrors path-fold `trim() + to_lowercase()` behavior and proves exclusions are honored through manual, smart, auto, and CLI entry points.

### Windows provider (real host)

`src-tauri/tests/windows_provider_*.rs` run only on Windows (`#[cfg(windows)]`):

- `windows_provider_memory_snapshot.rs` checks commit and pool figures and that `free/Active/Modified/Zeroed` remain `None`.
- `windows_provider_processes.rs` checks enumeration count, own-PID detail, bogus PID yielding `ProcessGone`, and the disappearing-process no-panic path.
- `windows_provider_pdh.rs` checks standby bounds, pagefile percent in 0..100, and the first-sample `None` then finite rate pattern.
- `windows_provider_trim.rs` checks own-PID trim with `pre >= post` and that unknown PIDs report process-gone on `Ok` rather than `Err`.
- `windows_autostart_registry.rs` proves enable, re-enable, and disable of the HKCU Run value.

## MockProvider and fixtures

`src-tauri/src/platform/mock/fixtures/*.json` hold declarative scenarios:

- `normal_16gb` (healthy 16 GiB machine)
- `pressure_high_16gb` (high-pressure 16 GiB)
- `critical_8gb` (critical 8 GiB)
- `trim_reverts` and `trim_sustains` (fixed working-set timelines that drive `REVERTED` vs `SUSTAINED`)

`MockProvider::from_scenario` and `from_raw_with_clock` produce deterministic providers that satisfy the trait for generic tests.
`GenericProvider` seam tests prove both `WindowsProvider` and `MockProvider` satisfy the same trait.
`TrimOutcome` on the mock halves working set deterministically and carries `error: AccessDenied` for fixture-denied rows.

## Frontend test taxonomy

- `src/lib/format.test.ts` asserts byte rendering: 2.00 GB at 2 GiB, 512.0 MB at 512 MiB, and `-` for `null`.
- `src/lib/history.test.ts` and `src/hooks/useHistoryRange.test.ts` pin the Rust-to-TS history wire shape and the bounded `appendBounded` tail.
- `src/components/dashboard/MemoryTiles.test.tsx` and `ProcessTable.test.tsx` pin the dashboard rendering, `topTen` sort by working set descending with PID tie-break, and unavailable markers.
- `src/components/charts/UPlotChart.test.tsx` and `RangeSelector.test.tsx` pin the wrapper lifecycle: one `uPlot` instance per mount, `setData` in place without re-mount, `ResizeObserver` `setSize`, and the five-range radiogroup `radiogroup` role.
- `src/components/diagnostics/DiagnosticsPage.test.tsx` pins all four spec Section 24 metric sections, the permanently unavailable list (Active, Modified, Free, Zeroed plus pagefile byte counts), and the centralized `UNAVAILABLE_METRIC_TOOLTIP` string that names `NtQuerySystemInformation`.
- `src/components/diagnostics/SelfMonitorPanel.test.tsx` pins budget badges that use strict `<` against `SELF_RSS_BUDGET_MB` 100 and `SELF_CPU_BUDGET_PERCENT` 1.0.
- `src/a11y.test.tsx` and per-component a11y tests pin `role="grid"` on the process table, sortable header announcements, `aria-live="polite"` on pressure live region, and that `prefers-reduced-motion` is respected (no animation traps).
- `src/lib/diagnostics.ts` helpers `rssBudgetState`, `cpuBudgetState`, `budgetBadgeText`, and `formatUptime` are pure and pinned with boundary cases.

## Leak test gate

Integration test `src-tauri/tests/leak_test.rs` runs for 10 minutes under `MockProvider` and asserts RSS growth is under 10 MB (`LEAK_TEST_MAX_RSS_GROWTH_MB` in `thresholds.rs`).
This gate blocks phase progression if it fails (implementation plan P6-T3).

The helper `history_sample_from_snapshot` and `push_pressure_sample` were extracted into `src-tauri/src/monitor/sampler.rs` so the harness calls the same production mapping the app ships, not a reimplementation.

## Coverage gates and lints

- Rust format: `cargo fmt --check` on `src-tauri`.
- Clippy: `cargo clippy --all-targets -- -D warnings` denies `unwrap_used` and `expect_used` in `platform/`.
- Frontend types: `tsc --noEmit` with `strict: true` and `noUncheckedIndexedAccess: true`.
- Frontend lint: `eslint .` with `typescript-eslint` and `react-hooks` flat configs, ignoring `dist`, `src-tauri`, `node_modules`.
- Vitest is run via `npm run test` (`vitest run`) in `vite.config.ts` single-fork `jsdom` mode.

Auto-merge is blocked at the orchestration level until every gate above is green (the `never-auto-merge` rule referenced by `sefi-orchestration`).
Human checkpoints are required before merging changes to `src-tauri/src/optimize/safety.rs`, `src-tauri/src/intelligence/risk.rs`, the protected-process list, any new Windows API that modifies process state, or elevation behavior.

## How to add tests for a new feature

1. Add a constant to `src-tauri/src/intelligence/thresholds.rs` with a rationale comment if the feature introduces a tunable.
2. Cover the new logic with a `#[cfg(test)]` module beside the implementation when the logic is pure (pressure, health, growth, candidates, safety, analyzer, cooldown).
3. For platform behavior, add a fixture to `src-tauri/src/platform/mock/fixtures/` and a generic seam test that runs against both providers.
4. For UI, add a `*.test.tsx` file that pins roles, labels, and rendered values rather than implementation details.
5. Keep the analyzer and growth detector on virtual time (`ManualClock` and `StepSleeper`) so no test sleeps.

## References

- Memory Performance Information: https://learn.microsoft.com/en-us/windows/win32/api/psapi/nf-psapi-getperformanceinfo
- EmptyWorkingSet: https://learn.microsoft.com/en-us/windows/win32/api/psapi/nf-psapi-emptyworkingset
- Tauri v2: https://v2.tauri.app
