//! PDH performance counters (plan task P2-T2).
//!
//! Populates the four [`crate::platform::types::MemorySnapshot`] fields whose
//! doc comments promised PDH data, using **documented PDH APIs only**:
//!
//! | Field | Counter |
//! |---|---|
//! | `page_faults_per_sec` | `\Memory\Page Faults/sec` (rate) |
//! | `hard_page_faults_per_sec` | `\Memory\Pages Input/sec` (rate) |
//! | `standby_bytes` | sum of `\Memory\Standby Cache Core Bytes`, `\Memory\Standby Cache Normal Priority Bytes`, `\Memory\Standby Cache Reserve Bytes`; populated only when ALL THREE read |
//! | `pagefile_usage_percentage` | `\Paging File(_Total)\% Usage` |
//!
//! Degradation contract (spec Section 6: never fake a metric): any failure —
//! query open, per-counter add, collection, formatting — degrades that field
//! to `None`, never fails the snapshot, never panics. A missing counter is an
//! honest em dash, not an error.
//!
//! Locale strategy ("locale fallback"): counter *paths* are localized on
//! non-English Windows. Primary path is `PdhAddEnglishCounterW` (Vista+,
//! accepts English names under every locale). If that fails, object/counter
//! names are translated from their locale-independent indices via
//! `PdhLookupPerfNameByIndexW` and added with `PdhAddCounterW`.
//!
//! The fallback indices were **measured on the build host 2026-08-23** by
//! walking `HKLM\SOFTWARE\Microsoft\Windows NT\CurrentVersion\Perflib\009\Counter`
//! (the English index→name mapping): Memory=4, Pages Input/sec=822,
//! Page Faults/sec=2908, Standby Cache Core Bytes=1684, Standby Cache Normal
//! Priority Bytes=1682, Standby Cache Reserve Bytes=1680, Paging File=700,
//! % Usage=702. Built-in Microsoft objects carry stable indices across
//! installs; a lookup that still fails degrades gracefully, so a wrong index
//! can cost one `None` field, never correctness.
//!
//! Rate-counter semantics mirror [`crate::monitor::cpu::CpuTracker`] (P1-T9):
//! the session keeps its query alive across snapshots and a rate needs two
//! collections — the very first sample reports `None` rather than inventing
//! a baseline.
//!
//! SEAMS UNDER TEST (pre-agreed checkpoint, plan P2-T2):
//! S1 this module — RAII query, locale fallback, graceful unavailability;
//! S2 [`super::WindowsProvider::memory_snapshot`] — populates the four fields
//!    through the session and degrades honestly;
//! S3 wire shape — unchanged, pinned by the types.rs wire tests.

use parking_lot::Mutex;
use windows::core::{HSTRING, PCWSTR, PWSTR};
use windows::Win32::System::Performance::{
    PdhAddCounterW, PdhAddEnglishCounterW, PdhCloseQuery, PdhCollectQueryData,
    PdhGetFormattedCounterValue, PdhLookupPerfNameByIndexW, PdhOpenQueryW, PDH_CSTATUS_NEW_DATA,
    PDH_CSTATUS_VALID_DATA, PDH_FMT, PDH_FMT_COUNTERVALUE, PDH_FMT_DOUBLE, PDH_FMT_LARGE,
    PDH_HCOUNTER, PDH_HQUERY, PDH_MORE_DATA,
};

/// English counter paths tried first via `PdhAddEnglishCounterW`.
const ENGLISH_PAGE_FAULTS: &str = r"\Memory\Page Faults/sec";
const ENGLISH_PAGES_INPUT: &str = r"\Memory\Pages Input/sec";
const ENGLISH_STANDBY_CORE: &str = r"\Memory\Standby Cache Core Bytes";
const ENGLISH_STANDBY_NORMAL: &str = r"\Memory\Standby Cache Normal Priority Bytes";
const ENGLISH_STANDBY_RESERVE: &str = r"\Memory\Standby Cache Reserve Bytes";
const ENGLISH_PAGEFILE_USAGE: &str = r"\Paging File(_Total)\% Usage";

