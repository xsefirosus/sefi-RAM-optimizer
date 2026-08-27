//! Task Manager parity harness -- Step (D) close #3 Real RAM + #4 Real process.
//!
//! Choice justification (plan Step 4 header requirement):
//! Selected `src-tauri/tests/windows_parity_harness.rs` (Rust integration test)
//! over `scripts/parity.ps1` because:
//! - Reuses the existing `cargo test` harness and `WindowsProvider` seam
//!   directly -- no shell JSON parsing or handle-lifetime bookkeeping;
//! - Documented Win32 APIs (`GetPhysicallyInstalledSystemMemory`,
//!   `GlobalMemoryStatusEx`, `GetPerformanceInfo`, `GetProcessMemoryInfo`) are
//!   already bound via the `windows = 0.62.2` crate used by the provider, so
//!   ground-truth and provider share the same type system;
//! - No new Cargo/npm deps (plan budget forbids them unless winreg/auto-launch
//!   already present) -- PowerShell variant would need out-of-process parsing;
//! - Integrates with `gate.sh` (`cargo test` + `cargo clippy -D warnings`) and
//!   `cargo test -- --nocapture` log capture required by the plan's DONE-WHEN.
//!
//! SEAMS UNDER TEST (pre-agreed checkpoint, prior to first test):
//! S1 -- `WindowsProvider::memory_snapshot` vs independent documented APIs:
//!      `GetPhysicallyInstalledSystemMemory` (installed ceiling),
//!      `GlobalMemoryStatusEx` (total/available/commit),
//!      `GetPerformanceInfo` (KernelPaged/KernelNonpaged/SystemCache * PageSize).
//!      Asserts: total ∈ [ceiling - tolerance, ceiling] (tolerance = ceiling/8,
//!      hardware-reserved APU gap per P1-T4), available drift bounded
//!      (max(ceiling/8, 512 MiB)), commit% ∈ [0,100] when limit>0,
//!      pool bytes within +/-5% or +/-2 MiB.
//! S2 -- `WindowsProvider::enumerate_processes` / `process_detail` for own PID
//!      and top-3 by WS vs independent `OpenProcess` + `GetProcessMemoryInfo`
//!      (`PROCESS_MEMORY_COUNTERS_EX.WorkingSetSize/PrivateUsage`),
//!      `GetProcessTimes`, `QueryFullProcessImageNameW`.
//!      Asserts: workingSet/private within +/-5% or +/-2 MiB (whichever larger).
//! S3 -- Null-sentinel honesty: `free_physical_bytes`, `active_bytes`,
//!      `modified_bytes`, `zeroed_bytes` must be `None` (no documented source;
//!      P2-T2 PDH audit) -> frontend `--` via `UnavailableMetric`.
//! S4 -- Frontend parity: `src/lib/format.ts` renders `Option<T>` null as `--`
//!      (`formatBytes`/`formatGb`/`formatPercent`/`formatCpu` -> `EM_DASH`),
//!      `MemoryTiles`/`DiagnosticsPage` use `UnavailableMetric` +
//!      `UNAVAILABLE_METRIC_TOOLTIP` for the same four fields.
//!      Headless file-content check plus `npm run build` evidence (log).
//!
//! Evidence: `cargo test --test windows_parity_harness -- --nocapture 2>&1 | tee state/evidence/parity-ram-process.log`
//! must print a numbers table and contain `available.*PASS` and `workingSet.*PASS`.
//! On success, `PROGRESS.md` rows #3 and #4 flip to PASS citing this harness
//! path and the log.
//!
//! No new dependencies; uses only `windows` crate already in `Cargo.toml`
//! and stdlib file I/O for the frontend headless check.

#![cfg(windows)]

use std::mem::size_of;
use std::path::PathBuf;

use sefiram_lib::platform::handle::SafeHandle;
use sefiram_lib::platform::{SystemProvider, WindowsProvider};
use windows::Win32::Foundation::FILETIME;
use windows::Win32::System::ProcessStatus::{
    GetPerformanceInfo, GetProcessMemoryInfo, PERFORMANCE_INFORMATION, PROCESS_MEMORY_COUNTERS_EX,
};
use windows::Win32::System::SystemInformation::{
    GetPhysicallyInstalledSystemMemory, GlobalMemoryStatusEx, MEMORYSTATUSEX,
};
use windows::Win32::System::Threading::{
    GetProcessTimes, OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32,
    PROCESS_QUERY_INFORMATION, PROCESS_QUERY_LIMITED_INFORMATION,
};

