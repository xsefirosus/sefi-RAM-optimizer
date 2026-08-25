# SefiRAM -- Windows Memory Primer

**Audience:** users who want to interpret the numbers SefiRAM shows and understand why optimization sometimes reports no lasting benefit.
You will learn what each metric means, where it comes from, and why trimming a working set often soft-faults back.

**How SefiRAM reports:** every metric that has a documented Windows source is shown with its value.
A metric with no documented source is shown as `-` with a tooltip that names the missing source.
No metric is estimated or interpolated (`src-tauri/src/platform/types.rs` documents each `Option<T>` field as honest absence).

## Quick answers

- RAM looks full but the system feels fine -- this can be healthy.
  Available memory and commit pressure matter more than used percent.
- SefiRAM trimmed memory and the number bounced back -- that is expected.
  The pages were likely re-touched and soft-faulted back from standby within 30 seconds, so the result is `REVERTED`.
- Some rows say `Requires elevation` -- per-process detail for processes owned by other users needs an elevated token.
  Relaunch elevated is user-initiated only via `ShellExecuteExW` with `runas`.

## Sources SefiRAM uses (documented only)

| Metric | Windows source | File |
|---|---|---|
| Total, used, available, commit usage and limit | `GlobalMemoryStatusEx` fields `ullTotalPhys`, `ullAvailPhys`, `ullTotalPageFile`, `ullAvailPageFile` | `src-tauri/src/platform/windows/mod.rs` |
| Paged pool, nonpaged pool, system cache | `GetPerformanceInfo` fields `KernelPaged`, `KernelNonpaged`, `SystemCache` times `PageSize` from the same struct | `src-tauri/src/platform/windows/mod.rs` |
| Standby cache bytes | PDH counters `Memory\Standby Cache Core Bytes`, `Normal Priority Bytes`, `Reserve Bytes` summed; all three must be present | `src-tauri/src/platform/windows/pdh.rs` |
| Pagefile usage percent | PDH counter `Paging File(_Total)\% Usage` | `src-tauri/src/platform/windows/pdh.rs` |
| Page faults per second | PDH counter `Memory\Page Faults/sec` (first sample is `None` until a second collection provides a delta) | `src-tauri/src/platform/windows/pdh.rs` |
| Hard faults per second | PDH counter `Memory\Pages Input/sec` (same two-collection rule) | `src-tauri/src/platform/windows/pdh.rs` |
| Per-process working set, private bytes, commit | `GetProcessMemoryInfo` with `PROCESS_MEMORY_COUNTERS_EX` (`WorkingSetSize`, `PrivateUsage`, `PagefileUsage`) | `src-tauri/src/platform/windows/mod.rs` `collect_process_snapshot` |
| Per-process CPU | Delta of `GetProcessTimes` kernel and user totals divided by elapsed wall time and logical cores | `src-tauri/src/monitor/cpu.rs` |
| Per-process start time and path | `GetProcessTimes` `FILETIME` to Unix millis and `QueryFullProcessImageNameW` | `src-tauri/src/platform/windows/mod.rs` |

Forbidden source: `NtQuerySystemInformation(SystemMemoryListInformation)` is undocumented and is never called (spec Section 6).
Any list that would require it is reported as `-`.

Official references for the table above:

- Working Set: https://learn.microsoft.com/en-us/windows/win32/memory/working-set
- Memory Performance Information: https://learn.microsoft.com/en-us/windows/win32/api/psapi/nf-psapi-getperformanceinfo
- EmptyWorkingSet: https://learn.microsoft.com/en-us/windows/win32/api/psapi/nf-psapi-emptyworkingset
- Process Security and Access Rights: https://learn.microsoft.com/en-us/windows/win32/procthread/process-security-and-access-rights
- windows-rs bindings: https://github.com/microsoft/windows-rs
- Tauri v2: https://v2.tauri.app
- RAMMap (conceptual only, not a data source to replicate): https://learn.microsoft.com/en-us/sysinternals/downloads/rammap

## Concept by concept

