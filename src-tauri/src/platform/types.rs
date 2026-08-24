//! Snapshot data types crossing the platform seam (spec Sections 2, 4, 6, 7).
//!
//! Wire contract, mirrored 1:1 by `src/lib/types.ts` and asserted by tests:
//!
//! * Every struct derives `Serialize` + `Deserialize` with
//!   `rename_all = "camelCase"`, so MockProvider fixtures (P1-T7) round-trip.
//!   `Option<T>` serializes as JSON `null` and renders in the UI as `—`
//!   (spec Section 6: never fake, estimate, or interpolate a metric).
//! * Timestamp convention: ALL times are Unix epoch **milliseconds** held as
//!   `u64` (e.g. `start_time_ms`). No other time representation appears here.
//! * No `windows-rs` types may appear in this module — plain primitives only.

use serde::{Deserialize, Serialize};

use crate::platform::error::ProviderError;

/// Static host description (spec Section 2 detection list). Never changes
/// while the app runs; providers may cache it freely.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SystemInfo {
    /// Windows version string, e.g. `"10.0.26200"` (major.minor.build).
    pub windows_version: String,
    /// OS build number, e.g. `26200`.
    pub build_number: u32,
    /// OS architecture, e.g. `"x86_64"` or `"arm64"`.
    pub architecture: String,
    /// Total physical RAM in bytes.
    pub total_ram_bytes: u64,
    /// CPU model name as reported by the platform, e.g. `"Intel Core Ultra 7"`.
    pub cpu_model: String,
    /// Logical core count (hyper-threads included).
    pub logical_cores: u32,
    /// Configured pagefiles. Empty means system-managed defaults only.
    pub pagefiles: Vec<PagefileInfo>,
    /// Whether the current process runs elevated (administrator token).
    pub elevated: bool,
}

/// One pagefile entry of the [`SystemInfo`] configuration.
///
/// Registry-declared sizes are absent (`None`) for system-managed pagefiles;
/// that absence is honest data, not an error.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PagefileInfo {
    /// Path as configured, e.g. `"C:\\pagefile.sys"` or `"?:\\pagefile.sys"`
    /// when Windows places it automatically.
    pub path: String,
    /// Configured initial size in MiB; `None` = system-managed.
    pub min_size_mb: Option<u64>,
    /// Configured maximum size in MiB; `None` = system-managed.
    pub max_size_mb: Option<u64>,
}

/// System-wide memory metrics (spec Section 6), one sample in time.
///
/// Fields backed unconditionally by documented APIs (`GlobalMemoryStatusEx`)
/// are plain numbers; every metric that can genuinely be unavailable is
/// `Option`. Since P2-T2 the PDH-backed fields (standby, pagefile %, fault
/// rates) populate when their counters read; Active/Modified/Zeroed remain
/// `None` permanently — no documented source exists (spec Section 6).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MemorySnapshot {
    /// Total physical memory in bytes.
    pub total_physical_bytes: u64,
    /// Total minus available physical bytes.
    pub used_physical_bytes: u64,
    /// Physical bytes currently available to processes (free + standby).
    pub available_physical_bytes: u64,
    /// Physical bytes on the free/zeroed lists only (strictly ≤ available).
    ///
    /// `None` by design (P1-T5): no documented Win32 API separates the
    /// free/zeroed lists from standby — RAMMap-grade list data requires
    /// `NtQuerySystemInformation(SystemMemoryListInformation)`, which is
    /// undocumented and forbidden (spec Section 6). An honest em dash beats
    /// a fake number.
    pub free_physical_bytes: Option<u64>,
    /// Active (in-use by processes/kernel) bytes; no documented source —
    /// no PDH counter exposes it either (checked P2-T2), `None` permanently.
    pub active_bytes: Option<u64>,
    /// Standby cache bytes; sum of the three PDH
    /// `Memory\Standby Cache * Bytes` counters since P2-T2, `None` when any
    /// of them is unavailable.
    pub standby_bytes: Option<u64>,
    /// Modified page-list bytes; no documented source — no PDH counter
    /// exposes it either (checked P2-T2), `None` permanently.
    pub modified_bytes: Option<u64>,
    /// Zeroed page-list bytes; no documented source — no PDH counter
    /// exposes it either (checked P2-T2), `None` permanently.
    pub zeroed_bytes: Option<u64>,
    /// Current commit charge in bytes.
    pub commit_usage_bytes: u64,
    /// Commit limit in bytes (RAM + all pagefiles).
    pub commit_limit_bytes: u64,
    /// Commit usage / commit limit, percent with fraction (0.0–100.0+).
    ///
    /// `None` when the commit limit is zero (degenerate host state): the
    /// ratio is undefined there and must not be fabricated as `0.0`.
    pub commit_percentage: Option<f64>,
    /// Paging File `% Usage` counter; PDH since P2-T2, `None` when the
    /// counter is unavailable.
    pub pagefile_usage_percentage: Option<f64>,
    /// Kernel paged pool bytes (`GetPerformanceInfo`).
    pub paged_pool_bytes: Option<u64>,
    /// Kernel nonpaged pool bytes (`GetPerformanceInfo`).
    pub nonpaged_pool_bytes: Option<u64>,
    /// System cache resident bytes (`GetPerformanceInfo`).
    pub system_cache_bytes: Option<u64>,
    /// `Memory\Page Faults/sec`; PDH since P2-T2, `None` before the first
    /// baseline sample or when the counter is unavailable.
    pub page_faults_per_sec: Option<f64>,
    /// `Memory\Pages Input/sec` (hard faults); PDH since P2-T2, `None`
    /// before the first baseline sample or when the counter is unavailable.
    pub hard_page_faults_per_sec: Option<f64>,
}