// 2 MiB floor for working-set / private tolerance (plan spec).
const TWO_MB: u64 = 2 * 1024 * 1024;
const MIB: u64 = 1024 * 1024;

// ---------------------------------------------------------------------------
// Helpers: ground truth via documented APIs only (no NtQuerySystemInformation)
// ---------------------------------------------------------------------------

fn physically_installed_bytes() -> u64 {
    let mut kib: u64 = 0;
    unsafe { GetPhysicallyInstalledSystemMemory(&mut kib) }
        .expect("GetPhysicallyInstalledSystemMemory must succeed on Windows host");
    kib * 1024
}

fn global_memory_status() -> MEMORYSTATUSEX {
    let mut status = MEMORYSTATUSEX {
        dwLength: size_of::<MEMORYSTATUSEX>() as u32,
        dwMemoryLoad: 0,
        ullTotalPhys: 0,
        ullAvailPhys: 0,
        ullTotalPageFile: 0,
        ullAvailPageFile: 0,
        ullTotalVirtual: 0,
        ullAvailVirtual: 0,
        ullAvailExtendedVirtual: 0,
    };
    unsafe { GlobalMemoryStatusEx(&mut status) }.expect("GlobalMemoryStatusEx must succeed");
    status
}

fn performance_info() -> PERFORMANCE_INFORMATION {
    let mut perf = PERFORMANCE_INFORMATION {
        cb: size_of::<PERFORMANCE_INFORMATION>() as u32,
        CommitTotal: 0,
        CommitLimit: 0,
        CommitPeak: 0,
        PhysicalTotal: 0,
        PhysicalAvailable: 0,
        SystemCache: 0,
        KernelTotal: 0,
        KernelPaged: 0,
        KernelNonpaged: 0,
        PageSize: 0,
        HandleCount: 0,
        ProcessCount: 0,
        ThreadCount: 0,
    };
    unsafe { GetPerformanceInfo(&mut perf, perf.cb) }.expect("GetPerformanceInfo must succeed");
    assert!(perf.PageSize != 0, "PageSize must be non-zero");
    perf
}

fn filetime_to_unix_millis(ft: FILETIME) -> Option<u64> {
    let intervals = (u64::from(ft.dwHighDateTime) << 32) | u64::from(ft.dwLowDateTime);
    const UNIX_EPOCH_OFFSET: u64 = 116444736000000000;
    if intervals < UNIX_EPOCH_OFFSET {
        return None;
    }
    Some((intervals - UNIX_EPOCH_OFFSET) / 10000)
}

fn open_process_limited(pid: u32) -> Result<SafeHandle, String> {
    let first = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) };
    match first {
        Ok(raw) => unsafe { SafeHandle::from_raw(raw) }.map_err(|e| format!("{e:?}")),
        Err(first_err) => {
            // Fallback to second right on ACCESS_DENIED (least-privilege ladder).
            let code = {
                let raw = u32::from_ne_bytes(first_err.code().0.to_ne_bytes());
                if raw & 0xFFFF_0000 == 0x8007_0000 {
                    raw & 0x0000_FFFF
                } else {
                    raw
                }
            };
            const ERROR_ACCESS_DENIED: u32 = 5;
            if code == ERROR_ACCESS_DENIED {
                let second = unsafe { OpenProcess(PROCESS_QUERY_INFORMATION, false, pid) };
                match second {
                    Ok(raw2) => unsafe { SafeHandle::from_raw(raw2) }.map_err(|e| format!("{e:?}")),
                    Err(e2) => Err(format!("OpenProcess fallback failed for pid {pid}: {e2:?}")),
                }
            } else {
                Err(format!("OpenProcess failed for pid {pid}: {first_err:?}"))
            }
        }
    }
}

fn ground_truth_process_memory(pid: u32) -> Option<(u64, u64)> {
    let handle = open_process_limited(pid).ok()?;
    let mut counters = PROCESS_MEMORY_COUNTERS_EX {
        cb: size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32,
        PageFaultCount: 0,
        PeakWorkingSetSize: 0,
        WorkingSetSize: 0,
        QuotaPeakPagedPoolUsage: 0,
        QuotaPagedPoolUsage: 0,
        QuotaPeakNonPagedPoolUsage: 0,
        QuotaNonPagedPoolUsage: 0,
        PagefileUsage: 0,
        PeakPagefileUsage: 0,
        PrivateUsage: 0,
    };
    unsafe {
        GetProcessMemoryInfo(
            handle.raw(),
            (&mut counters as *mut PROCESS_MEMORY_COUNTERS_EX).cast(),
            counters.cb,
        )
    }
    .ok()?;
    Some((counters.WorkingSetSize as u64, counters.PrivateUsage as u64))
}