### Working Set

The working set is the set of pages a process currently has resident in RAM.
It is visible in `ProcessSnapshot.working_set_bytes` (`src-tauri/src/platform/types.rs`).
It comes from `PROCESS_MEMORY_COUNTERS_EX.WorkingSetSize` (`src-tauri/src/platform/windows/mod.rs`).

Working set size moves quickly.
A process faulting in code or data grows it.
The system trimming it shrinks it.
Size alone does not say whether the pages are hot.

### Private Bytes

Private bytes are commit-private pages that belong only to one process.
They are visible in `ProcessSnapshot.private_bytes` (`src-tauri/src/platform/types.rs`).
They come from `PROCESS_MEMORY_COUNTERS_EX.PrivateUsage`.

Private bytes are the signal for growth detection.
Working set is too volatile to regress over, so `src-tauri/src/intelligence/growth.rs` fits a line through `private_bytes` over time and requires both a minimum slope and a minimum R2 before flagging potential growth.

Private bytes can grow legitimately under load.
A flagged series is worded as potential abnormal growth, never as a confirmed leak.

### Commit and Commit Limit

Commit is the system's reservation of backing store for private pages.
It includes RAM plus pagefiles.
SefiRAM shows it in `MemorySnapshot.commit_usage_bytes` and `commit_limit_bytes` (`src-tauri/src/platform/types.rs`).

Commit is read from `GlobalMemoryStatusEx` as `ullTotalPageFile - ullAvailPageFile` for usage and `ullTotalPageFile` for limit (`src-tauri/src/platform/windows/mod.rs:memory_snapshot`).
Commit percent is `usage / limit * 100`.
It is `None` when the limit is zero because the ratio is undefined there.

Commit pressure predicts allocation failure before available memory collapses.
The pressure engine bands commit ratio at 0.55, 0.70, 0.80, 0.90 (`src-tauri/src/intelligence/thresholds.rs`: `PRESSURE_COMMIT_RATIO_*`).

### Commit Limit

The commit limit is RAM plus the size of all configured pagefiles.
It is `ullTotalPageFile` from `GlobalMemoryStatusEx` (`src-tauri/src/platform/windows/mod.rs`).
Pagefile configuration itself comes from the registry `PagingFiles` `REG_MULTI_SZ` value under `HKLM\SYSTEM\CurrentControlSet\Control\Session Manager\Memory Management` (`src-tauri/src/platform/windows/mod.rs:system_info`).
A line may be `C:\pagefile.sys 1024 4096` or `?:\pagefile.sys` for automatic placement.

### Standby Memory

Standby is the file and private cache that Windows keeps in RAM after it is no longer in any working set.
It is available to satisfy new allocations instantly.
It is still counted inside `availablePhysicalBytes` (`GlobalMemoryStatusEx` `ullAvailPhys` includes free plus standby).

SefiRAM's `standby_bytes` is the PDH sum described in the sources table.
It is `Some(sum)` only when all three `Standby Cache * Bytes` counters read successfully, otherwise `None` (`src-tauri/src/platform/windows/pdh.rs:sample_memory_counters`).
There is no stable documented way to get a finer Active, Modified, or Zeroed split without the forbidden `NtQuerySystemInformation` call.
Those fields remain `None` and render as `-` (`src-tauri/src/platform/types.rs` docs each as permanently `None`).

### Modified Memory

The modified list holds dirty pages that the memory manager must write before their frames can be reused.
No documented counter exposes its size.
SefiRAM leaves `modified_bytes` as `None` permanently (`src-tauri/src/platform/types.rs`).

### Pagefile

The pagefile backs committed pages that do not need to stay in RAM.
SefiRAM shows paging through two signals:

- System commit and limit from `GlobalMemoryStatusEx`.
- Pagefile usage percent from PDH `Paging File(_Total)\% Usage` (`src-tauri/src/platform/types.rs:pagefile_usage_percentage`).

SefiRAM never manipulates the pagefile.
No code in the repository changes pagefile size or location (see `docs/SECURITY.md` forbidden list).

