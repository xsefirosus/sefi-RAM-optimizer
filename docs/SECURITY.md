# SefiRAM -- Security Notes

**Audience:** reviewers and security scanners who need to verify how SefiRAM handles privilege, persistence, signing, and what it will never do.

This document covers the five topics required by spec Section 32 and spec Section 25: the elevation model, the HKCU autostart exception, the code-signing status, the EDR false-positive risk, and the exhaustive forbidden-operations list.
Every claim cites code in this repository or a named Microsoft documentation page.

## 1. Elevation model

**Always launch unelevated.**
The Windows manifest uses `asInvoker`.
`requireAdministrator` is deliberately absent.
Verification was performed at four points in Phase 1 by inspecting `src-tauri/tauri.conf.json` (no override), `src-tauri/build.rs` (plain `tauri_build::build()`), the `tauri-build` template manifest, and the compiled `resource.rc` in `target/debug/build/sefiram-*/out/` (`src-tauri/src/platform/windows/mod.rs` header documents the check).
There is no blanket admin request at launch, ever.

**Collect unelevated where possible.**
Most metrics for user-owned processes are obtainable without elevation.
Examples are memory snapshot via `GlobalMemoryStatusEx` and `GetPerformanceInfo`, process enumeration via `CreateToolhelp32Snapshot`, and per-process detail via `OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION)` (`src-tauri/src/platform/windows/mod.rs` `try_open_process` and `collect_process_snapshot`).

**Honest absence on denial.**
Where a metric is inaccessible because of permissions, the UI shows `-`, never zero.
The value is stored as `None` in `src-tauri/src/platform/types.rs` and rendered as `-` in `src/lib/format.ts` and `src/components/diagnostics/DiagnosticsPage.tsx`.

**Per-row Requires elevation affordance.**
Process-table rows whose metrics were denied render an inline `Requires elevation` chip with a tooltip that explains why the row is sparse and where the elevated-restart control lives.
The control is the `ElevationSection` component (`src/components/diagnostics/ElevationSection.tsx`) wired to the `request_elevation` Tauri command.

**Elevated relaunch is user-initiated only.**
It uses `ShellExecuteExW` with the `runas` verb on SefiRAM's own executable.
Code is in `src-tauri/src/platform/windows/elevation.rs` `relaunch_current_exe_elevated`.
It is reachable only through the `request_elevation` command behind the `Restart elevated` button.
Nothing in startup, sampling, optimization, or the tray can call it.
There is no timer and no auto-trigger path.
Before the call, a confirm dialog states exactly what elevation enables (full metrics for processes owned by other users, including SYSTEM services) and what does not change (SefiRAM still never kills processes, never purges the standby list, every optimization still passes `SafetyManager`).

**Secure-desktop UX.**
Declining the Windows UAC prompt on the secure desktop is a structured outcome `DeclinedByUser`, never an error state (`src-tauri/src/platform/mod.rs` `ElevationLaunchOutcome` and `src-tauri/src/commands.rs` `ElevationResultWire`).
On approved relaunch, the new instance starts with the `--elevated-relaunch` marker argument (`src-tauri/src/platform/mod.rs` `RELAUNCH_ARG`), shows one plain `[Elevated]` title suffix (`src-tauri/src/lib.rs` setup), and the unelevated instance exits so exactly one instance remains.

**No persistent privilege.**
No helper service is installed.
No driver is installed.
No scheduled task is created to obtain persistent privilege.
The elevated session is the same binary with the same gates.
Elevation widens metric access, never behavior.
See the forbidden list below for the explicit ban.

References for this section:

- EmptyWorkingSet (trim primitive, also used to explain why elevation matters for handle access): https://learn.microsoft.com/en-us/windows/win32/api/psapi/nf-psapi-emptyworkingset
- Process Security and Access Rights: https://learn.microsoft.com/en-us/windows/win32/procthread/process-security-and-access-rights
- GetPerformanceInfo: https://learn.microsoft.com/en-us/windows/win32/api/psapi/nf-psapi-getperformanceinfo

## 2. Autostart exception (single permitted registry write)

Spec Section 11 forbids registry modification for optimization purposes.
Spec Section 21 carves out exactly one exception: opt-in autostart.
SefiRAM implements that exception exactly as follows.

**Exact location.**
One value under `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`.
Value name is `sefiram` (the Tauri package name from `src-tauri/tauri.conf.json` `productName` and `identifier`).
Value data is the full path of the current SefiRAM executable.

**Writer.**
Exclusively `tauri-plugin-autostart` 2.5.1 wrapping `auto-launch` 0.5.0 (`src-tauri/Cargo.toml` dependencies).
Both were source-audited for this task.
Every registry access in the autostart path goes through `RegKey::predef(HKEY_CURRENT_USER)`.
Nothing in the autostart path touches HKLM, scheduled tasks, services, or any other persistence mechanism.
Code that applies the desired state is `src-tauri/src/autostart.rs` `apply_desired`, called at startup in `src-tauri/src/lib.rs` setup and on settings change in `src-tauri/src/commands.rs` `set_settings`.