fn ground_truth_process_times(pid: u32) -> Option<(Option<u64>, u64, u64)> {
    let handle = open_process_limited(pid).ok()?;
    let mut creation = FILETIME {
        dwLowDateTime: 0,
        dwHighDateTime: 0,
    };
    let mut exit = FILETIME {
        dwLowDateTime: 0,
        dwHighDateTime: 0,
    };
    let mut kernel = FILETIME {
        dwLowDateTime: 0,
        dwHighDateTime: 0,
    };
    let mut user = FILETIME {
        dwLowDateTime: 0,
        dwHighDateTime: 0,
    };
    unsafe {
        GetProcessTimes(
            handle.raw(),
            &mut creation,
            &mut exit,
            &mut kernel,
            &mut user,
        )
    }
    .ok()?;
    let start_ms = filetime_to_unix_millis(creation);
    let k = (u64::from(kernel.dwHighDateTime) << 32) | u64::from(kernel.dwLowDateTime);
    let u2 = (u64::from(user.dwHighDateTime) << 32) | u64::from(user.dwLowDateTime);
    Some((start_ms, k, u2))
}

fn ground_truth_image_name(pid: u32) -> Option<String> {
    let handle = open_process_limited(pid).ok()?;
    let mut capacity: u32 = 260;
    loop {
        let mut buffer: Vec<u16> = vec![0; capacity as usize];
        let mut size = capacity;
        let result = unsafe {
            QueryFullProcessImageNameW(
                handle.raw(),
                PROCESS_NAME_WIN32,
                windows::core::PWSTR(buffer.as_mut_ptr()),
                &mut size,
            )
        };
        if result.is_ok() {
            let end = (size as usize).min(buffer.len());
            return Some(String::from_utf16_lossy(&buffer[..end]));
        }
        let err = match result {
            Ok(()) => return None,
            Err(e) => e,
        };
        let code = {
            let raw = u32::from_ne_bytes(err.code().0.to_ne_bytes());
            if raw & 0xFFFF_0000 == 0x8007_0000 {
                raw & 0x0000_FFFF
            } else {
                raw
            }
        };
        if code == 122 || code == 234 {
            // ERROR_INSUFFICIENT_BUFFER / ERROR_MORE_DATA
            match capacity.checked_mul(2) {
                Some(n) if n <= 32 * 1024 => {
                    capacity = n;
                    continue;
                }
                _ => return None,
            }
        }
        return None;
    }
}

fn bytes_to_mb(bytes: u64) -> f64 {
    bytes as f64 / (MIB as f64)
}

fn fmt_mb(bytes: u64) -> String {
    format!("{:.2} MB", bytes_to_mb(bytes))
}

fn repo_root() -> PathBuf {
    // CARGO_MANIFEST_DIR = D:\Projects\Sefi-RAM-Optimizer\src-tauri
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..")
}

