# SefiRAM -- Development Guide

**Audience:** contributors who will build, change, and verify SefiRAM on Windows.
You will set up the environment, run the app, and keep every gate green before committing.

**Scope:** this guide documents the tree as it is.
It cites files you can open.
No step is guessed.

## Quickstart

```bash
# 1. Clone
git clone https://github.com/your-org/sefiram.git
cd Sefi-RAM-Optimizer

# 2. Install frontend deps
npm ci

# 3. Run the app (live memory and process streams)
npm run tauri dev

# 4. Run every gate locally (must be green before commit)
cd src-tauri && cargo fmt --check && cargo clippy --all-targets -- -D warnings && cargo test
cd .. && npm run typecheck && npm run lint && npm run test
```

Expected: the app opens.
The dashboard shows four tiles and a top-process table.
If a metric is unavailable, you see `-`, never a fake number.

## Requirements

| Tool | Minimum | Where pinned | Observed on the reference host |
|---|---|---|---|
| OS | Windows 10 1809+ or Windows 11, x64 | `SEFIRAM-SPEC-v2.md` Section 2 | Windows NT 10.0 build 26200 |
| Rust | stable on 2021 edition | `src-tauri/Cargo.toml` `edition = "2021"` | 1.98.0 |
| Node | 20+ | `SEFIRAM-SPEC-v2.md` Section 2 | 24.15.0 in `PROGRESS.md` env report |
| WebView2 | runtime present | Tauri requirement | registry `HKLM\SOFTWARE\WOW6432Node\Microsoft\EdgeUpdate\Clients\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}` |
| MSVC | Build Tools 2022 with `VC.Tools.x86.x64` | `PROGRESS.md` env report | `C:\Program Files (x86)\Microsoft Visual Studio\2022\BuildTools` |

Tauri version is v2.
Check `src-tauri/Cargo.toml` (`tauri = { version = "2" }` and `tauri-plugin-*` at 2.x) and `src-tauri/tauri.conf.json` (`$schema` `tauri.app/config/2`).

## Install steps in order

1. Install Rust via `rustup` on the stable channel.
2. Install Node LTS.
   CI uses `actions/setup-node` with Node 24 (` .github/workflows/build.yml`).
3. Install MSVC Build Tools and WebView2 if not present.
4. Clone the repository and run `npm ci`.

No global `cargo-tauri` binary is required.
`npm create tauri-app@latest` installs `@tauri-apps/cli` as a dev dependency, and `npm run tauri` delegates to it (`package.json` scripts).

No `unwrap` or `expect` is permitted in `src-tauri/src/platform/**`.
The module is annotated `#![deny(clippy::unwrap_used, clippy::expect_used)]` in `src-tauri/src/platform/mod.rs`.

No `NtQuerySystemInformation` or any undocumented NT API is permitted anywhere (`src-tauri/src/platform/windows/mod.rs` header states the ban and the reason).

## Commands you will run

### Frontend

| Command | What it does | Where defined |
|---|---|---|
| `npm run dev` | `vite` dev server | `package.json` `scripts.dev` |
| `npm run build` | `tsc && vite build` | `package.json` `scripts.build` |
| `npm run preview` | `vite preview` | `package.json` `scripts.preview` |
| `npm run tauri dev` | `tauri` dev wrapper that launches the Rust backend and Vite | `package.json` `scripts.tauri` |
| `npm run tauri build` | `tauri build` that produces `src-tauri/target/release/bundle/` | `package.json` `scripts.tauri` |
| `npm run typecheck` | `tsc --noEmit` | `package.json` `scripts.typecheck` |
| `npm run lint` | `eslint .` with `typescript-eslint` plus `eslint-plugin-react-hooks` | `package.json` `scripts.lint`, `eslint.config.js` |
| `npm run test` | `vitest run` with `jsdom` and `pool: forks, singleFork: true` | `package.json` `scripts.test`, `vite.config.ts` `test` block |

### Rust