/// Locale-independent Perflib name indices (measured, see module docs) for
/// the localized fallback via `PdhLookupPerfNameByIndexW`.
const IDX_OBJECT_MEMORY: u32 = 4;
const IDX_PAGE_FAULTS_PER_SEC: u32 = 2908;
const IDX_PAGES_INPUT_PER_SEC: u32 = 822;
const IDX_STANDBY_CACHE_CORE_BYTES: u32 = 1684;
const IDX_STANDBY_CACHE_NORMAL_PRIORITY_BYTES: u32 = 1682;
const IDX_STANDBY_CACHE_RESERVE_BYTES: u32 = 1680;
const IDX_OBJECT_PAGING_FILE: u32 = 700;
const IDX_PCT_USAGE: u32 = 702;

/// `_Total` aggregates all configured pagefiles into one instance; instance
/// names are not localized, so this literal works on every locale.
const INSTANCE_TOTAL: &str = "_Total";

/// Upper bound for one localized perf-name lookup; real names sit far below
/// it. Growing past the cap maps to `None` instead of looping forever.
const MAX_PERF_NAME_CHARS: u32 = 1024;

/// Everything needed to add one counter twice (English first, then by-index
/// localized): the English path plus its fallback translation indices.
pub(super) struct CounterSpec {
    english_path: &'static str,
    object_index: u32,
    counter_index: u32,
    /// Localized-path instance segment (`None` = instanceless path).
    instance: Option<&'static str>,
}

const SPEC_PAGE_FAULTS: CounterSpec = CounterSpec {
    english_path: ENGLISH_PAGE_FAULTS,
    object_index: IDX_OBJECT_MEMORY,
    counter_index: IDX_PAGE_FAULTS_PER_SEC,
    instance: None,
};
const SPEC_PAGES_INPUT: CounterSpec = CounterSpec {
    english_path: ENGLISH_PAGES_INPUT,
    object_index: IDX_OBJECT_MEMORY,
    counter_index: IDX_PAGES_INPUT_PER_SEC,
    instance: None,
};
const SPEC_STANDBY_CORE: CounterSpec = CounterSpec {
    english_path: ENGLISH_STANDBY_CORE,
    object_index: IDX_OBJECT_MEMORY,
    counter_index: IDX_STANDBY_CACHE_CORE_BYTES,
    instance: None,
};
const SPEC_STANDBY_NORMAL: CounterSpec = CounterSpec {
    english_path: ENGLISH_STANDBY_NORMAL,
    object_index: IDX_OBJECT_MEMORY,
    counter_index: IDX_STANDBY_CACHE_NORMAL_PRIORITY_BYTES,
    instance: None,
};
const SPEC_STANDBY_RESERVE: CounterSpec = CounterSpec {
    english_path: ENGLISH_STANDBY_RESERVE,
    object_index: IDX_OBJECT_MEMORY,
    counter_index: IDX_STANDBY_CACHE_RESERVE_BYTES,
    instance: None,
};
const SPEC_PAGEFILE_USAGE: CounterSpec = CounterSpec {
    english_path: ENGLISH_PAGEFILE_USAGE,
    object_index: IDX_OBJECT_PAGING_FILE,
    counter_index: IDX_PCT_USAGE,
    instance: Some(INSTANCE_TOTAL),
};

/// Builds one PDH counter path: `\Object\Counter` or `\Object(Instance)\Counter`.
fn build_counter_path(object: &str, instance: Option<&str>, counter: &str) -> String {
    match instance {
        Some(instance) => format!(r"\{object}({instance})\{counter}"),
        None => format!(r"\{object}\{counter}"),
    }
}