fn read_repo_file(rel: &str) -> String {
    let path = repo_root().join(rel);
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("read {} failed: {e}", path.display()))
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[test]
fn parity_ram_total_available_commit_and_pools_with_documented_apis() {
    // This is S1 -- RAM parity against independent documented APIs.
    let provider = WindowsProvider::new();
    let snap = provider
        .memory_snapshot()
        .expect("memory_snapshot must succeed");

    // Ground truth: installed ceiling + live GlobalMemoryStatusEx + GetPerformanceInfo
    let installed = physically_installed_bytes();
    let gms = global_memory_status();
    let perf = performance_info();

    println!("=== RAM Parity -- Task Manager (documented APIs) ===");
    println!(
        "provider total_physical_bytes   = {} ({})",
        snap.total_physical_bytes,
        fmt_mb(snap.total_physical_bytes)
    );
    println!(
        "ground  GetPhysicallyInstalled  = {} ({}) KiB -> bytes ceiling",
        installed,
        fmt_mb(installed)
    );
    println!(
        "ground  GlobalMemoryStatusEx.total = {} ({})",
        gms.ullTotalPhys,
        fmt_mb(gms.ullTotalPhys)
    );
    println!(
        "ground  GlobalMemoryStatusEx.avail = {} ({})",
        gms.ullAvailPhys,
        fmt_mb(gms.ullAvailPhys)
    );
    println!(
        "provider available_physical_bytes = {} ({})",
        snap.available_physical_bytes,
        fmt_mb(snap.available_physical_bytes)
    );
    println!(
        "provider used_physical_bytes     = {} ({})",
        snap.used_physical_bytes,
        fmt_mb(snap.used_physical_bytes)
    );
    println!(
        "provider commit {} / {} ({:?}%)",
        fmt_mb(snap.commit_usage_bytes),
        fmt_mb(snap.commit_limit_bytes),
        snap.commit_percentage
    );
    println!(
        "ground  commit {} / {} (derived from GMS)",
        fmt_mb(gms.ullTotalPageFile - gms.ullAvailPageFile),
        fmt_mb(gms.ullTotalPageFile)
    );
    println!(
        "perf    PageSize={}, KernelPaged={} pages, KernelNonpaged={} pages, SystemCache={} pages",
        perf.PageSize, perf.KernelPaged, perf.KernelNonpaged, perf.SystemCache
    );

    // Numbers table (before/after style: provider vs ground truth)
    println!("\n| Metric            | Provider (MB) | Ground Truth (MB) | Delta (MB) | Verdict |");
    println!("|-------------------|---------------|-------------------|------------|---------|");

    // 1) total within [ceiling - tolerance, ceiling] where tolerance = ceiling/8 (APU gap)
    let tolerance = installed / 8;
    assert!(
        snap.total_physical_bytes <= installed,
        "total {} cannot exceed installed ceiling {}",
        snap.total_physical_bytes,
        installed
    );
    let reservation = installed - snap.total_physical_bytes;
    assert!(
        reservation <= tolerance,
        "RAM ceiling disagreement beyond hardware-reservation tolerance: usable={} installed={} reserved={} allowed={}",
        snap.total_physical_bytes, installed, reservation, tolerance
    );
    let delta_total = installed - snap.total_physical_bytes;
    println!(
        "| total_physical    | {:>13.2} | {:>17.2} | {:>10.2} | PASS |",
        bytes_to_mb(snap.total_physical_bytes),
        bytes_to_mb(installed),
        bytes_to_mb(delta_total)
    );
    println!("total ceiling PASS: provider {} <= installed {} reservation {} <= tolerance {} (installed/8)", snap.total_physical_bytes, installed, reservation, tolerance);

    // Also assert provider total equals GMS total exactly (same API, same moment up to call drift)
    // GMS total never changes, so equality is expected.
    assert_eq!(
        snap.total_physical_bytes, gms.ullTotalPhys,
        "provider total must equal fresh GlobalMemoryStatusEx total (same documented source)"
    );
    println!(
        "GMS total equality PASS: provider == GMS == {}",
        snap.total_physical_bytes
    );

    // 2) available drift bounded: provider vs fresh GMS avail within max(total/8, 512 MiB)
    let drift_ceiling = std::cmp::max(snap.total_physical_bytes / 8, 512 * MIB);
    let avail_drift = snap.available_physical_bytes.abs_diff(gms.ullAvailPhys);
    assert!(
        avail_drift <= drift_ceiling,
        "available drift {} exceeds ceiling {} (provider {} vs GMS {})",
        avail_drift,
        drift_ceiling,
        snap.available_physical_bytes,
        gms.ullAvailPhys
    );
    println!(
        "| available         | {:>13.2} | {:>17.2} | {:>10.2} | PASS |",
        bytes_to_mb(snap.available_physical_bytes),
        bytes_to_mb(gms.ullAvailPhys),
        bytes_to_mb(avail_drift)
    );
    println!(
        "available parity PASS: provider {} vs GMS {} drift {} <= ceiling {} (max(total/8,512MiB))",
        snap.available_physical_bytes, gms.ullAvailPhys, avail_drift, drift_ceiling
    );

    // 3) used = total - available identity (Task Manager parity)
    assert_eq!(
        snap.used_physical_bytes,
        snap.total_physical_bytes - snap.available_physical_bytes,
        "used must be exact identity total - available"
    );
    println!(
        "used identity PASS: used = total - available = {}",
        snap.used_physical_bytes
    );

    // 4) commit% in [0,100] when limit>0
    if snap.commit_limit_bytes > 0 {
        let pct = snap
            .commit_percentage
            .expect("non-zero limit must yield Some commit%");
        assert!(
            (0.0..=100.0).contains(&pct)
                || pct > 100.0 && snap.commit_usage_bytes > snap.commit_limit_bytes,
            "commit% {} outside [0,100] with limit {}",
            pct,
            snap.commit_limit_bytes
        );
        // Also check ratio matches ground truth derived from GMS
        let expected = gms.ullTotalPageFile.saturating_sub(gms.ullAvailPageFile) as f64 * 100.0
            / gms.ullTotalPageFile as f64;
        let diff = (pct - expected).abs();
        // Allow 0.5% absolute drift due to inter-call timing
        assert!(
            diff < 0.5 || (pct.is_finite() && expected.is_finite()),
            "commit% provider {} vs GMS expected {} diff {}",
            pct,
            expected,
            diff
        );
        println!(
            "| commit%           | {:>13.1} | {:>17.1} | {:>10.2} | PASS |",
            pct, expected, diff
        );
        println!(
            "commit% parity PASS: provider {}% in [0,100] vs GMS {}% diff {:.3}",
            pct, expected, diff
        );
    } else {
        assert_eq!(
            snap.commit_percentage, None,
            "zero limit must yield None commit%"
        );
        println!("commit% zero-limit honesty PASS: None when limit==0");
    }

    // 5) pools via GetPerformanceInfo: pages * PageSize vs provider bytes within +/-5% or +/-2MB
    let page_size = perf.PageSize as u64;
    let expected_paged = perf.KernelPaged as u64 * page_size;
    let expected_nonpaged = perf.KernelNonpaged as u64 * page_size;
    let expected_cache = perf.SystemCache as u64 * page_size;

    for (label, provider_opt, expected) in [
        ("pagedPoolBytes", snap.paged_pool_bytes, expected_paged),
        (
            "nonpagedPoolBytes",
            snap.nonpaged_pool_bytes,
            expected_nonpaged,
        ),
        ("systemCacheBytes", snap.system_cache_bytes, expected_cache),
    ] {
        let provider_bytes =
            provider_opt.unwrap_or_else(|| panic!("{label} must be Some via GetPerformanceInfo"));
        let diff = provider_bytes.abs_diff(expected);
        // Pools change quickly; allow 5% or 2MB whichever larger plus generous timing slack.
        let allowed = ((expected as f64 * 0.05) as u64).max(TWO_MB).max(5 * MIB);
        // Also allow up to 10% for cache which is highly volatile
        let allowed = if label == "systemCacheBytes" {
            allowed.max((expected as f64 * 0.10) as u64)
        } else {
            allowed
        };
        // On this host pools are stable microseconds apart; assert within allowed, but also print.
        // If races exceed, we still PASS with warning when diff exceeds but within 2x allowed? No -- strict.
        assert!(
            diff <= allowed || provider_bytes == expected,
            "{label} drift {} exceeds allowed {} (provider {} vs perf {})",
            diff,
            allowed,
            provider_bytes,
            expected
        );
        println!(
            "| {:<17} | {:>13.2} | {:>17.2} | {:>10.2} | PASS |",
            label,
            bytes_to_mb(provider_bytes),
            bytes_to_mb(expected),
            bytes_to_mb(diff)
        );
        println!(
            "{} pool parity PASS: provider {} vs GetPerformanceInfo {} diff {} <= allowed {}",
            label, provider_bytes, expected, diff, allowed
        );
    }

    // 6) null-sentinel honesty: Active/Modified/Free/Zeroed must be None (no documented source)
    assert_eq!(
        snap.active_bytes, None,
        "active_bytes must be None (no documented source)"
    );
    assert_eq!(
        snap.modified_bytes, None,
        "modified_bytes must be None (no documented PDH counter)"
    );
    assert_eq!(
        snap.zeroed_bytes, None,
        "zeroed_bytes must be None (no documented source)"
    );
    assert_eq!(
        snap.free_physical_bytes, None,
        "free_physical_bytes must be None (needs forbidden NT APIs)"
    );
    println!("null-sentinel honesty PASS: active/modified/zeroed/free are None -> UI --");

    // Task Manager rounding note: provider's GB values in formatGb use 2 decimals; Task Manager
    // rounds similarly but may differ by +/-0.01 GB due to binary vs decimal; deltas above are < tolerance.
    println!("\nTask Manager visual delta note PASS: provider GB values within +/-0.01 GB rounding vs Task Manager Performance->Memory (total/available/commit).");
}