**Opt-in only.**
The entry is created only by explicit user action.
The actions are the `Start with Windows` toggle in Settings (`set_settings` command) or the `Start with Windows` check item in the tray menu (`src-tauri/src/tray.rs`).
Default is off.
Nothing is written at install time or first run.
Default is defined in `src-tauri/src/persistence/settings.rs` `Settings::default()` as `start_with_windows: false`.

**Toggle-off fully removes the entry.**
Disable deletes the Run value.
The delete is guarded by a presence probe in `src-tauri/src/autostart.rs`, so toggling off twice is safe.
With no Run value there is no launch mechanism, and the application does not start with Windows.
Integration test `src-tauri/tests/windows_autostart_registry.rs` proves the roundtrip on a real host: enable, entry exists, re-enable, identical content, disable, entry absent.

**Startup re-application is idempotent.**
At every app start the persisted preference is re-asserted against the registry (overwrite on enable, probe-guarded delete on disable).
A stale entry, a hand-deleted key, or an interrupted toggle reconverges to the durable setting at the next boot (`src-tauri/src/lib.rs` startup block before tray construction).

**Known nuance.**
When enabling, the plugin also writes a 12-byte `REG_BINARY` enabled marker under `HKCU\Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run` if that subkey already exists.
This is the standard Windows mechanism that makes Task Manager show the entry as enabled.
Disabling removes the Run value (the actual launch mechanism) but not necessarily that optional marker.
An orphaned marker without a Run entry has no launch effect and appears nowhere in Task Manager.
This is documented here and not hidden.
The ceiling is to keep the plugin as the single registry writer instead of adding a custom sweep of `StartupApproved`.
The upgrade path would be a best-effort marker sweep inside `autostart::apply_desired` delete arm.

**All other registry access is read-only.**
Other reads are OS version and CPU model from `HKLM\SOFTWARE\Microsoft\Windows NT\CurrentVersion` and `HKLM\HARDWARE\DESCRIPTION\System\CentralProcessor\0` for the system-info page (`src-tauri/src/platform/windows/mod.rs` `system_info` via `reg_string_opt` and `reg_dword_opt`).

## 3. Code-signing status

**Current builds are unsigned development builds.**
They trigger a Microsoft SmartScreen warning (`Windows protected your PC`) on first run and may be flagged by EDR products.
This is expected for an unsigned installer per spec Section 25.
Until a certificate exists, the SmartScreen prompt is the documented consequence of shipping unsigned, not a defect to work around.

**Build pipeline accepts a certificate without code changes.**
The GitHub Actions workflow at `.github/workflows/build.yml` consumes two secrets through environment mappings:

- `WINDOWS_CERTIFICATE` (base64 PFX)
- `WINDOWS_CERTIFICATE_PASSWORD`

When both are present, the step `Import signing certificate and export thumbprint` decodes the PFX to `RUNNER_TEMP/sefiram-signing.pfx`, imports it to `Cert:\CurrentUser\My` via `Import-PfxCertificate`, and exports `TAURI_CERTIFICATE_THUMBPRINT` for the bundler.
When `WINDOWS_CERTIFICATE` is absent, signing is skipped and the bundle is produced unsigned.
Artifacts are named with an explicit suffix: `sefiram-windows-bundle-unsigned` versus `sefiram-windows-bundle-signed` (`Compute bundle artifact name` step).
Secrets are never interpolated into run scripts and never echoed.

**README note.**
`README.md` states clearly that current builds are unsigned development builds that will show a SmartScreen warning, per the spec Section 25 requirement.

## 4. EDR and antivirus false-positive risk

An unsigned application that opens handles to many processes and calls `EmptyWorkingSet` matches heuristic malware behavior.
SefiRAM's legitimate behavior overlaps with several shapes that EDR products score:

- It opens handles to many processes (`PROCESS_QUERY_LIMITED_INFORMATION` for enumeration, and `PROCESS_QUERY_INFORMATION | PROCESS_SET_QUOTA` for the single documented trim primitive) and enumerates all processes via Toolhelp snapshots (`src-tauri/src/platform/windows/mod.rs` and `src-tauri/src/platform/windows/process.rs`).
- It calls `EmptyWorkingSet` (https://learn.microsoft.com/en-us/windows/win32/api/psapi/nf-psapi-emptyworkingset), the same API abused by fake RAM cleaner malware. Usage is strictly gated: one call per user-initiated or sustained-pressure-driven candidate, behind a fail-closed `SafetyManager` (`src-tauri/src/optimize/safety.rs`), with before/after measurement and revert detection (`src-tauri/src/optimize/analyzer.rs`).
- It polls performance counters (PDH) and process memory counters at fixed intervals (`src-tauri/src/platform/windows/pdh.rs` and `src-tauri/src/platform/windows/mod.rs`), another pattern that heuristic engines associate with infostealers.

Mitigating design facts to quote in a triage report:

- No code injection, no remote thread creation, no DLL sideloading tricks, no driver or service, no scheduled task.
- No network egress of collected data.
  The app is local-first, telemetry is absent entirely (`src-tauri/src/commands.rs` and `src-tauri/src/monitor/sampler.rs` have no network paths; spec Section 25 lists `No telemetry, ever`).
- All Win32 usage is restricted to documented APIs.
  Spec Section 6 bans undocumented NT APIs such as `NtQuerySystemInformation(SystemMemoryListInformation)`.
  No such call exists in the tree (enforced by review and by the design note in `src-tauri/src/platform/windows/mod.rs`).
- The manifest requests `asInvoker`, not `requireAdministrator`.
- Signing is the primary remediation.
  Unsigned builds raise the base suspicion level.
  Configuring `WINDOWS_CERTIFICATE` and `WINDOWS_CERTIFICATE_PASSWORD` in the build pipeline produces a signed installer that SmartScreen and EDR products trust more.

If a product flags the unsigned dev build, the remediation is to run a signed release build from the `windows-latest` runner, not to add an allowlist exception for the dev binary without review.

## 5. Forbidden operations (spec Section 11 -- enforced, not aspirational)

SefiRAM does NOT, and must never, perform any of the following.
Enforcement is structural where possible (no code path exists), and review gates block additions that touch `SafetyManager`, the protected-process list, or any new Windows API that modifies process state.

1. Kill any process.
   There is no kill feature in v1.
   No code in the tree terminates a process (`src-tauri/src/optimize/safety.rs` documents `No kill` and tests pin the protected list).
2. Continuously trim working sets.
   Trimming is one-at-a-time per candidate with measurement at T+0, T+10, T+30 (`src-tauri/src/optimize/analyzer.rs`).
   Cooldowns enforce per-process 5 minutes, global 10 minutes, and a 60-second post-run freeze (`src-tauri/src/optimize/cooldown.rs` and `src-tauri/src/intelligence/thresholds.rs` `COOLDOWN_*`).
3. Empty RAM on a timer.
   There is no timer that empties RAM.
   Smart Optimize triggers only after at least 30 seconds of sustained HIGH+ pressure (`SMART_OPTIMIZE_SUSTAINED_PRESSURE_SECS` and `src-tauri/src/optimize/engine.rs`).
4. Purge the standby list.
   This destroys the file cache and causes disk thrash.
   It is the defining gimmick-cleaner behavior and is explicitly banned.
   No code purges the standby list, and no call to `NtQuerySystemInformation` or any undocumented list API exists.
5. Call `SetSystemFileCacheSize` to flush the file cache.
   No such call exists in the tree.
   Grep for `SetSystemFileCacheSize` returns no hits.
6. Disable Windows services.
   No code disables services.
7. Modify the registry for optimization purposes.
   The HKCU Run entry for autostart is the sole, opt-in exception under HKCU, documented in Section 2.
   No other write path exists; other registry access is read-only.
8. Manipulate the pagefile.
   No code changes pagefile size or location.
   Pagefile config is read-only via the `PagingFiles` registry value.
9. Claim performance improvements not present in measured data.
   Every optimization reports sustained recovery only from the T+30 measurement (`src-tauri/src/optimize/manual.rs` and `src-tauri/src/optimize/analyzer.rs` `TrimResult::Sustained { recovered_bytes }`).
   If `recovered_bytes` is below `ANALYZER_MIN_SUSTAINED_RECOVERY_BYTES` (20 MB), the report renders the honest outcome `Windows is already managing memory efficiently. Optimization produced minimal improvement.` (`src/components/optimize/OptimizeResult.tsx`).
10. Perform RAM boosts.
    No boost feature exists.
11. Optimize simply because RAM exceeds a percentage threshold.
    The pressure engine never decides on RAM percent alone (`src-tauri/src/intelligence/pressure.rs` `classify` bands available MB, commit ratio, paging, hard faults, and working-set pressure).

Working-set trimming via `EmptyWorkingSet` (https://learn.microsoft.com/en-us/windows/win32/api/psapi/nf-psapi-emptyworkingset) is used only when there is a measurable reason and a measurable result.
Reporting `Windows is already handling this well` is an acceptable and preferred answer (`docs/WINDOWS-MEMORY.md` explains the soft-fault revert mechanism that makes cosmetic trimming pointless).

## References for reviewers

- Working Set: https://learn.microsoft.com/en-us/windows/win32/memory/working-set
- Memory Performance Information: https://learn.microsoft.com/en-us/windows/win32/api/psapi/nf-psapi-getperformanceinfo
- EmptyWorkingSet: https://learn.microsoft.com/en-us/windows/win32/api/psapi/nf-psapi-emptyworkingset
- Process Security and Access Rights: https://learn.microsoft.com/en-us/windows/win32/procthread/process-security-and-access-rights
- windows-rs: https://github.com/microsoft/windows-rs
- Tauri v2: https://v2.tauri.app
- RAMMap (conceptual only): https://learn.microsoft.com/en-us/sysinternals/downloads/rammap