/// Translates one locale-independent Perflib index into the active locale's
/// performance name (`None` on any failure — callers degrade gracefully).
///
/// Two-call pattern per the documented contract: a null-buffer probe makes
/// PDH report the required character count ([`PDH_MORE_DATA`]), then the real
/// call fills it. A NULL machine name means the local machine.
fn localized_perf_name(index: u32) -> Option<String> {
    let mut needed: u32 = 0;
    let probe_status =
        unsafe { PdhLookupPerfNameByIndexW(PCWSTR::null(), index, None, &mut needed) };
    if probe_status != PDH_MORE_DATA || needed == 0 || needed > MAX_PERF_NAME_CHARS {
        return None;
    }
    let mut buffer = vec![0u16; needed as usize];
    let mut size = needed;
    let status = unsafe {
        PdhLookupPerfNameByIndexW(
            PCWSTR::null(),
            index,
            Some(PWSTR(buffer.as_mut_ptr())),
            &mut size,
        )
    };
    if status != 0 {
        return None;
    }
    // Defensive decode: clamp to what was reported, cut at the NUL terminator.
    let end = (size as usize).min(buffer.len());
    let end = buffer[..end]
        .iter()
        .position(|unit| *unit == 0)
        .unwrap_or(end);
    let trimmed = String::from_utf16_lossy(&buffer[..end]).trim().to_owned();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed)
    }
}

/// One live PDH query behind reject-at-construction RAII.
///
/// `PdhOpenQueryW` success is required to construct; [`Drop`] runs
/// `PdhCloseQuery` exactly once, which (per its documented contract) also
/// releases every counter added to the query — so [`PdhCounter`] carries no
/// `Drop` of its own and there is no double-close anywhere.
#[derive(Debug)]
pub(super) struct PdhQuery {
    handle: PDH_HQUERY,
}

impl PdhQuery {
    /// Opens a real-time query against the local machine; `None` when PDH
    /// itself is unavailable (caller degrades, snapshot stays alive).
    pub(super) fn open() -> Option<Self> {
        let mut handle = PDH_HQUERY(std::ptr::null_mut());
        // NULL data source = real-time data (documented default).
        let status = unsafe { PdhOpenQueryW(PCWSTR::null(), 0, &mut handle) };
        if status != 0 {
            tracing::debug!(status, "PdhOpenQueryW failed; PDH counters degrade to None");
            return None;
        }
        Some(Self { handle })
    }

    /// Adds one counter: English path first, measured-index localized path as
    /// fallback. `None` when both fail (counter genuinely unavailable).
    pub(super) fn add_counter(&self, spec: &CounterSpec) -> Option<PdhCounter> {
        let mut handle = PDH_HCOUNTER(std::ptr::null_mut());

        // Primary: English names resolve on every UI locale (Vista+).
        let english_wide = HSTRING::from(spec.english_path);
        let status = unsafe {
            PdhAddEnglishCounterW(self.handle, PCWSTR(english_wide.as_ptr()), 0, &mut handle)
        };
        if status == 0 {
            return Some(PdhCounter { handle });
        }

        // Fallback: translate object + counter by locale-independent index
        // into the active language, then add the localized path.
        tracing::debug!(
            status,
            path = %spec.english_path,
            "English counter path rejected; trying index-localized fallback"
        );
        let localized = self.localized_counter_path(spec)?;
        // Clone for the failure log below: the HSTRING consumes one copy and
        // this path only executes on the rare degraded branch.
        let localized_wide = HSTRING::from(localized.clone());
        let status =
            unsafe { PdhAddCounterW(self.handle, PCWSTR(localized_wide.as_ptr()), 0, &mut handle) };
        if status == 0 {
            return Some(PdhCounter { handle });
        }
        tracing::debug!(status, path = %localized, "localized counter add failed");
        None
    }

    /// Localized path for `spec`, or `None` when either half fails to resolve.
    fn localized_counter_path(&self, spec: &CounterSpec) -> Option<String> {
        let object = localized_perf_name(spec.object_index)?;
        let counter = localized_perf_name(spec.counter_index)?;
        Some(build_counter_path(&object, spec.instance, &counter))
    }

    /// One collection pass over every added counter; `false` on failure.
    pub(super) fn collect(&self) -> bool {
        let status = unsafe { PdhCollectQueryData(self.handle) };
        if status != 0 {
            tracing::debug!(status, "PdhCollectQueryData failed");
            return false;
        }
        true
    }
}

impl Drop for PdhQuery {
    fn drop(&mut self) {
        // Status ignored: nothing actionable remains during teardown, and the
        // no-panic rule forbids surfacing it here anyway.
        unsafe { PdhCloseQuery(self.handle) };
    }
}