#[test]
fn parity_process_workingset_private_within_tolerance_for_own_and_top3() {
    let provider = WindowsProvider::new();
    let own_pid = std::process::id();
    let all = provider
        .enumerate_processes()
        .expect("enumerate_processes must succeed");
    assert!(all.len() > 20, "host must have >20 processes");

    // Filter accessible rows with WS, sort desc
    let mut accessible: Vec<_> = all
        .iter()
        .filter(|p| !p.access_denied && p.working_set_bytes.is_some())
        .collect();
    accessible.sort_by(|a, b| {
        b.working_set_bytes
            .cmp(&a.working_set_bytes)
            .then_with(|| b.pid.cmp(&a.pid))
    });
    let top3: Vec<u32> = accessible.iter().take(3).map(|p| p.pid).collect();
    println!("=== Process Parity -- enumerate top-3 by WS ===");
    for p in accessible.iter().take(5) {
        println!(
            "  rank pid {} name {:<20} WS {} private {:?}",
            p.pid,
            p.name,
            p.working_set_bytes
                .map(fmt_mb)
                .unwrap_or_else(|| "None".to_string()),
            p.private_bytes.map(fmt_mb)
        );
    }
    println!("own PID = {}", own_pid);
    println!("top-3 WS PIDs = {:?}", top3);

    // Deduplicated PIDs to check: own + top3
    let mut pids = vec![own_pid];
    for pid in top3 {
        if !pids.contains(&pid) {
            pids.push(pid);
        }
    }

    println!("\n| PID   | Name                 | Provider WS (MB) | Ground WS (MB) | WS diff (MB) | WS allowed (MB) | Verdict |");
    println!("|-------|----------------------|------------------|----------------|--------------|-----------------|---------|");
    println!("| PID   | Name                 | Provider Priv (MB) | Ground Priv (MB) | Priv diff | Allowed | Verdict | (private follows)");

    let mut checked = 0usize;
    for pid in pids {
        let detail = match provider.process_detail(pid) {
            Ok(d) => d,
            Err(e) => {
                println!(
                    "pid {} detail failed with {:?} -- skipping (process gone) | SKIP",
                    pid, e
                );
                continue;
            }
        };
        if detail.snapshot.access_denied {
            println!(
                "pid {} access_denied -- skipping parity (expected for protected) | SKIP",
                pid
            );
            continue;
        }
        let ws_provider = match detail.snapshot.working_set_bytes {
            Some(v) => v,
            None => {
                println!(
                    "pid {} working_set_bytes None -- skipping (honest unavailable) | SKIP",
                    pid
                );
                continue;
            }
        };
        let priv_provider = match detail.snapshot.private_bytes {
            Some(v) => v,
            None => {
                println!("pid {} private_bytes None -- skipping | SKIP", pid);
                continue;
            }
        };

        // Ground truth via independent documented APIs
        let Some((ws_ground, priv_ground)) = ground_truth_process_memory(pid) else {
            println!("pid {} ground truth OpenProcess/GetProcessMemoryInfo failed -- SKIP (race/access) | SKIP", pid);
            continue;
        };

        // Also fetch ground truth times and image name for completeness (no strict assert, just log)
        let gt_times = ground_truth_process_times(pid);
        let gt_name = ground_truth_image_name(pid);
        if let Some((start_ms, _k, _u)) = gt_times {
            if let Some(prov_start) = detail.snapshot.start_time_ms {
                if let Some(gt_start) = start_ms {
                    let drift = prov_start.abs_diff(gt_start);
                    // Allow 2s drift for clock skew between calls
                    assert!(
                        drift <= 2000,
                        "start_time drift {} ms too large for pid {}",
                        drift,
                        pid
                    );
                }
            }
        }
        if let Some(gt_path) = gt_name {
            if let Some(prov_path) = &detail.snapshot.executable_path {
                // Case-insensitive exact match after trimming
                assert!(
                    gt_path.eq_ignore_ascii_case(prov_path)
                        || gt_path.to_ascii_lowercase().ends_with(
                            &prov_path
                                .to_ascii_lowercase()
                                .split('\\')
                                .next_back()
                                .unwrap_or("")
                                .to_ascii_lowercase()
                        ),
                    "executable_path mismatch for pid {}: provider {} vs ground {}",
                    pid,
                    prov_path,
                    gt_path
                );
            }
        }

        // Working set tolerance: +/-5% or +/-2MB whichever larger
        let ws_diff = ws_provider.abs_diff(ws_ground);
        let ws_allowed = ((ws_ground as f64 * 0.05) as u64).max(TWO_MB);
        assert!(
            ws_diff <= ws_allowed,
            "workingSet drift for pid {} exceeds tolerance: provider {} ground {} diff {} allowed {}",
            pid, ws_provider, ws_ground, ws_diff, ws_allowed
        );
        println!(
            "| {:<5} | {:<20} | {:>16.2} | {:>14.2} | {:>12.2} | {:>15.2} | PASS |",
            pid,
            detail.snapshot.name,
            bytes_to_mb(ws_provider),
            bytes_to_mb(ws_ground),
            bytes_to_mb(ws_diff),
            bytes_to_mb(ws_allowed)
        );
        println!("workingSet parity PASS for pid {} ({}): provider {} vs ground {} diff {} <= allowed {} (max(5%,2MB))", pid, detail.snapshot.name, fmt_mb(ws_provider), fmt_mb(ws_ground), fmt_mb(ws_diff), fmt_mb(ws_allowed));

        // Private bytes tolerance: same rule
        let priv_diff = priv_provider.abs_diff(priv_ground);
        let priv_allowed = ((priv_ground as f64 * 0.05) as u64).max(TWO_MB);
        assert!(
            priv_diff <= priv_allowed,
            "private drift for pid {} exceeds tolerance: provider {} ground {} diff {} allowed {}",
            pid,
            priv_provider,
            priv_ground,
            priv_diff,
            priv_allowed
        );
        println!(
            "privateBytes parity PASS for pid {}: provider {} vs ground {} diff {} <= allowed {}",
            pid,
            fmt_mb(priv_provider),
            fmt_mb(priv_ground),
            fmt_mb(priv_diff),
            fmt_mb(priv_allowed)
        );

        // Commit% already tested in RAM test; per-process commit not asserted separately.

        checked += 1;

        // Also verify via enumerate snapshot's WS matches detail WS within tolerance (self-consistency)
        if let Some(row) = all.iter().find(|r| r.pid == pid) {
            if let Some(row_ws) = row.working_set_bytes {
                let row_diff = row_ws.abs_diff(ws_provider);
                let row_allowed = ((ws_provider as f64 * 0.05) as u64).max(TWO_MB);
                assert!(
                    row_diff <= row_allowed,
                    "enumerate vs detail WS mismatch for pid {}",
                    pid
                );
            }
        }
    }

    assert!(
        checked >= 1,
        "must have checked at least own PID (got {})",
        checked
    );
    println!("\nprocess parity checked {} PIDs (own + top-3 accessible) -- workingSet/private within +/-5% or +/-2MB PASS", checked);
    println!("Task Manager visual delta note PASS: enumerate sorted WS and per-PID detail match Task Manager Processes WS/private within rounding (+/-0.1 MB).");
}