/// One process row from enumeration (spec Section 7).
///
/// On access-denied the row degrades gracefully to `name`, `pid` and
/// `access_denied: true` (plan P1-T6); every other field stays `None`.
/// CPU is a delta-based value (spec Section 7): the first sample of a newly
/// seen PID has no baseline and is `None`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProcessSnapshot {
    /// Process identifier.
    pub pid: u32,
    /// Image name without path, e.g. `"explorer.exe"`.
    pub name: String,
    /// True when the OS refused metric access for this row.
    pub access_denied: bool,
    /// Full executable path; requires query access to resolve.
    pub executable_path: Option<String>,
    /// Delta-based CPU percent across all cores, 0.0–100.0 per core basis.
    pub cpu_percent: Option<f64>,
    /// Current working set in bytes.
    pub working_set_bytes: Option<u64>,
    /// Private (unique to this process) committed bytes.
    pub private_bytes: Option<u64>,
    /// Total commit charge attributable to the process in bytes.
    pub commit_bytes: Option<u64>,
    /// Peak working set in bytes.
    pub peak_working_set_bytes: Option<u64>,
    /// Process paged pool bytes (`GetProcessMemoryInfo`).
    pub paged_pool_bytes: Option<u64>,
    /// Process nonpaged pool bytes (`GetProcessMemoryInfo`).
    pub nonpaged_pool_bytes: Option<u64>,
    /// Cumulative page-fault count since process start.
    pub page_fault_count: Option<u64>,
    /// Live thread count.
    pub thread_count: Option<u32>,
    /// Open handle count.
    pub handle_count: Option<u32>,
    /// Process start time, Unix epoch milliseconds (module timestamp rule).
    pub start_time_ms: Option<u64>,
}

/// One reading of THIS process (SefiRAM itself) for the self-monitoring
/// panel (plan P6-T2, spec Section 24 budget block).
///
/// Plain data only, same honesty rules as every snapshot type: a field with
/// no readable documented source is `None` (rendered as `—`), never zero.
/// The consumer (`monitor/self_monitor.rs`) turns consecutive readings into
/// CPU deltas; this type carries exactly what one OS read yields.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SelfProcessReading {
    /// This process's identifier (`std::process::id()`); always known.
    pub pid: u32,
    /// Logical core count from the same source enumeration uses
    /// (`GetNativeSystemInfo`) — the CPU-percent denominator.
    pub logical_cores: u32,
    /// Own working set in bytes (`GetProcessMemoryInfo` on the
    /// `GetCurrentProcess` pseudo-handle); `None` when the read failed.
    pub working_set_bytes: Option<u64>,
    /// Process start time, Unix epoch milliseconds (module timestamp rule).
    pub start_time_ms: Option<u64>,
    /// Cumulative kernel-mode CPU time in 100-ns units (`GetProcessTimes`).
    pub kernel_100ns: Option<u64>,
    /// Cumulative user-mode CPU time in 100-ns units (`GetProcessTimes`).
    pub user_100ns: Option<u64>,
}

/// Detail-view payload (plan P1-T1): a full [`ProcessSnapshot`] flattened into
/// the same JSON object plus lazily resolved fields (spec Sections 5 and 18).
/// Publisher/authenticode resolution never runs during enumeration.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProcessDetail {
    /// The base snapshot fields, serialized flat into this same JSON object.
    #[serde(flatten)]
    pub snapshot: ProcessSnapshot,
    /// Signing publisher string; lazy, cached permanently per path.
    pub publisher: Option<String>,
    /// Authenticode verdict; lazy (`WinVerifyTrust`, spec Section 5).
    /// `None` = not yet resolved or unverifiable on this build.
    pub signature_verified: Option<bool>,
}