| Command | What it does | Where defined |
|---|---|---|
| `cargo fmt --check` | format check | `src-tauri` crate; `rustfmt` via `dtolnay/rust-toolchain` in CI |
| `cargo clippy --all-targets -- -D warnings` | lint as error | `src-tauri` crate; denied `unwrap_used` and `expect_used` in platform |
| `cargo test` | unit and integration tests | `src-tauri` crate |

### Combined local gate

```bash
# Rust gates
cd src-tauri
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test

# Frontend gates
cd ..
npm run typecheck
npm run lint
npm run test
```

CI runs the same sequence on `windows-latest` plus `npx tauri build` and artifact upload (` .github/workflows/build.yml`).

## Project structure (target tree)

The tree below is the implementation-plan target.
The repository already matches it:

```text
src-tauri/src/
  lib.rs, commands.rs, state.rs
  platform/mod.rs, types.rs, error.rs, handle.rs
  platform/windows/mod.rs, pdh.rs, process.rs, input.rs, risk.rs, elevation.rs
  platform/mock/mod.rs, scenario.rs, fixtures/*.json
  monitor/sampler.rs, cpu.rs, history.rs, idle.rs, self_monitor.rs
  intelligence/thresholds.rs, pressure.rs, health.rs, risk.rs, growth.rs, candidates.rs
  optimize/safety.rs, engine.rs, analyzer.rs, cooldown.rs, manual.rs
  persistence/settings.rs, exclusions.rs
  cli/args.rs, output.rs, mod.rs
  tray.rs, notify.rs

src/
  main.tsx, App.tsx, App.css
  lib/types.ts, events.ts, ipc.ts, format.ts, diagnostics.ts
  hooks/useMemoryStream.ts, useProcessStream.ts, useSettings.ts, useSelfMetrics.ts, useHistoryRange.ts
  components/charts/UPlotChart.tsx, MemoryHistoryChart.tsx, RangeSelector.tsx
  components/dashboard/MemoryTiles.tsx, ProcessTable.tsx, Dashboard.tsx, Recommendations.tsx
  components/diagnostics/DiagnosticsPage.tsx, MetricCard.tsx, DiagnosticsProcessTable.tsx, SelfMonitorPanel.tsx
  components/settings/SimulationToggle.tsx
```

Check `src-tauri/Cargo.toml` for the dependency set: `windows` 0.62.2 with 12 feature flags, `tauri` 2 with `tray-icon`, four `tauri-plugin-*` crates, `serde`, `rusqlite` bundled, `clap` derive, `parking_lot`, `tracing`.

## Key architectural rules

- One OS seam: `SystemProvider` in `src-tauri/src/platform/mod.rs`.
  Intelligence, optimization, monitoring, and UI depend only on the trait and on plain-data types in `platform/types.rs`.
  Nothing outside `platform/` may reference `windows::` types (guard `tests/no_windows_outside_platform.rs`).
- One polling owner: `src-tauri/src/monitor/sampler.rs` runs one background thread.
  Frontend never uses `setInterval` to invoke Tauri commands.
  Events are `memory://snapshot`, `process://snapshot`, and `self://metrics`.
- Tiered rates: memory tier defaults to 1 second and process tier to 3 seconds (`SamplerConfig::default()`).
  Hidden window drops to 5 seconds and 10 seconds (`SamplerConfig::effective(true)`).
  Throttled tray tooltip to at most once per 5 seconds (`TRAY_TOOLTIP_THROTTLE_SECS`).
- All tunable constants live in `src-tauri/src/intelligence/thresholds.rs` with rationale on every `pub const`.
  Tests assert ordering and ranges there.

## Configuration files

- `tsconfig.json`: `strict: true` and `noUncheckedIndexedAccess: true`.
- `eslint.config.js`: `typescript-eslint` recommended plus `react-hooks` flat recommended, ignoring `dist`, `src-tauri`, `node_modules`.
- `vite.config.ts`: plugins `tailwindcss()` and `react()`, dev server on 1420 with `strictPort: true`, test env `jsdom` with `globals: true`.
- `src-tauri/tauri.conf.json`: `productName` `sefiram`, `identifier` `com.mary-rose.sefiram`, `build.beforeDevCommand` `npm run dev`, `build.frontendDist` `../dist`.

