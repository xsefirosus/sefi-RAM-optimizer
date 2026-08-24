# SefiRAM — Security Notes

This document covers the five security topics mandated by spec Section 32
(`SECURITY.md` must cover): the elevation model, the HKCU autostart
exception, the code-signing situation, the EDR false-positive risk, and the
explicit list of forbidden operations. It is written for reviewers and
security scanners; every claim below traces to code in this repository or
to the pinned third-party sources named inline.

## 1. Elevation model

* **SefiRAM always launches unelevated.** The Windows manifest uses
  `asInvoker` (`requireAdministrator` is deliberately absent; verified at
  four compile-output points during Phase 1). There is no blanket admin
  request at launch, ever.
* Everything obtainable unelevated is collected unelevated — which is most
  metrics for user-owned processes (memory snapshot via `GlobalMemoryStatusEx`
  / `GetPerformanceInfo`, process enumeration via Toolhelp, per-process
  detail via `OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION)`).
* Where a metric is inaccessible because of permissions, the UI shows `—`,
  never zero, never a fabricated value.
* **Per-row elevation affordance (delivered in plan P5-T5):** process-table
  rows whose metrics were access-denied render an inline
  **“Requires elevation”** lock chip with a tooltip explaining why the row
  is sparse and where the elevated-restart control lives.
* **Elevated relaunch is user-initiated only** and uses
  `ShellExecuteExW` with the `runas` verb on SefiRAM's *own* executable
  (`src-tauri/src/platform/windows/elevation.rs`), reachable exclusively
  through the `request_elevation` Tauri command behind the “Restart
  elevated” button. Nothing in startup, sampling, optimization, or the tray
  can call it; there is no timer and no auto-trigger path. Before the call,
  a confirm dialog states exactly what elevation enables (full metrics for
  processes owned by other users, including SYSTEM services detail) and
  what does NOT change (SefiRAM still never kills processes, still never
  purges the standby list, and every optimization still passes the same
  fail-closed SafetyManager gate). Cancel is the dialog's default button.
  Declining the Windows UAC prompt on the secure desktop is a structured,
  calm outcome (`declinedByUser`) — never an error state. On an approved
  relaunch the new instance starts with the `--elevated-relaunch` marker
  argument, shows one plain `[Elevated]` title suffix as its indicator, and
  the unelevated instance exits so exactly one instance remains. The UAC
  prompt itself cannot be automated (secure desktop) and is verified
  manually only.
* No helper service, no driver, and no scheduled task exist or will be
  installed to obtain persistent privilege (also see the forbidden-operations
  list below). The elevated session is the same binary with the same safety
  gates — elevation widens metric access, never behavior.

## 2. The autostart exception (single permitted registry write)

Spec Section 11 forbids registry modification *for optimization purposes*.
Spec Section 21 carves out exactly one exception: opt-in autostart. SefiRAM's
implementation of that exception:

* **Exact location:** one value under
  `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`
  * value name: `sefiram` (the Tauri package name),
  * value data: the full path of the current SefiRAM executable.