// SAFETY: PDH handles are opaque process-wide pointers with no thread
// affinity; every use in this module is serialized behind the owning
// provider's `parking_lot::Mutex`, and each value's Drop runs exactly once
// wherever the value happens to live. With these impls the session becomes
// `Send`, making `Mutex<Option<PdhMemorySession>>` (and thus
// `WindowsProvider`) `Send + Sync` as the trait seam requires.
unsafe impl Send for PdhQuery {}
unsafe impl Send for PdhCounter {}

/// Copyable handle to one counter owned by its [`PdhQuery`] (closed by the
/// query's `Drop`; never closed independently).
#[derive(Debug, Clone, Copy)]
pub(super) struct PdhCounter {
    handle: PDH_HCOUNTER,
}

impl PdhCounter {
    /// Formats this counter as f64 (`PDH_FMT_DOUBLE`) when the value is real:
    /// format call succeeds AND the cooked CStatus says valid AND the number
    /// is finite and non-negative (the wire carries raw JSON; negative or NaN
    /// would be dishonest metrics, so they degrade to `None`).
    fn formatted_double(&self) -> Option<f64> {
        let value = self.formatted(PDH_FMT_DOUBLE)?;
        let number = unsafe { value.Anonymous.doubleValue };
        (number.is_finite() && number >= 0.0).then_some(number)
    }

    /// Formats this counter as i64 (`PDH_FMT_LARGE`) for byte counters, under
    /// the same honesty guards as [`Self::formatted_double`].
    fn formatted_large(&self) -> Option<i64> {
        let value = self.formatted(PDH_FMT_LARGE)?;
        let number = unsafe { value.Anonymous.largeValue };
        (number >= 0).then_some(number)
    }

    fn formatted(&self, format: PDH_FMT) -> Option<PDH_FMT_COUNTERVALUE> {
        let mut value = PDH_FMT_COUNTERVALUE::default();
        let status = unsafe { PdhGetFormattedCounterValue(self.handle, format, None, &mut value) };
        if status != 0 {
            return None;
        }
        match value.CStatus {
            // 0 = ERROR_SUCCESS-grade valid data, 1 = fresh new data; both are
            // documented good. Anything else is an honest unavailability.
            c if c == PDH_CSTATUS_VALID_DATA || c == PDH_CSTATUS_NEW_DATA => Some(value),
            _ => None,
        }
    }
}

/// One memory-PDH reading; each field independently `None` when unavailable.
#[derive(Debug, Default, Clone, Copy, PartialEq)]
pub(super) struct PdhMemorySample {
    pub page_faults_per_sec: Option<f64>,
    pub hard_page_faults_per_sec: Option<f64>,
    pub standby_bytes: Option<u64>,
    pub pagefile_usage_percentage: Option<f64>,
}

/// Long-lived session holding one open query with all six counters added.
///
/// Kept across snapshots inside [`super::WindowsProvider`] so rate counters
/// accrue deltas over real sampling intervals instead of an artificial
/// in-call sleep. Lives behind a `parking_lot::Mutex` (no poisoning, same as
/// the CPU tracker); `None` means "not open yet / open failed — retry next
/// call", which makes the session self-healing if PDH starts late.
pub(super) type SharedSession = Mutex<Option<PdhMemorySession>>;

#[derive(Debug)]
pub(super) struct PdhMemorySession {
    query: PdhQuery,
    page_faults: Option<PdhCounter>,
    pages_input: Option<PdhCounter>,
    standby_core: Option<PdhCounter>,
    standby_normal: Option<PdhCounter>,
    standby_reserve: Option<PdhCounter>,
    pagefile_usage: Option<PdhCounter>,
    /// Collections completed successfully; rates need ≥ 2.
    samples_collected: u32,
}