Pagefile byte counts for Used and Available have no snapshot field at all and always render as honest `-` (`src/components/diagnostics/DiagnosticsPage.tsx` pagefile card plus `src/lib/diagnostics.ts` tooltip).

### Paged Pool and Nonpaged Pool

Kernel pools are memory owned by the kernel and drivers, not by user processes.

- Paged pool can be paged out.
- Nonpaged pool cannot be paged out and directly subtracts from usable RAM.

SefiRAM shows them in `MemorySnapshot.paged_pool_bytes` and `nonpaged_pool_bytes`.
They come from `GetPerformanceInfo` `KernelPaged` and `KernelNonpaged` times `PageSize` (`src-tauri/src/platform/windows/mod.rs:memory_snapshot` with overflow-checked math).
The health model treats combined pool as a fraction of RAM with bands at 0.02, 0.04, 0.06, 0.10 (`src-tauri/src/intelligence/thresholds.rs:HEALTH_POOL_RATIO_*` and `src-tauri/src/intelligence/health.rs`).

### Memory Pressure

Memory pressure is not RAM percent alone.
Spec Section 8 requires combining several signals.
SefiRAM's engine in `src-tauri/src/intelligence/pressure.rs` classifies one observation into `NORMAL`, `LOW`, `MODERATE`, `HIGH`, or `CRITICAL`.

Five axes are banded independently against named constants in `src-tauri/src/intelligence/thresholds.rs`, then the worst axis wins:

- Available memory in absolute MiB: bands at 512, 1024, 2048, 4096 MiB (`PRESSURE_AVAILABLE_MB_*`).
- Commit ratio: 0.55, 0.70, 0.80, 0.90 (`PRESSURE_COMMIT_RATIO_*`).
- Sustained `Pages Input/sec`: 20, 100, 500, 1000 (`PRESSURE_PAGES_IN_PER_SEC_*`).
- Hard faults per second: 20, 100, 500, 1000.
- Working-set pressure ratio: 0.55, 0.70, 0.80, 0.90.

Examples from the engine tests:

- 90 percent RAM with low paging and healthy available memory can be `NORMAL`.
- 70 percent RAM with sustained paging around 600 pages per second is `HIGH`.

A sustained window is required before the reported level moves.
Escalation needs 15 seconds of continuously worse readings.
De-escalation needs 30 seconds of continuously better readings (`HYSTERESIS_ESCALATE_SECS` and `HYSTERESIS_DEESCALATE_SECS`).
This prevents flapping.

The same mapping `pressure::inputs_from_snapshot` is used by the sampler history feed and by the optimization report, so the dashboard tile and the before/after report cannot disagree.

### Page Faults

A page fault occurs when a virtual address is accessed but the page is not resident in the faulting working set.

- Soft faults (sometimes called transition faults) are satisfied from the standby list.
  No disk read is needed.
  They are cheap.
- Hard faults require a disk read to bring the page in.
  They are expensive and stall responsiveness.

SefiRAM tracks:

- `page_faults_per_sec` from PDH `Memory\Page Faults/sec`, which counts soft plus hard faults.
- `hard_page_faults_per_sec` from PDH `Memory\Pages Input/sec`, which counts the hard subset.

Both are `Option<f64>` in `MemorySnapshot` (`src-tauri/src/platform/types.rs`).
Missing or first-sample values are `None`.
The pressure engine's `sustained_pages_in_per_sec` is `None` until a rolling window exists, and `None` contributes nothing rather than being read as zero.

### Soft versus hard faults (the detail that matters for optimization)

Soft faults move a page from the standby list into a working set.
The standby list already holds the page in RAM.
The fault touches no disk.

Hard faults move a page from disk into RAM.
They go through the pagefile or mapped file and appear in `Pages Input/sec`.