* **Writer:** exclusively [`tauri-plugin-autostart`](https://v2.tauri.app/plugin/autostart)
  2.5.1 wrapping `auto-launch` 0.5.0. Both were source-audited for this task:
  every registry access goes through `RegKey::predef(HKEY_CURRENT_USER)`.
  Nothing in the autostart path ever touches HKLM, scheduled tasks, services,
  or any other persistence mechanism.
* **Opt-in only.** The entry is created solely by an explicit user action:
  the “Start with Windows” toggle in Settings (`set_settings`) or the
  “Start with Windows” check item in the tray menu. Default is OFF; nothing
  is written at install time or first run.
* **Toggle-off fully removes the entry.** Disable deletes the Run value
  (guarded by a presence probe in `src-tauri/src/autostart.rs`, so toggling
  off twice is safe). With no Run value there is no launch mechanism — the
  application does not start with Windows anymore. Integration test
  `src-tauri/tests/windows_autostart_registry.rs` proves the full roundtrip
  on a real host: enable → entry exists → re-enable → identical content →
  disable → entry absent.
* **Startup re-application is idempotent.** At every app start the persisted
  preference is re-asserted against the registry (overwrite-on-enable,
  probe-guarded delete-on-disable), so a stale entry, a hand-deleted key, or
  an interrupted toggle reconverges to the durable setting at the next boot.
* **Known nuance (documented, not hidden):** when enabling, the plugin also
  writes a 12-byte `REG_BINARY` “enabled” marker under
  `HKCU\Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run`
  *if that subkey already exists* — this is the standard Windows mechanism
  that makes Task Manager show the entry as enabled. Disabling removes the
  Run value (the actual launch mechanism) but not necessarily that optional
  marker; an orphaned marker without a Run entry has no launch effect and
  appears nowhere in Task Manager.
  `sefi:` ceiling — we keep the plugin as the single registry writer instead
  of adding our own cleanup pass over StartupApproved; upgrade path is a
  best-effort marker sweep inside `autostart::apply_desired`'s Delete arm if
  a future review wants byte-level tidiness.
  Related interplay: if the user disables the entry via Task Manager, the
  plugin's probe reports “disabled”; SefiRAM's settings flag still reflects
  the user's last in-app choice, and toggling it off/on again rewrites both
  locations consistently.
* All other registry access in SefiRAM is **read-only** (OS version / CPU
  model from `HKLM\...\CurrentVersion` for the system-info page).

## 3. Code-signing status

* Current builds are **unsigned development builds**: they trigger a
  Microsoft SmartScreen warning (“Windows protected your PC”) on first run
  and may be flagged by some EDR products. This is expected for an unsigned
  installer per spec Section 25.
* The build pipeline is structured to accept a certificate without code
  changes: the GitHub Actions workflow consumes `WINDOWS_CERTIFICATE` and
  `WINDOWS_CERTIFICATE_PASSWORD` secrets and signs only when both are
  present; artifacts are suffixed `-unsigned` otherwise.
* Until a certificate exists, treat the SmartScreen prompt as the documented
  consequence of shipping unsigned, not as a defect to work around.

## 4. EDR / antivirus false-positive risk

SefiRAM's legitimate behavior overlaps with several heuristic malware
shapes:

* It opens handles to many processes on the system
  (`PROCESS_QUERY_LIMITED_INFORMATION`, and
  `PROCESS_QUERY_INFORMATION | PROCESS_SET_QUOTA` for the one documented
  trim primitive) and enumerates all processes via Toolhelp snapshots.
* It calls **`EmptyWorkingSet`** — the same API abused by fake “RAM cleaner”
  malware — although strictly gated: one call per user-initiated or
  sustained-pressure-driven candidate, behind a fail-closed safety manager,
  with before/after measurement and revert detection.
* It polls performance counters (PDH) and process memory counters at fixed
  intervals, another common infostealer-shaped pattern.

Mitigating design facts worth quoting in a triage report: no code injection,
no remote thread creation, no DLL sideloading tricks, no driver or service,
no network egress of collected data (local-first; telemetry absent entirely),
all Win32 usage restricted to [documented APIs](https://learn.microsoft.com/en-us/windows/win32/api/)
(spec Section 6 bans undocumented NT APIs), and the manifest requests
`asInvoker`. Unsigned builds raise the base suspicion level (Section 3);
signing is the primary remediation.

## 5. Forbidden operations (spec Section 11 — enforced, not aspirational)

SefiRAM does NOT, and must never:

* Kill any process.
* Continuously trim working sets.
* Empty RAM on a timer.
* Purge the standby list (destroys the file cache, causes disk thrash — the
  defining gimmick-cleaner behavior, explicitly banned).
* Call `SetSystemFileCacheSize` to flush the file cache.
* Disable Windows services.
* Modify the registry for optimization purposes (the autostart entry above
  is the sole, opt-in exception under HKCU).
* Manipulate the pagefile.
* Claim performance improvements not present in measured data.
* Perform “RAM boosts”.
* Optimize simply because RAM exceeds a percentage threshold.

Working-set trimming is used only when there is a measurable reason and a
measurable result; “Windows is already handling this well” is an acceptable
— and preferred — answer.