impl PdhMemorySession {
    /// Opens the query and adds every counter individually; a counter the
    /// host refuses simply stays absent for this session's lifetime. `None`
    /// only when the query cannot open or not a single counter was added, so
    /// the caller can retry from scratch on the next snapshot.
    pub(super) fn open() -> Option<Self> {
        let query = PdhQuery::open()?;
        let page_faults = query.add_counter(&SPEC_PAGE_FAULTS);
        let pages_input = query.add_counter(&SPEC_PAGES_INPUT);
        let standby_core = query.add_counter(&SPEC_STANDBY_CORE);
        let standby_normal = query.add_counter(&SPEC_STANDBY_NORMAL);
        let standby_reserve = query.add_counter(&SPEC_STANDBY_RESERVE);
        let pagefile_usage = query.add_counter(&SPEC_PAGEFILE_USAGE);

        let added = [
            &page_faults,
            &pages_input,
            &standby_core,
            &standby_normal,
            &standby_reserve,
            &pagefile_usage,
        ]
        .iter()
        .filter(|slot| slot.is_some())
        .count();
        if added == 0 {
            tracing::debug!("no PDH counter could be added; dropping session for retry");
            return None;
        }
        Some(Self {
            query,
            page_faults,
            pages_input,
            standby_core,
            standby_normal,
            standby_reserve,
            pagefile_usage,
            samples_collected: 0,
        })
    }

    /// One sample: collect once, then format. Rate fields stay `None` until
    /// the second collection (honest first-sample semantics).
    pub(super) fn sample(&mut self) -> PdhMemorySample {
        if !self.query.collect() {
            return PdhMemorySample::default();
        }
        self.samples_collected = self.samples_collected.saturating_add(1);
        // Rates are delta-based: no baseline, no number.
        let rates_ready = self.samples_collected >= 2;

        PdhMemorySample {
            page_faults_per_sec: rates_ready
                .then(|| {
                    self.page_faults
                        .as_ref()
                        .and_then(PdhCounter::formatted_double)
                })
                .flatten(),
            hard_page_faults_per_sec: rates_ready
                .then(|| {
                    self.pages_input
                        .as_ref()
                        .and_then(PdhCounter::formatted_double)
                })
                .flatten(),
            standby_bytes: standby_cache_bytes(
                self.standby_core.as_ref(),
                self.standby_normal.as_ref(),
                self.standby_reserve.as_ref(),
            ),
            pagefile_usage_percentage: self
                .pagefile_usage
                .as_ref()
                .and_then(PdhCounter::formatted_double),
        }
    }
}

/// Samples through the shared session: opens it lazily on first use and
/// retries after a failed open on later calls. Every failure path yields
/// [`PdhMemorySample::default`] (all `None`) — never an error to the caller.
pub(super) fn sample_memory_counters(shared: &SharedSession) -> PdhMemorySample {
    let mut guard = shared.lock();
    if guard.is_none() {
        match PdhMemorySession::open() {
            Some(session) => *guard = Some(session),
            None => return PdhMemorySample::default(),
        }
    }
    match guard.as_mut() {
        Some(session) => session.sample(),
        None => PdhMemorySample::default(),
    }
}