On modern Windows, the standby list acts as a warm file cache.
When a working set is trimmed with `EmptyWorkingSet` (https://learn.microsoft.com/en-us/windows/win32/api/psapi/nf-psapi-emptyworkingset), the pages are not freed to zeroed memory.
They are moved to the standby list.
If the owning process touches the same virtual addresses again, each touch soft-faults the page back into its working set within milliseconds to seconds.
The pages were warm all along, and the trimming produced no new available memory that lasts.

### Why trimming often produces no lasting benefit

SefiRAM exists to avoid cosmetic trimming.
It implements a before/after analyzer that measures whether trimmed pages stayed released (`src-tauri/src/optimize/analyzer.rs`, spec Section 11).

Steps for each trimmed process:

1. Read pre-trim working set from `process_detail`.
2. Call `EmptyWorkingSet` on a handle opened as `PROCESS_QUERY_INFORMATION | PROCESS_SET_QUOTA` at that moment (`src-tauri/src/platform/windows/process.rs`).
3. Sample again immediately at T+0.
4. Sample again at T+10 seconds.
5. Sample again at T+30 seconds (`ANALYZER_T0_SECS`, `ANALYZER_T10_SECS`, `ANALYZER_T30_SECS` in `thresholds.rs`).

Classification at T+30:

- If T+30 working set is at least 80 percent of the pre-trim baseline, the result is `REVERTED`.
  The threshold is `ANALYZER_REVERT_THRESHOLD_RATIO = 0.80` in `src-tauri/src/intelligence/thresholds.rs`.
  The comparison is inclusive: exactly 80 percent counts as reverted (`src-tauri/src/optimize/analyzer.rs:analyze_trimmed_process`).
  Example honest reporting from the spec: trimmed 4 processes, 3 reverted within 30 seconds, 1 sustained and released 340 MB, net sustained recovery 340 MB.
- Otherwise the result is `SUSTAINED` with `recovered_bytes = pre - t30`.

`REVERTED` outcomes are recorded per executable path (`RevertHistoryStore`) and cause two effects:

- `SafetyManager` denies `RecentlyReverted` for that path while the entry is recent (TTL is 24 hours, `COOLDOWN_REVERT_HISTORY_TTL_SECS`).
- Candidate scoring multiplies the base score by 0.50 after one recent revert and by 0.20 after two (`CANDIDATE_REVERT_PENALTY_SINGLE` and `DOUBLE` in `thresholds.rs`, applied in `src-tauri/src/intelligence/candidates.rs`).

Why no lasting benefit for many trims:

- The standby list is part of available memory.
  Moving pages from working set to standby does not increase available memory when the pages are about to be touched again.
- If a background app's working set is hot, the soft-fault path restores it almost immediately.
  The RAM number dips at T+0 and returns by T+10 or T+30, and available memory shows only a transient bump.
- Purging the standby list to make numbers look small would destroy the file cache and cause disk thrash.
  That is explicitly forbidden (spec Section 11, `docs/SECURITY.md`).
  `SetSystemFileCacheSize` is also forbidden for the same reason.
- A machine showing 90 percent RAM can be healthy when available MiB is generous and paging is near zero.
  A machine showing 70 percent RAM can be under real pressure when `Pages Input/sec` is sustained above 500.
  SefiRAM reports `Windows is already managing memory efficiently. Optimization produced minimal improvement.` when sustained recovery is below `ANALYZER_MIN_SUSTAINED_RECOVERY_BYTES` (20 MB in `thresholds.rs`).

Only `SUSTAINED` deltas are counted toward recovered memory.
That is why many optimizations honestly report small or zero lasting recovery, and why that outcome is treated as success, not failure.

## How to read SefiRAM with this primer

- Use Available and Commit together.
  Low available plus high commit plus sustained `Pages Input/sec` is the strongest pressure shape.
- Treat a single RAM percent as a hint, not a verdict.
- Expect `REVERTED` on hot processes.
  Expect `SUSTAINED` on cold background apps that were genuinely idle.
- Check the Diagnostics page for the honest source of each number.
  Cards that lack a documented source show `-` with a tooltip that cites `GetPerformanceInfo` and the forbidden `NtQuerySystemInformation` call.