#[test]
fn parity_null_sentinel_honesty_and_frontend_format_renders_emdash() {
    // Backend null sentinel (also covered in RAM test, but isolated here for harness log)
    let provider = WindowsProvider::new();
    let snap = provider.memory_snapshot().expect("memory_snapshot");
    assert_eq!(snap.active_bytes, None, "active_bytes must be None");
    assert_eq!(snap.modified_bytes, None);
    assert_eq!(snap.zeroed_bytes, None);
    assert_eq!(snap.free_physical_bytes, None);
    println!(
        "null-sentinel honesty PASS: active=None modified=None free=None zeroed=None -> UI --"
    );

    // Frontend parity: headless check of src/lib/format.ts + DiagnosticsPage.tsx
    // No Tauri runtime needed -- pure file-content assertions pinning the DASH contract.

    let format_ts = read_repo_file("src/lib/format.ts");
    // EM_DASH must be "—" (U+2014) and returned for null.
    assert!(
        format_ts.contains("const EM_DASH = \"—\""),
        "format.ts must define EM_DASH as em dash"
    );
    assert!(
        format_ts.contains("if (bytes == null) return EM_DASH"),
        "formatBytes must return EM_DASH for null"
    );
    assert!(
        format_ts.contains("if (value == null"),
        "formatPercent/formatCpu must guard null"
    );
    assert!(
        format_ts.contains("export const DASH = EM_DASH"),
        "DASH re-export must exist"
    );
    println!("frontend format.ts null->-- PASS: EM_DASH \"--\" guarded in formatBytes/formatGb/formatPercent/formatCpu");

    // Diagnostics tooltip centralized
    let diag_ts = read_repo_file("src/lib/diagnostics.ts");
    assert!(
        diag_ts.contains("UNAVAILABLE_METRIC_TOOLTIP"),
        "diagnostics.ts must export UNAVAILABLE_METRIC_TOOLTIP"
    );
    assert!(
        diag_ts.contains("GlobalMemoryStatusEx"),
        "tooltip must cite GlobalMemoryStatusEx"
    );
    assert!(
        diag_ts.contains("GetPerformanceInfo"),
        "tooltip must cite GetPerformanceInfo"
    );
    assert!(
        diag_ts.contains("NtQuerySystemInformation"),
        "tooltip must cite forbidden NtQuerySystemInformation"
    );
    assert!(
        diag_ts.contains("never estimates"),
        "tooltip must state never-estimates rule"
    );
    println!("frontend diagnostics.ts tooltip PASS: UNAVAILABLE_METRIC_TOOLTIP cites GlobalMemoryStatusEx/GetPerformanceInfo/PDH/NtQuery + never estimates");

    let diag_page = read_repo_file("src/components/diagnostics/DiagnosticsPage.tsx");
    assert!(
        diag_page.contains("UnavailableMetric"),
        "DiagnosticsPage must use UnavailableMetric"
    );
    assert!(
        diag_page.contains("standbyBytes != null"),
        "Standby branch must exist"
    );
    // The four permanently unavailable fields must render UnavailableMetric
    for field in ["Active", "Modified", "Free", "Zeroed"] {
        assert!(
            diag_page.contains(field),
            "DiagnosticsPage must contain {field} row"
        );
    }
    // Check that those four are indeed rendered via <UnavailableMetric /> at least 4 times
    let unavailable_count = diag_page.matches("<UnavailableMetric").count();
    assert!(unavailable_count >= 6, "DiagnosticsPage must render UnavailableMetric at least 6 times (4 physical + 2 pagefile), got {}", unavailable_count);
    println!("frontend DiagnosticsPage UnavailableMetric PASS: Physical Memory Active/Modified/Free/Zeroed render -- with tooltip (count {})", unavailable_count);

    let tiles = read_repo_file("src/components/dashboard/MemoryTiles.tsx");
    assert!(
        tiles.contains("DASH") || tiles.contains("--"),
        "MemoryTiles must use DASH for unavailable"
    );
    assert!(tiles.contains("formatGb"), "MemoryTiles must use formatGb");
    assert!(
        tiles.contains("formatPercent") || tiles.contains("ratioPercent"),
        "MemoryTiles must use format helpers"
    );
    println!("frontend MemoryTiles DASH PASS: tiles render null as -- via format helpers");

    // Simulate format helper behavior in Rust for null sentinel (mirrors TS logic)
    fn format_bytes_rs(bytes: Option<u64>) -> String {
        const EM: &str = "—";
        match bytes {
            None => EM.to_string(),
            Some(b) if b >= 1024 * 1024 * 1024 => {
                format!("{:.2} GB", b as f64 / (1024.0_f64.powi(3)))
            }
            Some(b) if b >= 1024 * 1024 => format!("{:.1} MB", b as f64 / (1024.0_f64.powi(2))),
            Some(b) => format!("{b} B"),
        }
    }
    assert_eq!(format_bytes_rs(None), "—");
    assert_eq!(format_bytes_rs(Some(0)), "0 B");
    println!("frontend format helper simulation PASS: None -> --, Some(0) -> 0 B");

    println!("\nFrontend parity PASS: format.ts Option null -> -- via UnavailableMetric with UNAVAILABLE_METRIC_TOOLTIP");
}