/// Result of one working-set trim attempt (plan P3-T2 shape:
/// `{ pre_ws, post_ws, error }`).
///
/// Access-denied and process-gone are normal outcomes recorded in
/// [`TrimOutcome::error`], not failed calls — the `Result` wrapper is reserved
/// for unexpected provider failures.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TrimOutcome {
    /// Working set in bytes immediately before the trim.
    pub pre_working_set_bytes: u64,
    /// Working set in bytes after the trim; `None` when the trim did not run.
    pub post_working_set_bytes: Option<u64>,
    /// Why post-measurement is missing, e.g. access denied / process gone.
    pub error: Option<ProviderError>,
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Wire-format seam check: camelCase keys, `null` for unavailable metrics
    /// — the exact contract `src/lib/types.ts` mirrors under strict mode.
    #[test]
    fn memory_snapshot_wire_format_is_camel_case_with_nulls() -> Result<(), serde_json::Error> {
        let snap = MemorySnapshot {
            total_physical_bytes: 17_179_869_184,
            used_physical_bytes: 8_589_934_592,
            available_physical_bytes: 8_589_934_592,
            free_physical_bytes: None,
            active_bytes: None,
            standby_bytes: None,
            modified_bytes: None,
            zeroed_bytes: None,
            commit_usage_bytes: 12_884_901_888,
            commit_limit_bytes: 25_769_803_776,
            commit_percentage: Some(50.0),
            pagefile_usage_percentage: None,
            paged_pool_bytes: Some(1_048_576),
            nonpaged_pool_bytes: Some(524_288),
            system_cache_bytes: Some(2_147_483_648),
            page_faults_per_sec: None,
            hard_page_faults_per_sec: None,
        };
        let json = serde_json::to_string(&snap)?;
        assert!(json.contains("\"totalPhysicalBytes\":"));
        assert!(json.contains("\"commitPercentage\":50.0"));
        assert!(json.contains("\"freePhysicalBytes\":null"));
        assert!(json.contains("\"standbyBytes\":null"));
        assert!(json.contains("\"hardPageFaultsPerSec\":null"));
        Ok(())
    }

    /// Error wire format: bare camelCase strings for unit variants, one-key
    /// object carrying the raw Win32 code for `Os`.
    #[test]
    fn provider_error_wire_format_matches_ts_mirror() -> Result<(), serde_json::Error> {
        assert_eq!(
            serde_json::to_string(&ProviderError::AccessDenied)?,
            "\"accessDenied\""
        );
        assert_eq!(
            serde_json::to_string(&ProviderError::CounterUnavailable)?,
            "\"counterUnavailable\""
        );
        assert_eq!(
            serde_json::to_string(&ProviderError::Os(87))?,
            "{\"os\":87}"
        );
        Ok(())
    }

    /// Round-trip through JSON must preserve everything — including the
    /// flattened detail fields — because MockProvider loads its fixtures
    /// through exactly this path (P1-T7).
    #[test]
    fn process_detail_round_trips_with_flattened_snapshot() -> Result<(), serde_json::Error> {
        let detail = ProcessDetail {
            snapshot: ProcessSnapshot {
                pid: 4242,
                name: "sefi.exe".into(),
                access_denied: false,
                executable_path: Some("C:\\apps\\sefi.exe".into()),
                cpu_percent: Some(1.5),
                working_set_bytes: Some(4096),
                private_bytes: Some(2048),
                commit_bytes: Some(3072),
                peak_working_set_bytes: Some(8192),
                paged_pool_bytes: Some(128),
                nonpaged_pool_bytes: Some(64),
                page_fault_count: Some(10),
                thread_count: Some(3),
                handle_count: Some(99),
                start_time_ms: Some(1_700_000_000_000),
            },
            publisher: Some("Contoso Ltd".into()),
            signature_verified: Some(true),
        };
        let json = serde_json::to_string(&detail)?;
        // Flatten: snapshot fields live beside publisher at the top level.
        assert!(json.contains("\"pid\":4242"));
        assert!(json.contains("\"startTimeMs\":1700000000000"));
        assert!(json.contains("\"publisher\":\"Contoso Ltd\""));
        let back: ProcessDetail = serde_json::from_str(&json)?;
        assert_eq!(back, detail);
        Ok(())
    }
}