## Coding constraints

- No `unwrap` or `expect` in `src-tauri/src/platform/**`.
- No `NtQuerySystemInformation`.
- No standby-list purging, no `SetSystemFileCacheSize`, no process termination, no `Empty RAM on a timer`.
- No fabricated metric values.
  `Option<T>` fields that are `None` render as `-` via `src/lib/format.ts`.
- No frontend polling loops.
  Hooks subscribe via `listen()` only (`src/hooks/useMemoryStream.ts` and `useProcessStream.ts`).

## Settings and persistence locations

Managed state is created in `src-tauri/src/lib.rs` `setup`:

- `settings.json` for `SettingsStore` and `SharedSettings`
- `exclusions.json` for `ExclusionStore`
- `history.sqlite` for `HistoryStore`
- `revert-history.json` for `JsonFileRevertHistory`
- `cooldowns.json` for `JsonFileCooldownTracker`
- `notifications.json` for `NotificationManager`

All stores are JSON or SQLite under `app_data_dir()` obtained via `app.path().app_data_dir()`.
CLI headless mode mirrors the same directory via `default_data_dir()` in `src-tauri/src/cli/mod.rs` (`%APPDATA%\com.mary-rose.sefiram` on Windows).

## CI and optional signing

Workflow file is ` .github/workflows/build.yml` (`name: build`, `runs-on: windows-latest`, `timeout-minutes: 60`).

- Checkout uses `actions/checkout@11d5960a326750d5838078e36cf38b85af677262` with `persist-credentials: false`.
- Rust uses `dtolnay/rust-toolchain@4360b52568e2003a75bf9bc1d59f33a8e3fc893c` with `rustfmt` and `clippy`.
- Frontend uses `actions/setup-node@499...` with Node 24 and `npm ci`.
- Steps in order: `typecheck`, `lint`, `test` (vitest), `cargo fmt --check`, `cargo clippy -D warnings`, `cargo test`, optional signing import, `npx tauri build`, artifact upload.

Optional signing environment mappings at job level:

```yaml
env:
  WINDOWS_CERTIFICATE: ${{ secrets.WINDOWS_CERTIFICATE || '' }}
  WINDOWS_CERTIFICATE_PASSWORD: ${{ secrets.WINDOWS_CERTIFICATE_PASSWORD || '' }}
```

Signing import decodes the base64 PFX to `RUNNER_TEMP/sefiram-signing.pfx`, imports with `Import-PfxCertificate` to `Cert:\CurrentUser\My`, and exports `TAURI_CERTIFICATE_THUMBPRINT` to `GITHUB_ENV`.
Artifact name carries `-unsigned` when the thumbprint is absent.

## Troubleshooting

- `cargo tauri --version` returns 101 on a fresh host with no global install.
  Use `npm run tauri` instead (the npm-local CLI).
- SmartScreen appears on an unsigned dev build.
  This is expected until `WINDOWS_CERTIFICATE` is configured (`docs/SECURITY.md` Section 3).
- A corrupt settings file does not crash startup.
  It degrades to defaults (`src-tauri/src/persistence/settings.rs` `load`).
  A corrupt exclusion, revert, or cooldown file fails loud and must be repaired or removed (`src-tauri/src/persistence/exclusions.rs`, `src-tauri/src/optimize/analyzer.rs`, `src-tauri/src/optimize/cooldown.rs`).

## References

- Tauri v2: https://v2.tauri.app
- windows-rs: https://github.com/microsoft/windows-rs
- Memory Performance Information: https://learn.microsoft.com/en-us/windows/win32/api/psapi/nf-psapi-getperformanceinfo
- EmptyWorkingSet: https://learn.microsoft.com/en-us/windows/win32/api/psapi/nf-psapi-emptyworkingset