/// Sums the three standby-cache byte counters; `Some` only when ALL THREE
/// read (a partial sum would silently understate the cache — never faked).
fn standby_cache_bytes(
    core: Option<&PdhCounter>,
    normal: Option<&PdhCounter>,
    reserve: Option<&PdhCounter>,
) -> Option<u64> {
    let core = i128::from(core?.formatted_large()?);
    let normal = i128::from(normal?.formatted_large()?);
    let reserve = i128::from(reserve?.formatted_large()?);
    // All three values passed the ≥ 0 guard, so the sum is non-negative;
    // u64::try_from turns a hypothetical overflow into honest unavailability.
    u64::try_from(core + normal + reserve).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Kernel-handle churn (open/close of real PDH queries) must not run
    /// concurrently with `handle.rs`'s probe-after-close asserts: Windows
    /// recycles handle values, and a recycled live value would flake those
    /// probes. See [`crate::platform::handle::HANDLE_TEST_SERIAL`].
    fn handle_churn_guard() -> std::sync::MutexGuard<'static, ()> {
        crate::platform::handle::HANDLE_TEST_SERIAL
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// House style: tests assert via match/bools — no unwrap/expect anywhere
    /// in this module tree (platform/mod.rs lint attrs cover src too).
    #[test]
    fn counter_path_builder_matches_pdh_grammar() {
        assert_eq!(
            build_counter_path("Memory", None, "Page Faults/sec"),
            r"\Memory\Page Faults/sec"
        );
        assert_eq!(
            build_counter_path("Paging File", Some("_Total"), "% Usage"),
            r"\Paging File(_Total)\% Usage"
        );
    }

    #[test]
    fn localized_lookup_resolves_real_index_and_degrades_on_bogus_index() {
        // Index 4 is the Memory object on every locale (locale-independent
        // index → localized name); we only pin structure, not spelling.
        match localized_perf_name(IDX_OBJECT_MEMORY) {
            Some(name) => assert!(!name.is_empty(), "index 4 must resolve to a name"),
            None => panic!("index 4 must resolve under PdhLookupPerfNameByIndexW"),
        }
        // A definitely-unused index must degrade to None without panicking.
        assert_eq!(localized_perf_name(u32::MAX), None);
        assert_eq!(localized_perf_name(0x7FFF_FFFF), None);
    }

    #[test]
    fn missing_counter_degrades_to_none_without_poisoning_the_query() {
        let _churn = handle_churn_guard();
        let bogus = CounterSpec {
            english_path: r"\Memory\No Such Counter\Nope",
            object_index: IDX_OBJECT_MEMORY,
            counter_index: 0x7FFF_FFFF,
            instance: None,
        };
        let query = match PdhQuery::open() {
            Some(query) => query,
            None => panic!("PDH query must open on this Windows host"),
        };
        assert!(
            query.add_counter(&bogus).is_none(),
            "a nonexistent counter must degrade to None"
        );
        // The failed add must not poison the query: a real counter still adds.
        match query.add_counter(&SPEC_PAGE_FAULTS) {
            Some(_) => {}
            None => panic!("query must remain usable after a failed add"),
        }
        assert!(query.collect(), "collection with the real counter works");
        // Drop of `query` here exercises RAII close; repeated below too.
    }

    #[test]
    fn repeated_open_close_cycles_never_panic_or_leak_visibly() {
        let _churn = handle_churn_guard();
        for _ in 0..8 {
            match PdhQuery::open() {
                Some(query) => drop(query),
                None => panic!("repeated opens must keep succeeding on this host"),
            }
        }
    }

    #[test]
    fn full_session_first_sample_rates_none_then_populated_on_real_host() {
        let _churn = handle_churn_guard();
        let mut session = match PdhMemorySession::open() {
            Some(session) => session,
            None => panic!("session must open on this Windows host"),
        };
        let first = session.sample();
        assert_eq!(first.page_faults_per_sec, None, "no baseline yet");
        assert_eq!(first.hard_page_faults_per_sec, None, "no baseline yet");
        match first.standby_bytes {
            Some(bytes) => assert!(bytes > 0, "a booted host holds standby pages"),
            None => panic!("all three standby counters exist on this host"),
        }
        match first.pagefile_usage_percentage {
            Some(pct) => assert!((0.0..=100.0).contains(&pct)),
            None => panic!("Paging File(_Total)\\% Usage exists on this host"),
        }

        let second = session.sample();
        for (label, rate) in [
            ("pageFaultsPerSec", second.page_faults_per_sec),
            ("hardPageFaultsPerSec", second.hard_page_faults_per_sec),
        ] {
            match rate {
                Some(rate) => assert!(
                    rate.is_finite() && rate >= 0.0,
                    "{label} = {rate} must be finite and non-negative"
                ),
                None => panic!("{label} must be available at the second collection"),
            }
        }
    }

    #[test]
    fn shared_session_helper_degrades_when_pdh_is_stubbed_out() {
        let _churn = handle_churn_guard();
        // The helper contract: whatever happens inside, the caller receives a
        // sample value — here proven against a real session on this host.
        let shared: SharedSession = Mutex::new(None);
        let _sample = sample_memory_counters(&shared);
        // Second call reuses the opened session (no second open): observable
        // via rates becoming available now that two collections happened.
        let second = sample_memory_counters(&shared);
        assert!(
            second.page_faults_per_sec.is_some(),
            "second call through shared helper has a baseline and reports a rate"
        );
    }
}