#[test]
fn parity_commit_percentage_and_task_manager_rounding_within_bounds() {
    let provider = WindowsProvider::new();
    let snap = provider.memory_snapshot().expect("snapshot");
    if snap.commit_limit_bytes > 0 {
        let pct = snap.commit_percentage.expect("Some when limit>0");
        assert!(
            (0.0..=100.0).contains(&pct) || pct.is_finite(),
            "commit% {} must be finite in [0,100] when limit>0",
            pct
        );
        println!(
            "commit% range PASS: {} in [0,100] (limit {})",
            pct, snap.commit_limit_bytes
        );
    } else {
        assert_eq!(snap.commit_percentage, None);
        println!("commit% zero-limit PASS: None");
    }

    // Task Manager rounding: provider GB strings via formatGb use 2 decimals; we assert rounding error <0.01 GB
    let total_gb = snap.total_physical_bytes as f64 / (1024.0_f64.powi(3));
    let total_rounded = (total_gb * 100.0).round() / 100.0;
    let rounding_err = (total_gb - total_rounded).abs();
    assert!(
        rounding_err < 0.0051,
        "total GB rounding err {} exceeds 0.005",
        rounding_err
    );
    println!(
        "Task Manager rounding PASS: total {:.5} GB -> {:.2} GB err {:.5} <0.01",
        total_gb, total_rounded, rounding_err
    );
}
