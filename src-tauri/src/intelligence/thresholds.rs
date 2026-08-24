//! Centralized threshold and tuning constants for `intelligence/` and `optimize/`.
//!
//! **Single-source rule (spec Section 8):** every tunable that influences
//! pressure classification, health scoring, growth detection, candidate ranking,
//! cooldowns, analyzer verdicts, history retention, or notification throttling
//! lives here as a named `pub const` with a documented rationale. No other file
//! in `src-tauri/src/intelligence/` or `src-tauri/src/optimize/` may introduce
//! a bare numeric literal for these purposes; they `use
//! crate::intelligence::thresholds::*` instead. This keeps the classifier
//! deterministic across builds and makes review a one-file diff.
//!
//! Rationale style: each constant documents **why the value was chosen**, not
//! just what it is. Where Microsoft's docs give guidance (e.g. working-set
//! trimming semantics, commit limit, hard-fault cost), the doc cites it.
//! Where the value is empirical, the doc names the observed signal and the
//! upgrade path (`sefi:`) when real telemetry would want to retune.
//!
//! Units are explicit in the name (`_MB`, `_BYTES`, `_SECS`, `_PER_SEC`,
//! `_RATIO`, `_PERCENT`). `f64` thresholds are fractions (0.0–1.0) unless the
//! name says `_PERCENT` (0.0–100.0) or `_PER_SEC`.
//!
//! No `windows` imports, no `unwrap`/`expect`, no I/O — pure data.

#![allow(
    clippy::doc_markdown,
    clippy::empty_line_after_doc_comments,
    clippy::assertions_on_constants
)]

// ── helpers ───────────────────────────────────────────────────────────────────

/// Bytes in one kibibyte — `1024`. Foundation for every `*_BYTES` derived
/// constant so byte math never repeats a literal.
///
/// Rationale: Windows page math (`GetPerformanceInfo::PageSize`, `MEMORYSTATUSEX`)
/// is byte-exact; having one helper prevents `1024 * 1024` copies drifting.
pub const BYTES_PER_KB: u64 = 1024;

/// Bytes in one mebibyte — `1024 * 1024`.
///
/// Rationale: all `*_MB` thresholds are human-tuned in MB; multiplying by this
/// is the single conversion point to the byte domain callers actually compare
/// against `MemorySnapshot` fields.
pub const BYTES_PER_MB: u64 = 1024 * 1024;

/// Bytes in one gibibyte — `1024 * 1024 * 1024`.
///
/// Rationale: fixtures and some history caps are sized in GiB; one helper
/// keeps them consistent with the MB constants above.
pub const BYTES_PER_GB: u64 = 1024 * 1024 * 1024;

// ── Memory pressure — available memory bands (absolute MB) ────────────────────
///
/// Pressure must never be inferred from a percentage alone (spec Section 8:
/// "A system using 90% RAM with low paging may be completely normal; 70%
/// with sustained paging is real pressure"). Absolute available MB is the
/// primary headroom signal: when the OS cannot keep at least this much
/// immediately satisfiable, even small allocations start to stall.
///
/// Thresholds double at each step (512 → 1024 → 2048 → 4096). That geometric
/// spacing mirrors how the Windows zeroed/standby balance shifts: dropping from
/// 4 GB to 2 GB is a mild squeeze; 1 GB to 512 MB crosses into single-file
/// cache pressure where `Pages Input/sec` reliably rises in testing.
///
/// These absolute values target the plan's canonical 8–32 GB range. On a 64 GB
/// workstation they are conservative (correct — better to under-flag than to
/// manufacture urgency when health is good, per spec Section 16).

/// Available memory ≤ this many MB → `CRITICAL` on the available-memory axis
/// alone.
///
/// Rationale: 512 MB is ~6% of an 8 GB system and <3% of 16 GB. Below this,
/// Task Manager's "Available" turns amber and responsiveness visibly degrades;
/// Windows starts trimming aggressively. Empirical: the `critical_8gb` fixture
/// (512 MB avail) is intended to classify `CRITICAL`.
pub const PRESSURE_AVAILABLE_MB_CRITICAL: u64 = 512;

/// Available memory ≤ this many MB → at least `HIGH` on the avail axis.
///
/// Rationale: 1 GB free on 16 GB (6%) already means the standby cache has
/// been squeezed. Sustained allocations above this routinely coincide with
/// `Pages Input/sec > 500` in the high-pressure fixture (2 GB avail is the
/// *next* band — see below — so 1 GB high gives a clear escalate gap).
pub const PRESSURE_AVAILABLE_MB_HIGH: u64 = 1024;

/// Available memory ≤ this many MB → at least `MODERATE` on the avail axis.
///
/// Rationale: 2 GB is the `pressure_high_16gb` fixture's exact avail (87% used,
/// 72% commit). It *should* register as high via combined signals; 2048 as the
/// moderate ceiling lets combined commit+paging push it to HIGH while a quiet
/// 2 GB system with no paging stays MODERATE (correct per spec example).
pub const PRESSURE_AVAILABLE_MB_MODERATE: u64 = 2048;

/// Available memory ≤ this many MB → at least `LOW` on the avail axis.
/// Above this is `NORMAL` for the avail axis.
///
/// Rationale: 4 GB free is 25% of 16 GB and 50% of 8 GB — comfortably healthy.
/// Only when paging/commit corroborate should a system with >4 GB avail ever
/// leave NORMAL. This keeps the 90%-used-but-not-paging case honestly NORMAL.
pub const PRESSURE_AVAILABLE_MB_LOW: u64 = 4096;

/// Byte counterpart of [`PRESSURE_AVAILABLE_MB_CRITICAL`] for direct comparison
/// against `MemorySnapshot::available_physical_bytes` without ad-hoc math at
/// call sites.
pub const PRESSURE_AVAILABLE_BYTES_CRITICAL: u64 = PRESSURE_AVAILABLE_MB_CRITICAL * BYTES_PER_MB;

/// Byte counterpart of [`PRESSURE_AVAILABLE_MB_HIGH`].
pub const PRESSURE_AVAILABLE_BYTES_HIGH: u64 = PRESSURE_AVAILABLE_MB_HIGH * BYTES_PER_MB;

/// Byte counterpart of [`PRESSURE_AVAILABLE_MB_MODERATE`].
pub const PRESSURE_AVAILABLE_BYTES_MODERATE: u64 = PRESSURE_AVAILABLE_MB_MODERATE * BYTES_PER_MB;

/// Byte counterpart of [`PRESSURE_AVAILABLE_MB_LOW`].
pub const PRESSURE_AVAILABLE_BYTES_LOW: u64 = PRESSURE_AVAILABLE_MB_LOW * BYTES_PER_MB;

// ── Memory pressure — commit pressure bands (ratio 0.0–1.0) ────────────────────
///
/// Commit (`commit_usage / commit_limit`) measures the kernel's reservation
/// headroom, not just in-use RAM. It is the signal that predicts allocation
/// failures before `available` collapses. Microsoft's `MEMORYSTATUSEX` exposes
/// it as `ullTotalPageFile` / `ullAvailPageFile`; the plan derives it there
/// (P1-T5). Bands here are fractions (0.55–0.90) to avoid confusion with the
/// 0–100 display form.

/// Commit ratio ≥ this → `CRITICAL` on the commit axis.
///
/// Rationale: 90% commit leaves <10% headroom for large allocations. Windows
/// starts failing `VirtualAlloc(MEM_COMMIT)` with `ERROR_COMMITMENT_LIMIT` in
/// this range; users see "out of memory" even when `available` is not yet zero.
/// Conservative at 0.90 (not 0.95) because pagefile growth latency makes
/// overshoot dangerous.
pub const PRESSURE_COMMIT_RATIO_CRITICAL: f64 = 0.90;

/// Commit ratio ≥ this → at least `HIGH` on the commit axis.
///
/// Rationale: 80% commit on a 16 GB + pagefile system already means 20% of the
/// *entire virtual reservation* is spoken for. The `critical_8gb` fixture sits
/// at 85.9% (CRITICAL); `pressure_high` at 72.9% (just below HIGH) so the
/// *combined* pressure, not commit alone, drives its HIGH label.
pub const PRESSURE_COMMIT_RATIO_HIGH: f64 = 0.80;

/// Commit ratio ≥ this → at least `MODERATE` on the commit axis.
///
/// Rationale: 70% commit is where growth detection starts to matter — a leak
/// that pushes 70→80 over 20 min is actionable. Setting moderate at 0.70 gives
/// that runway while keeping the normal 41% fixture NORMALLY below it.
pub const PRESSURE_COMMIT_RATIO_MODERATE: f64 = 0.70;

/// Commit ratio ≥ this → at least `LOW` on the commit axis. Below this is
/// `NORMAL` for commit.
///
/// Rationale: 55% commit is the healthy-desktop midpoint (normal fixture is
/// 41.7%). Crossing 55 while paging is the earliest honest "something is
/// rising" signal, without flagging every build that hovers at 50%.
pub const PRESSURE_COMMIT_RATIO_LOW: f64 = 0.55;

// ── Memory pressure — paging activity bands (Pages Input/sec) ─────────────────
///
/// `Memory\Pages Input/sec` (PDH) counts hard faults that actually hit disk.
/// It is the costliest signal: sustained values imply the standby list missed.
/// Soft faults (`Page Faults/sec`) are cheap. The classifier must weight hard
/// faults heavily (spec Section 8 "sustained paging") and ignore transient spikes
/// via the hysteresis windows below.

/// `Pages Input/sec` ≥ this → `CRITICAL` on the paging axis.
///
/// Rationale: 1000 pages/sec ≈ 4 MB/sec at 4 KiB/page of *disk-backed* faults
/// sustained. That is thrashing territory; responsiveness is gone. Set high
/// enough that a brief 200-page spike does not instantly mark CRITICAL.
pub const PRESSURE_PAGES_IN_PER_SEC_CRITICAL: f64 = 1000.0;

/// `Pages Input/sec` ≥ this → at least `HIGH`.
///
/// Rationale: 500/sec sustained is ~2 MB/sec of disk faults — visible hitching
/// when switching windows. Historically `pressure_high` with no PDH yet would
/// land HIGH via avail+commit; once PDH lands, 500 as the HIGH bar catches
/// true 70%-RAM-but-paging cases the spec calls out explicitly.
pub const PRESSURE_PAGES_IN_PER_SEC_HIGH: f64 = 500.0;

/// `Pages Input/sec` ≥ this → at least `MODERATE`.
///
/// Rationale: 100/sec sustained (~400 KiB/sec) is measurable pressure that
/// justifies a yellow "moderate" health contribution without triggering
/// optimization. Below 100 is noise/idle on many desktops.
pub const PRESSURE_PAGES_IN_PER_SEC_MODERATE: f64 = 100.0;

/// `Pages Input/sec` ≥ this → at least `LOW`. Below this is `NORMAL` for paging.
///
/// Rationale: idle desktops mostly sit at 0–10/sec; 20/sec is a conservative
/// first non-zero that still filters the PDH query jitter between samples.
pub const PRESSURE_PAGES_IN_PER_SEC_LOW: f64 = 20.0;

// ── Memory pressure — hard fault bands (Hard Page Faults/sec) ─────────────────
///
/// `Memory\Page Faults/sec` lumps soft+hard; `Pages Input/sec` is the hard
/// subset. Some PDH providers expose hard faults via `Memory\Page Reads/sec` or
/// `Memory\Transition Faults/sec`. Keep a separate band so the classifier can
/// prefer `Pages Input/sec` when available and fall back to hard-fault rate
/// without recalibrating.

/// Hard faults/sec ≥ this → `CRITICAL` on the hard-fault axis.
pub const PRESSURE_HARD_FAULTS_PER_SEC_CRITICAL: f64 = 1000.0;

/// Hard faults/sec ≥ this → at least `HIGH`.
pub const PRESSURE_HARD_FAULTS_PER_SEC_HIGH: f64 = 500.0;

/// Hard faults/sec ≥ this → at least `MODERATE`.
pub const PRESSURE_HARD_FAULTS_PER_SEC_MODERATE: f64 = 100.0;

/// Hard faults/sec ≥ this → at least `LOW`. Below is `NORMAL`.
pub const PRESSURE_HARD_FAULTS_PER_SEC_LOW: f64 = 20.0;

// ── Memory pressure — working-set pressure bands (ratio 0.0–1.0) ───────────────
///
/// Working-set pressure captures the hog scenario where a few processes hold most
/// of RAM even though avail still looks okay (e.g. one `photoshop.exe` at
/// 1.6 GB WS on 16 GB). Ratio is `(sum of top-N working sets) / total_physical`
/// or `used / total` as a proxy until per-process aggregation lands (P2-T3).
/// Thresholds are fractions of total RAM plus paging-corrected commit, mirroring
/// how Task Manager's "Memory" pressure turns yellow well before 100%.

/// Working-set pressure ratio ≥ this → `CRITICAL`.
pub const PRESSURE_WORKING_SET_RATIO_CRITICAL: f64 = 0.90;

/// Working-set pressure ratio ≥ this → at least `HIGH`.
pub const PRESSURE_WORKING_SET_RATIO_HIGH: f64 = 0.80;

/// Working-set pressure ratio ≥ this → at least `MODERATE`.
pub const PRESSURE_WORKING_SET_RATIO_MODERATE: f64 = 0.70;

/// Working-set pressure ratio ≥ this → at least `LOW`. Below is `NORMAL`.
pub const PRESSURE_WORKING_SET_RATIO_LOW: f64 = 0.55;

// ── Memory pressure — pagefile usage bands (percent 0.0–100.0) ─────────────────
///
/// `Paging File\% Usage` is a PDH counter independent of commit ratio (it
/// measures the backing store's fill). It lags and is noisier, so bands are
/// identical to commit's 90/80/70 intuition but expressed in percent form for
/// direct PDH comparison.

/// `Paging File\% Usage` ≥ this → `CRITICAL`.
pub const PRESSURE_PAGEFILE_USAGE_PERCENT_CRITICAL: f64 = 90.0;

/// `Paging File\% Usage` ≥ this → at least `HIGH`.
pub const PRESSURE_PAGEFILE_USAGE_PERCENT_HIGH: f64 = 75.0;

/// `Paging File\% Usage` ≥ this → at least `MODERATE`.
pub const PRESSURE_PAGEFILE_USAGE_PERCENT_MODERATE: f64 = 60.0;

/// `Paging File\% Usage` ≥ this → at least `LOW`. Below is `NORMAL`.
pub const PRESSURE_PAGEFILE_USAGE_PERCENT_LOW: f64 = 40.0;

// ── Hysteresis windows ────────────────────────────────────────────────────────
///
/// Pressure must not flap on transient spikes (spec Section 8). The classifier
/// (P2-T3) keeps the highest pressure seen and only *steps* levels after a
/// sustained window: fast to escalate (15 s — don't miss real pressure), slow
/// to de-escalate (30 s — avoid yo-yo when a trim briefly helps).

/// Seconds of sustained worse pressure required to escalate one level.
///
/// Rationale: 15 s at 1 Hz samples is 15 samples — enough to reject a 5 s
/// transient (app launch, virus scan burst) but short enough to surface real
/// thrashing before the user notices a 30 s hang. Spec mandates exactly 15.
pub const HYSTERESIS_ESCALATE_SECS: u64 = 15;

/// Seconds of sustained better pressure required to de-escalate one level.
///
/// Rationale: 30 s (spec) is deliberately double the escalate window so a
/// single half-second dip after a trim does not immediately paint the
/// dashboard green. A full 30 s of calm proves the relief is not a soft-fault
/// revert (spec Section 11 warns most trims revert within 30 s).
pub const HYSTERESIS_DEESCALATE_SECS: u64 = 30;

/// Rolling window length (secs) over which "sustained pages-in" is evaluated.
///
/// Rationale: same as escalate — sustained paging is defined over the escalate
/// window (15 s). Keeping this alias makes the intent explicit at call sites
/// without duplicating the literal.
pub const HYSTERESIS_SUSTAINED_PAGING_WINDOW_SECS: u64 = HYSTERESIS_ESCALATE_SECS;

/// Number of 1-Hz samples in the escalate window (derived). Useful for ring
/// buffer sizing and for tests that reason in samples rather than wall time.
pub const HYSTERESIS_ESCALATE_SAMPLES: u64 = HYSTERESIS_ESCALATE_SECS;

/// Number of 1-Hz samples in the de-escalate window (derived).
pub const HYSTERESIS_DEESCALATE_SAMPLES: u64 = HYSTERESIS_DEESCALATE_SECS;

// ── Health score ─────────────────────────────────────────────────────────────
///
/// `fn health_score(&HealthInputs) -> ScoreResult` (P2-T4) is pure. Each input
/// below is a weight; they must sum to 1.0 so callers can multiply and produce
/// a 0–100 score without ad-hoc normalization. Ordered factors from the top
/// weights drive the UI explanation ("Memory pressure is high. Available
/// memory is low…") — never hardcoded sentences (spec Section 9).

/// Weight of current memory pressure level in the health score.
///
/// Rationale: pressure is the single best summary of user pain; 25% makes it
/// the primary driver while still letting other signals modulate.
pub const HEALTH_WEIGHT_MEMORY_PRESSURE: f64 = 0.25;

/// Weight of absolute available memory in the health score.
///
/// Rationale: directly predicts allocation stalls; 20% is second-highest. A
/// system with 500 MB avail should never score "Excellent" even if pressure
/// hysteresis has not yet escalated.
pub const HEALTH_WEIGHT_AVAILABLE_MEMORY: f64 = 0.20;

/// Weight of commit pressure (`commit / limit`) in the health score.
///
/// Rationale: predicts *future* failures; 15% gives it teeth but keeps it
/// behind avail (which is already felt).
pub const HEALTH_WEIGHT_COMMIT_PRESSURE: f64 = 0.15;

/// Weight of current paging activity (`Pages Input/sec`) in the health score.
///
/// Rationale: measured thrashing is felt instantly (disk latency). 15% so a
/// page-thrashing 70%-RAM box scores badly even though avail still looks okay.
pub const HEALTH_WEIGHT_PAGING_ACTIVITY: f64 = 0.15;

/// Weight of *sustained* pressure (time spent ≥ MODERATE over rolling window).
///
/// Rationale: transient pressure should be discounted vs sustained. 10% adds a
/// persistence term without duplicating the `MEMORY_PRESSURE` weight.
pub const HEALTH_WEIGHT_SUSTAINED_PRESSURE: f64 = 0.10;

/// Weight of kernel pool behavior (paged/nonpaged growth, pool Pressure).
///
/// Rationale: pool leaks are rare but catastrophic (nonpaged pins RAM). 10%
/// is audible when it fires, silent when normal, and prevents the score from
/// collapsing on pool noise alone.
pub const HEALTH_WEIGHT_KERNEL_POOL: f64 = 0.10;

/// Weight of abnormal per-process growth in the health score.
///
/// Rationale: growth is a canary, not acute pain; 5% lets it tip a "fair"
/// into "needs attention" when a monotonic leak is confirmed, but never
/// dominates.
pub const HEALTH_WEIGHT_GROWTH: f64 = 0.05;

/// Health score ≥ this is labeled "Excellent" (92 in spec example).
///
/// Rationale: ≥85 leaves headroom for transient dips (a score should not
/// flicker Excellent↔Good on every 100 MB swing).
pub const HEALTH_SCORE_EXCELLENT_MIN: u8 = 85;

/// Health score ≥ this is labeled "Good".
pub const HEALTH_SCORE_GOOD_MIN: u8 = 70;

/// Health score ≥ this is labeled "Fair".
pub const HEALTH_SCORE_FAIR_MIN: u8 = 50;

/// Health score ≥ this is labeled "Needs Attention" (41 in spec example).
/// Below this is "Critical".
pub const HEALTH_SCORE_NEEDS_ATTENTION_MIN: u8 = 30;

// ── Health score — kernel pool pressure bands (ratio of total RAM) ─────────────
///
/// Input to the kernel-pool axis of `health_score` (P2-T4): combined paged +
/// nonpaged pool bytes as a fraction of total physical RAM, computed by the
/// caller from `MemorySnapshot` fields (`kernel_paged_bytes +
/// kernel_nonpaged_bytes) / total_physical_bytes`). Pools are pages the
/// kernel will not page out on demand, so unlike process working sets they
/// permanently subtract from usable RAM.
///
/// Healthy desktops sit near ~2% of RAM combined (measured range on the
/// canonical 8–32 GB targets); drivers or leaking kernel allocations push
/// nonpaged pool into hundreds of MB and beyond. Bands step by 2% of RAM,
/// mirroring how the available-MB bands double: each step is roughly as
/// user-visible as the last because pinned pages compound with any other
/// pressure axis.

/// Pool ratio ≥ this → `0` quality on the kernel-pool health axis.
///
/// Rationale: ≥10% of physical RAM pinned in pools is unambiguous pathology
/// (1.6 GB on 16 GB) — historically driver leaks or registry-managed pool
/// pressure; never seen transiently on healthy hosts.
pub const HEALTH_POOL_RATIO_CRITICAL: f64 = 0.10;

/// Pool ratio ≥ this → at most `0.25` quality on the kernel-pool axis.
pub const HEALTH_POOL_RATIO_HIGH: f64 = 0.06;

/// Pool ratio ≥ this → at most `0.5` quality on the kernel-pool axis.
pub const HEALTH_POOL_RATIO_MODERATE: f64 = 0.04;

/// Pool ratio ≥ this → at most `0.75` quality on the kernel-pool axis.
/// Below this the axis is fully healthy (`1.0`).
///
/// Rationale: 2% is the observed healthy floor on quiet desktops; scoring it
/// as merely "good" rather than perfect keeps a creeping pool leak from
/// jumping the score discontinuously when it crosses the band edge.
pub const HEALTH_POOL_RATIO_LOW: f64 = 0.02;

// ── Growth detection ──────────────────────────────────────────────────────────
///
/// Track `private_bytes` per PID over time, fit a line, require *both* slope
/// and goodness-of-fit before flagging (spec Section 15). Wording is always
/// "**potential** abnormal growth" — never "memory leak" — and the UI states
/// that legitimate growth under load is normal.

/// Minimum observation window before growth may be flagged, in minutes.
///
/// Rationale: spec Section 15 mandates 20 min so a compile or game load that
/// grows for 10 min does not false-positive.
pub const GROWTH_MIN_WINDOW_MINUTES: u64 = 20;

/// Minimum observation window in seconds (derived).
pub const GROWTH_MIN_WINDOW_SECS: u64 = GROWTH_MIN_WINDOW_MINUTES * 60;

/// Minimum observation window in milliseconds (derived, for callers on
/// `start_time_ms` domain).
pub const GROWTH_MIN_WINDOW_MILLIS: u64 = GROWTH_MIN_WINDOW_SECS * 1000;

/// Minimum slope to count as growth, in MB per minute, measured on
/// `private_bytes` (commit-private) because working set is too volatile.
///
/// Rationale: 2 MB/min is 40 MB over the 20-min window — visible, sustained,
/// but below normal bursty growth. Lower (e.g. 0.5) flag-happy on browsers;
/// higher (e.g. 5) misses slow leaks.
pub const GROWTH_MIN_SLOPE_MB_PER_MIN: f64 = 2.0;

/// Minimum slope in bytes per second (derived) for regression code that runs
/// in SI units.
pub const GROWTH_MIN_SLOPE_BYTES_PER_SEC: f64 =
    GROWTH_MIN_SLOPE_MB_PER_MIN * BYTES_PER_MB as f64 / 60.0;

/// Minimum slope in bytes per millisecond (derived) for callers on the
/// `u64` millis timestamp domain.
pub const GROWTH_MIN_SLOPE_BYTES_PER_MILLI: f64 = GROWTH_MIN_SLOPE_BYTES_PER_SEC / 1000.0;

/// Minimum coefficient of determination R² for the linear fit.
///
/// Rationale: 0.70 rejects the classic sawtooth (allocate, GC, repeat) that
/// has high slope half the time but low R². 0.90 would miss genuine leaks
/// with jitter; 0.50 would false-flag. 0.70 is the conventional "moderate
/// linear fit" floor.
pub const GROWTH_MIN_R2: f64 = 0.70;

/// Minimum number of samples in the window to run regression at all.
///
/// Rationale: at 3-s process cadence, 20 min yields ~400 samples. Requiring
/// 10 keeps tests deterministic with sparse fixtures without weakening the
/// production window.
pub const GROWTH_MIN_SAMPLES: usize = 10;

/// Per-process CPU% below which growth is considered "while idle" (stronger
/// signal, spec Section 15).
///
/// Rationale: a process leaking while 0–5% CPU is a better canary than one
/// growing while rendering. 5% is above idle jitter (<1%) but below active
/// use (>10%).
pub const GROWTH_IDLE_CPU_THRESHOLD_PERCENT: f64 = 5.0;

/// Growth rate that is automatically considered high in the UI explanation
/// (e.g. "Chrome is growing at 12 MB/min").
///
/// Rationale: 10 MB/min is 200 MB over 20 min — headline-worthy even to a
/// casual user; the candidate ranker also up-weights above this.
pub const GROWTH_HIGH_RATE_MB_PER_MIN: f64 = 10.0;

// ── Cooldowns ─────────────────────────────────────────────────────────────────
///
/// Trimming too often thrashes the standby list (spec Section 11). Cooldowns
/// (spec Section 12) throttle optimization.

/// Per-process cooldown after a trim attempt, in seconds.
///
/// Rationale: spec Section 12 defaults to 5 min per process; matches the
/// observation that a reverted working set returns within 30 s (Section 11),
/// so a second trim before 5 min would almost certainly re-revert.
pub const COOLDOWN_PER_PROCESS_SECS: u64 = 300;

/// Global Smart Optimize cooldown, in seconds.
///
/// Rationale: spec Section 12 defaults to 10 min globally — twice per-process
/// so the engine does not chase pressure by trimming a *different* process
/// every minute while the system is still settling.
pub const COOLDOWN_GLOBAL_SECS: u64 = 600;

/// Post-optimization freeze — no new Smart Optimize runs at all while the
/// analyzer is measuring T+10s/T+30s, in seconds.
///
/// Rationale: spec Sections 11–12: 60 s covers the full T+30s measure plus
/// slack, so overlapping runs never confuse each other's before/after.
pub const COOLDOWN_POST_OPTIMIZATION_FREEZE_SECS: u64 = 60;

/// Time-to-live for a `REVERTED` note in revert history, in seconds.
///
/// Rationale: after 24 h (86400 s) a process that previously reverted may have
/// been updated or its workload changed — re-trying is honest. Shorter would
/// re-trim hopeless cases too often; longer never forgets.
pub const COOLDOWN_REVERT_HISTORY_TTL_SECS: u64 = 24 * 60 * 60;

// ── Candidate ranking ─────────────────────────────────────────────────────────
///
/// Smart Optimize (spec Section 12) ranks candidates when sustained HIGH+
/// pressure lasts ≥30 s. Ranking is weighted; revert history demotes heavily.

/// Weight of working-set size (higher = better candidate) in rank score.
///
/// Rationale: trimming a 1 GB background app recovers more than trimming a
/// 50 MB one, so working set is the top weighted signal.
pub const CANDIDATE_WEIGHT_WORKING_SET: f64 = 0.30;

/// Weight of idle duration (longer = better candidate).
///
/// Rationale: an app idle for minutes is safer to trim than one that just ran.
/// Second-highest weight to balance size vs safety.
pub const CANDIDATE_WEIGHT_IDLE_DURATION: f64 = 0.25;

/// Weight of CPU activity (lower = better candidate).
///
/// Rationale: low-CPU processes are less likely to immediately soft-fault the
/// pages back. Moderate weight (15%) — CPU jitter should not dominate size/idle.
pub const CANDIDATE_WEIGHT_CPU_ACTIVITY: f64 = 0.15;

/// Weight of memory growth trend (growing = *less* favored, or demoted) —
///
/// Rationale: a growing process may soon need the pages; 10% lets growth
/// nudge rank without overwhelming size/idle.
pub const CANDIDATE_WEIGHT_GROWTH_TREND: f64 = 0.10;

/// Weight of process risk (SAFE > LOW_RISK; above MODERATE is ineligible).
///
/// Rationale: risk gating is mostly a hard filter (SafetyManager), but among
/// eligible candidates a SAFE process outranks LOW_RISK. 20% gives that margin.
pub const CANDIDATE_WEIGHT_RISK: f64 = 0.20;

/// Minimum working set (bytes) for a process to be rankable at all.
///
/// Rationale: trimming a 5 MB process recovers noise; 50 MB is the smallest
/// that can produce a user-visible available-memory bump.
pub const CANDIDATE_MIN_WORKING_SET_BYTES: u64 = 50 * BYTES_PER_MB;

/// Minimum idle duration (secs) to be considered "idle" for ranking.
///
/// Rationale: spec Section 12's `minimum idle duration` setting defaults to
/// 30 s in the settings UI — matches the foreground grace below and gives the
/// CPU tracker (P1-T9) a real baseline.
pub const CANDIDATE_MIN_IDLE_SECS: u64 = 30;

/// Maximum CPU% for a process to be considered idle.
///
/// Rationale: 5% allows background bookkeeping (GC, heartbeat) but excludes
/// actively rendering/encoding processes. Mirrors `GROWTH_IDLE_CPU_THRESHOLD`.
pub const CANDIDATE_MAX_CPU_PERCENT_IDLE: f64 = 5.0;

/// Demotion factor after one `REVERTED` outcome (multiplied into rank score).
///
/// Rationale: a once-reverted process should rank roughly half — still viable
/// if nothing else is available, but not preferred. 0.50 is the spec's "demotes
/// heavily" first step.
pub const CANDIDATE_REVERT_PENALTY_SINGLE: f64 = 0.50;

/// Demotion factor after two `REVERTED` outcomes (heavily demoted, spec Section 12).
///
/// Rationale: twice-reverted is strong evidence the WS is actively used — rank
/// drops to 20% so only a huge idle app could outrank a clean alternative
/// (verified by P4-T2 test: twice-reverted must sink below equivalent clean).
pub const CANDIDATE_REVERT_PENALTY_DOUBLE: f64 = 0.20;

/// Bonus factor for a process never before trimmed (multiplier >1) — optional
/// gentle preference for fresh candidates.
///
/// Rationale: tiny nudge (1.05) to break ties deterministically toward unknown
/// processes, without outweighing size/idle.
pub const CANDIDATE_FRESH_BONUS: f64 = 1.05;

/// Maximum candidates to consider per Smart Optimize run.
///
/// Rationale: enumeration may list 200+ processes; ranking the top 10 idle
/// candidates is sufficient and bounds the trim loop (P4-T3 stops as soon as
/// pressure improves one level, usually after 1–3 trims).
pub const CANDIDATE_MAX_CANDIDATES: usize = 10;

// ── Candidate ranking — component normalization ──────────────────────────────
///
/// `candidates::score_candidate` (P4-T2) maps each raw signal onto a 0.0–1.0
/// component before applying the `CANDIDATE_WEIGHT_*` sum, so every factor
/// competes on the same scale and the weighted base stays in [0, 1]. The
/// ceilings below are where each component **saturates**: past them, more of
/// the signal stops mattering, which keeps one extreme hog from making every
/// other candidate's size term irrelevant. Between floor and ceiling the
/// mapping is linear — trim recovery is proportional to bytes released, so
/// proportional credit is the honest shape.

/// Working-set component saturates at this many bytes (1 GiB).
///
/// Rationale: a GiB-class resident set is already a "large background app" by
/// the spec Section 12 example's standard; a 1.5 GiB and a 4 GiB hog are
/// equally prime targets, while between [`CANDIDATE_MIN_WORKING_SET_BYTES`]
/// (50 MB floor, rankable-at-all) and here credit grows linearly with what a
/// trim could actually release.
pub const CANDIDATE_NORM_WORKING_SET_BYTES: u64 = BYTES_PER_GB;

/// Idle-duration component saturates at this many seconds (10 min).
///
/// Rationale: past ten demonstrated-idle minutes, one background app is as
/// safe a trim target as another — the marginal safety of "idle for 3 hours"
/// over "idle for 15 minutes" does not change the trim decision, and
/// saturating stops permanently-idle system tray apps from pinning the top of
/// the axis regardless of size. Below it, credit scales linearly from the
/// 30 s demonstration minimum ([`CANDIDATE_MIN_IDLE_SECS`]).
///
/// [`CANDIDATE_MIN_IDLE_SECS`]: crate::intelligence::thresholds::CANDIDATE_MIN_IDLE_SECS
pub const CANDIDATE_NORM_IDLE_SECS: u64 = 600;

// ── Candidate ranking — risk-grade contribution ──────────────────────────────
///
/// Spec Section 12: "SAFE > LOW_RISK; nothing above MODERATE_RISK is
/// eligible." Eligibility is a hard pre-score filter in `candidates`
/// (Protected/HighRisk/Unknown never reach the weighted sum); among the three
/// eligible grades these are the component values.

/// Risk component for [`RiskLevel::Safe`](crate::intelligence::risk::RiskLevel::Safe).
///
/// Rationale: full credit — affirmatively proven safe tops the axis.
pub const CANDIDATE_RISK_SCORE_SAFE: f64 = 1.0;

/// Risk component for [`RiskLevel::LowRisk`](crate::intelligence::risk::RiskLevel::LowRisk)
/// — the grade ordinary inspected apps receive today.
///
/// Rationale: one quarter-step below Safe. At the 20% risk weight the whole
/// Safe↔Low gap moves the base score by 5%, enough to break near-ties toward
/// safer processes without ever outweighing size + idle (55% combined).
pub const CANDIDATE_RISK_SCORE_LOW: f64 = 0.75;

/// Risk component for [`RiskLevel::ModerateRisk`](crate::intelligence::risk::RiskLevel::ModerateRisk)
/// — the lowest eligible grade (nothing above it is eligible, spec Section 12).
///
/// Rationale: half credit. A Moderate process must beat a Low one on
/// size/idle substance to outrank it, but stays rankable so the gate — not
/// the ranker — makes the final call.
pub const CANDIDATE_RISK_SCORE_MODERATE: f64 = 0.50;

// ── Candidate ranking — adjustments ──────────────────────────────────────────

/// Growth-trend component credited when no growth measurement exists.
///
/// Rationale: sits at the exact midpoint between measured-flat (1.0 — best
/// trim target) and measured-at-[`GROWTH_HIGH_RATE_MB_PER_MIN`] (0.0 — worst).
/// Unmeasured is honest ignorance, not innocence: it must not out-rank
/// known-flat, nor be punished like known-growing.
///
/// [`GROWTH_HIGH_RATE_MB_PER_MIN`]: crate::intelligence::thresholds::GROWTH_HIGH_RATE_MB_PER_MIN
pub const CANDIDATE_GROWTH_UNMEASURED_NEUTRAL: f64 = 0.5;

/// Score multiplier for a process the user explicitly opted in on
/// (`ExclusionMode::AlwaysWhenIdle`) **while it demonstrates the minimum
/// idle duration**.
///
/// Rationale: the mode's own contract is "optimize when idle", so among
/// otherwise-equal candidates the user's expressed preference breaks the tie.
/// Kept at the same gentle 5% magnitude as [`CANDIDATE_FRESH_BONUS`] — a
/// nudge that can flip ties, never substance (a 2× larger clean candidate
/// still wins on size alone). Fires only when the row currently demonstrates
/// [`CANDIDATE_MIN_IDLE_SECS`] of idle; a busy opted-in process has not met
/// its own condition.
///
/// [`CANDIDATE_FRESH_BONUS`]: crate::intelligence::thresholds::CANDIDATE_FRESH_BONUS
/// [`CANDIDATE_MIN_IDLE_SECS`]: crate::intelligence::thresholds::CANDIDATE_MIN_IDLE_SECS
pub const CANDIDATE_PREF_BOOST_ALWAYS_WHEN_IDLE: f64 = 1.05;

// ── Before/After analyzer ─────────────────────────────────────────────────────
///
/// Spec Section 11: the honest trimming story. Measure at T+0, T+10s, T+30s;
/// T+30s working set ≥80% of baseline → `REVERTED`, not success.

/// T+0 offset (seconds) — immediately after trim.
pub const ANALYZER_T0_SECS: u64 = 0;

/// T+10 measurement offset (seconds).
pub const ANALYZER_T10_SECS: u64 = 10;

/// T+30 measurement offset (seconds) — the verdict point.
pub const ANALYZER_T30_SECS: u64 = 30;

/// If working set at T+30 is at least this fraction of the pre-trim baseline,
/// classify as `REVERTED`.
///
/// Rationale: spec Section 11 mandates "within 80% of baseline". 0.80 is not
/// tunable without changing product honesty; kept here so the doc lives beside
/// the decision.
pub const ANALYZER_REVERT_THRESHOLD_RATIO: f64 = 0.80;

/// Minimum sustained recovery (bytes) to headline success ("Slack released
/// 340 MB") rather than "minimal improvement".
///
/// Rationale: 10 MB is below OS jitter; 50 MB is a user-visible win. Chosen
/// 20 MB balances honesty and signal (sefi: upgrade path — surface in settings
/// when diagnostics prove a different floor).
pub const ANALYZER_MIN_SUSTAINED_RECOVERY_BYTES: u64 = 20 * BYTES_PER_MB;

// ── Smart Optimize trigger ────────────────────────────────────────────────────
///
/// Sustained pressure gate before the engine even looks at candidates (spec
/// Section 12).

/// HIGH pressure must persist this many seconds before Smart Optimize triggers.
///
/// Rationale: 30 s is double the escalate hysteresis (15→30) so transient
/// pressure alone cannot start trimming. Matches Section 12's "≥30s HIGH+".
pub const SMART_OPTIMIZE_SUSTAINED_PRESSURE_SECS: u64 = 30;

// ── Safety / foreground / user-idle guards ────────────────────────────────────
///
/// Spec Sections 7/12/19: never trim foreground or very-recently-active work.

/// Grace window (secs) after the user was last active during which the
/// foreground process (and its children) are ineligible.
///
/// Rationale: 5 s (spec Section 12) is enough to cover alt-tab → type → trim
/// races without permanently protecting a foreground app the user abandoned.
pub const SAFETY_FOREGROUND_GRACE_SECS: u64 = 5;

/// Grace window (secs) for generic user activity (GetLastInputInfo).
///
/// Rationale: same 5 s as foreground grace; kept as an alias so SafetyManager
/// call sites read `SAFETY_USER_ACTIVE_GRACE_SECS` and the intent is explicit.
pub const SAFETY_USER_ACTIVE_GRACE_SECS: u64 = 5;

/// Minimum idle (secs) before a process is considered safely background for
/// manual optimization without foreground checks.
///
/// Rationale: aligns with `CANDIDATE_MIN_IDLE_SECS` (30 s) so UI and engine
/// agree on "idle".
pub const SAFETY_MIN_IDLE_SECS: u64 = CANDIDATE_MIN_IDLE_SECS;

// ── Memory history (spec Section 14) ──────────────────────────────────────────
///
/// Three tiers, downsampled with min/max/mean so spikes survive. Hard SQLite
/// cap so the app never leaks disk.

/// Tier 1: ring buffer duration, seconds.
pub const HISTORY_TIER1_DURATION_SECS: u64 = 5 * 60;

/// Tier 1: sample resolution, seconds (1 Hz).
pub const HISTORY_TIER1_RESOLUTION_SECS: u64 = 1;

/// Tier 2: ring buffer duration, seconds (1 hour).
pub const HISTORY_TIER2_DURATION_SECS: u64 = 60 * 60;

/// Tier 2: aggregate resolution, seconds (10 s windows store min/max/mean).
pub const HISTORY_TIER2_RESOLUTION_SECS: u64 = 10;

/// Tier 3: SQLite duration, seconds (24 hours).
pub const HISTORY_TIER3_DURATION_SECS: u64 = 24 * 60 * 60;

/// Tier 3: aggregate resolution, seconds (60 s windows).
pub const HISTORY_TIER3_RESOLUTION_SECS: u64 = 60;

/// Hard cap for the Tier 3 SQLite file, bytes (20 MB).
///
/// Rationale: spec Section 14 mandates 20 MB; prune-oldest-on-write plus
/// weekly vacuum keeps RSS bounded. 20 MB holds ~3 days of 60-s aggregates
/// at worst.
pub const HISTORY_SQLITE_MAX_BYTES: u64 = 20 * BYTES_PER_MB;

/// SQLite VACUUM interval, days.
///
/// Rationale: weekly is enough to reclaim bloat from prune churn without
/// running on every startup.
pub const HISTORY_VACUUM_INTERVAL_DAYS: u64 = 7;

// ── Notifications (spec Section 22) ──────────────────────────────────────────

/// Cooldown for "High Memory Pressure" notifications, seconds (15 min).
///
/// Rationale: high pressure can linger; 15 min paces the nudge without
/// drowning the user (spec Section 22).
pub const NOTIFY_COOLDOWN_HIGH_PRESSURE_SECS: u64 = 15 * 60;

/// Cooldown for "Critical Memory Pressure" notifications, seconds (5 min).
///
/// Rationale: critical is more urgent than high (5 vs 15) — the user should
/// hear again sooner if the system stays critical, but not every poll cycle.
pub const NOTIFY_COOLDOWN_CRITICAL_PRESSURE_SECS: u64 = 5 * 60;

/// Cooldown for "Abnormal Memory Growth" per-process notifications, seconds
/// (60 min per process, spec Section 22).
///
/// Rationale: growth is slow; per-process 60 min prevents one leaking tab from
/// spamming while still letting a different process notify.
pub const NOTIFY_COOLDOWN_ABNORMAL_GROWTH_PER_PROCESS_SECS: u64 = 60 * 60;

/// Cooldown for "Optimization Completed" notifications, seconds.
///
/// Rationale: spec Section 22 says "no cooldown (user-initiated)" — every
/// completed trim deserves its receipt. Stored as 0 so callers can `if cd == 0
/// { always }` uniformly.
pub const NOTIFY_COOLDOWN_OPTIMIZATION_DONE_SECS: u64 = 0;

/// "Ignore" suppresses that notification type for this many seconds (1 hour,
/// spec Section 22).
pub const NOTIFY_COOLDOWN_IGNORE_SECS: u64 = 60 * 60;

/// Per-type "don't show again" is indefinite (represented as `None` at call
/// sites); stored here as the max sentinel for documentation completeness.
pub const NOTIFY_COOLDOWN_DONT_SHOW_AGAIN_SENTINEL_SECS: u64 = u64::MAX;

// ── Settings bounds (spec Section 23, plan P5-T3) ────────────────────────────
///
/// User-editable settings are clamped into these bounds at EVERY load and
/// save (`persistence::settings::Settings::clamped`), so a hand-edited or
/// stale file can never push an engine outside the ranges its tuning was
/// validated against. Each bound derives from an existing constant rather
/// than a fresh literal so the settings surface cannot drift from what the
/// engines actually honor.

/// Minimum history retention (secs) a user may configure = the shortest
/// chart window; shorter would hide the very data the dashboard renders.
pub const SETTINGS_HISTORY_RETENTION_MIN_SECS: u64 = HISTORY_TIER1_DURATION_SECS;

/// Maximum history retention (secs) = the Tier-3 SQLite window; retention
/// past 24 h requests data history.rs already prunes, so it would be a lie.
pub const SETTINGS_HISTORY_RETENTION_MAX_SECS: u64 = HISTORY_TIER3_DURATION_SECS;

/// Minimum Smart Optimize required-idle duration (secs): 0 opts every
/// background process in as soon as demonstrated-idle tracking observes it.
pub const SETTINGS_SMART_MIN_IDLE_MIN_SECS: u64 = 0;

/// Maximum Smart Optimize required-idle duration (secs) = the ranking
/// saturation point; demanding more demonstrated idle than
/// [`CANDIDATE_NORM_IDLE_SECS`] changes no ranking decision, ever.
///
/// [`CANDIDATE_NORM_IDLE_SECS`]: crate::intelligence::thresholds::CANDIDATE_NORM_IDLE_SECS
pub const SETTINGS_SMART_MIN_IDLE_MAX_SECS: u64 = CANDIDATE_NORM_IDLE_SECS;

/// Minimum Smart Optimize memory threshold (MB): 0 would make the threshold
/// meaningless (every rankable process passes), so the floor is 1 MB.
pub const SETTINGS_SMART_MEMORY_THRESHOLD_MIN_MB: u64 = 1;

/// Maximum Smart Optimize memory threshold (MB) = 1 GiB expressed in MB; a
/// threshold above the largest sensible single-process trim target would
/// silently disable Smart Optimize instead of the explicit enable flag.
pub const SETTINGS_SMART_MEMORY_THRESHOLD_MAX_MB: u64 = BYTES_PER_GB / BYTES_PER_MB;

/// Minimum optimization cooldown (secs) = the post-optimization freeze;
/// cooling down faster than the analyzer measurement freeze would let a new
/// run overlap the previous run's T+30 s window.
pub const SETTINGS_SMART_COOLDOWN_MIN_SECS: u64 = COOLDOWN_POST_OPTIMIZATION_FREEZE_SECS;

/// Maximum optimization cooldown (secs) = six times the global default
/// (one hour); silencing Smart Optimize longer than that is a disable, not
/// a cooldown, and belongs on the enable flag instead.
pub const SETTINGS_SMART_COOLDOWN_MAX_SECS: u64 = 6 * COOLDOWN_GLOBAL_SECS;

// ── Tray (spec Section 20) ────────────────────────────────────────────────────

/// Minimum interval (seconds) between `TrayIconBuilder` tooltip/icon updates
/// regardless of sampler cadence.
///
/// Rationale: spec Section 20 notes tray updates are surprisingly expensive;
/// throttling to 5 s prevents visible CPU climb at 1 Hz sampling.
pub const TRAY_TOOLTIP_THROTTLE_SECS: u64 = 5;

// ── Process idle detection (spec Sections 7, 12) ──────────────────────────────

/// Process is considered idle when CPU% over the sampling window is below this.
pub const PROCESS_IDLE_CPU_THRESHOLD_PERCENT: f64 = CANDIDATE_MAX_CPU_PERCENT_IDLE;

/// Window length (secs) over which a process must stay below
/// `PROCESS_IDLE_CPU_THRESHOLD_PERCENT` to be considered idle.
///
/// Rationale: 30 s (same as candidate idle) so idle detection and ranking
/// agree; short enough to react quickly, long enough to ride out GC spikes.
pub const PROCESS_IDLE_WINDOW_SECS: u64 = CANDIDATE_MIN_IDLE_SECS;

// ── Diagnostics / self-monitoring (spec Section 24) ───────────────────────────

/// Integration leak-test bound: 10 minutes under MockProvider must grow RSS
/// by less than this many MB or the history/tracker leaks (P6-T3 gate).
pub const LEAK_TEST_MAX_RSS_GROWTH_MB: u64 = 10;

/// Diagnostics self-monitor: Idle RSS budget (MB) — enforced, not aspirational.
pub const DIAGNOSTICS_IDLE_RSS_BUDGET_MB: u64 = 100;

/// Diagnostics self-monitor: Average CPU budget (%) on a 4-core machine.
pub const DIAGNOSTICS_AVG_CPU_BUDGET_PERCENT: f64 = 1.0;

// ── Process risk classification (spec Section 10) ────────────────────────────
///
/// Data supporting `intelligence/risk.rs` (P2-T5). Not a tunable band — the
/// list below is quoted **verbatim** from spec Section 10's "Protect critical
/// Windows processes and system components" block and lives here only to
/// honor the single-source rule that keeps all classification knowledge in
/// one reviewed file.

/// Image names that mark a process as spoof-shaped when they appear WITHOUT
/// any strong protecting signal. Name matches are suspicion (`HighRisk`),
/// never protection — see `intelligence/risk.rs` for the decision rules.
pub const RISK_PROTECTED_PROCESS_NAMES: &[&str] = &[
    "system",
    "registry",
    "memory compression",
    "smss.exe",
    "csrss.exe",
    "wininit.exe",
    "services.exe",
    "lsass.exe",
    "winlogon.exe",
    "svchost.exe",
    "dwm.exe",
    "fontdrvhost.exe",
    "ctfmon.exe",
];

#[cfg(test)]
mod tests {
    use super::*;

    fn approx_eq(a: f64, b: f64, eps: f64) -> bool {
        (a - b).abs() <= eps
    }

    // ── ordering / range ─────────────────────────────────────────────────────

    #[test]
    fn available_mb_bands_are_strictly_increasing() {
        assert!(PRESSURE_AVAILABLE_MB_CRITICAL < PRESSURE_AVAILABLE_MB_HIGH);
        assert!(PRESSURE_AVAILABLE_MB_HIGH < PRESSURE_AVAILABLE_MB_MODERATE);
        assert!(PRESSURE_AVAILABLE_MB_MODERATE < PRESSURE_AVAILABLE_MB_LOW);
        // Bytes mirrors
        assert_eq!(
            PRESSURE_AVAILABLE_BYTES_CRITICAL,
            PRESSURE_AVAILABLE_MB_CRITICAL * BYTES_PER_MB
        );
        assert_eq!(
            PRESSURE_AVAILABLE_BYTES_HIGH,
            PRESSURE_AVAILABLE_MB_HIGH * BYTES_PER_MB
        );
        assert_eq!(
            PRESSURE_AVAILABLE_BYTES_MODERATE,
            PRESSURE_AVAILABLE_MB_MODERATE * BYTES_PER_MB
        );
        assert_eq!(
            PRESSURE_AVAILABLE_BYTES_LOW,
            PRESSURE_AVAILABLE_MB_LOW * BYTES_PER_MB
        );
        // Sanity: all >0 and fit comfortably inside 32 GB
        for mb in [
            PRESSURE_AVAILABLE_MB_CRITICAL,
            PRESSURE_AVAILABLE_MB_HIGH,
            PRESSURE_AVAILABLE_MB_MODERATE,
            PRESSURE_AVAILABLE_MB_LOW,
        ] {
            assert!(mb > 0 && mb <= 16 * 1024);
        }
    }

    #[test]
    fn commit_ratio_bands_are_strictly_decreasing_and_in_unit_interval() {
        assert!(PRESSURE_COMMIT_RATIO_CRITICAL > PRESSURE_COMMIT_RATIO_HIGH);
        assert!(PRESSURE_COMMIT_RATIO_HIGH > PRESSURE_COMMIT_RATIO_MODERATE);
        assert!(PRESSURE_COMMIT_RATIO_MODERATE > PRESSURE_COMMIT_RATIO_LOW);
        for v in [
            PRESSURE_COMMIT_RATIO_CRITICAL,
            PRESSURE_COMMIT_RATIO_HIGH,
            PRESSURE_COMMIT_RATIO_MODERATE,
            PRESSURE_COMMIT_RATIO_LOW,
        ] {
            assert!((0.0..=1.0).contains(&v), "commit ratio {v} out of [0,1]");
        }
        // Critical leaves headroom (not 1.0 exactly)
        assert!(PRESSURE_COMMIT_RATIO_CRITICAL < 1.0);
    }

    #[test]
    fn paging_bands_are_strictly_decreasing_and_non_negative() {
        assert!(PRESSURE_PAGES_IN_PER_SEC_CRITICAL > PRESSURE_PAGES_IN_PER_SEC_HIGH);
        assert!(PRESSURE_PAGES_IN_PER_SEC_HIGH > PRESSURE_PAGES_IN_PER_SEC_MODERATE);
        assert!(PRESSURE_PAGES_IN_PER_SEC_MODERATE > PRESSURE_PAGES_IN_PER_SEC_LOW);
        for v in [
            PRESSURE_PAGES_IN_PER_SEC_CRITICAL,
            PRESSURE_PAGES_IN_PER_SEC_HIGH,
            PRESSURE_PAGES_IN_PER_SEC_MODERATE,
            PRESSURE_PAGES_IN_PER_SEC_LOW,
        ] {
            assert!(v >= 0.0);
            assert!(v.is_finite());
        }
    }

    #[test]
    fn hard_fault_bands_are_strictly_decreasing_and_non_negative() {
        assert!(PRESSURE_HARD_FAULTS_PER_SEC_CRITICAL > PRESSURE_HARD_FAULTS_PER_SEC_HIGH);
        assert!(PRESSURE_HARD_FAULTS_PER_SEC_HIGH > PRESSURE_HARD_FAULTS_PER_SEC_MODERATE);
        assert!(PRESSURE_HARD_FAULTS_PER_SEC_MODERATE > PRESSURE_HARD_FAULTS_PER_SEC_LOW);
        for v in [
            PRESSURE_HARD_FAULTS_PER_SEC_CRITICAL,
            PRESSURE_HARD_FAULTS_PER_SEC_HIGH,
            PRESSURE_HARD_FAULTS_PER_SEC_MODERATE,
            PRESSURE_HARD_FAULTS_PER_SEC_LOW,
        ] {
            assert!(v >= 0.0);
        }
    }

    #[test]
    fn working_set_ratio_bands_are_strictly_decreasing_and_in_unit_interval() {
        assert!(PRESSURE_WORKING_SET_RATIO_CRITICAL > PRESSURE_WORKING_SET_RATIO_HIGH);
        assert!(PRESSURE_WORKING_SET_RATIO_HIGH > PRESSURE_WORKING_SET_RATIO_MODERATE);
        assert!(PRESSURE_WORKING_SET_RATIO_MODERATE > PRESSURE_WORKING_SET_RATIO_LOW);
        for v in [
            PRESSURE_WORKING_SET_RATIO_CRITICAL,
            PRESSURE_WORKING_SET_RATIO_HIGH,
            PRESSURE_WORKING_SET_RATIO_MODERATE,
            PRESSURE_WORKING_SET_RATIO_LOW,
        ] {
            assert!((0.0..=1.0).contains(&v));
        }
    }

    #[test]
    fn pagefile_usage_bands_are_strictly_decreasing_and_in_0_100() {
        assert!(PRESSURE_PAGEFILE_USAGE_PERCENT_CRITICAL > PRESSURE_PAGEFILE_USAGE_PERCENT_HIGH);
        assert!(PRESSURE_PAGEFILE_USAGE_PERCENT_HIGH > PRESSURE_PAGEFILE_USAGE_PERCENT_MODERATE);
        assert!(PRESSURE_PAGEFILE_USAGE_PERCENT_MODERATE > PRESSURE_PAGEFILE_USAGE_PERCENT_LOW);
        for v in [
            PRESSURE_PAGEFILE_USAGE_PERCENT_CRITICAL,
            PRESSURE_PAGEFILE_USAGE_PERCENT_HIGH,
            PRESSURE_PAGEFILE_USAGE_PERCENT_MODERATE,
            PRESSURE_PAGEFILE_USAGE_PERCENT_LOW,
        ] {
            assert!((0.0..=100.0).contains(&v));
        }
    }

    #[test]
    fn hysteresis_escalate_faster_than_deescalate_and_both_positive() {
        assert!(HYSTERESIS_ESCALATE_SECS > 0);
        assert!(HYSTERESIS_DEESCALATE_SECS > 0);
        assert!(
            HYSTERESIS_ESCALATE_SECS < HYSTERESIS_DEESCALATE_SECS,
            "escalate ({}s) must be faster than de-escalate ({}s)",
            HYSTERESIS_ESCALATE_SECS,
            HYSTERESIS_DEESCALATE_SECS
        );
        assert_eq!(HYSTERESIS_ESCALATE_SECS, 15);
        assert_eq!(HYSTERESIS_DEESCALATE_SECS, 30);
        assert_eq!(
            HYSTERESIS_SUSTAINED_PAGING_WINDOW_SECS,
            HYSTERESIS_ESCALATE_SECS
        );
        assert_eq!(HYSTERESIS_ESCALATE_SAMPLES, 15);
        assert_eq!(HYSTERESIS_DEESCALATE_SAMPLES, 30);
    }

    #[test]
    fn health_weights_sum_to_one_and_each_in_0_1() {
        let weights = [
            HEALTH_WEIGHT_MEMORY_PRESSURE,
            HEALTH_WEIGHT_AVAILABLE_MEMORY,
            HEALTH_WEIGHT_COMMIT_PRESSURE,
            HEALTH_WEIGHT_PAGING_ACTIVITY,
            HEALTH_WEIGHT_SUSTAINED_PRESSURE,
            HEALTH_WEIGHT_KERNEL_POOL,
            HEALTH_WEIGHT_GROWTH,
        ];
        for w in weights {
            assert!((0.0..=1.0).contains(&w), "health weight {w} out of [0,1]");
            assert!(w.is_finite());
        }
        let sum: f64 = weights.iter().sum();
        assert!(
            approx_eq(sum, 1.0, 1e-9),
            "health weights must sum to 1.0, got {sum}"
        );
        // Score bands ordered decreasing
        assert!(HEALTH_SCORE_EXCELLENT_MIN > HEALTH_SCORE_GOOD_MIN);
        assert!(HEALTH_SCORE_GOOD_MIN > HEALTH_SCORE_FAIR_MIN);
        assert!(HEALTH_SCORE_FAIR_MIN > HEALTH_SCORE_NEEDS_ATTENTION_MIN);
        for v in [
            HEALTH_SCORE_EXCELLENT_MIN,
            HEALTH_SCORE_GOOD_MIN,
            HEALTH_SCORE_FAIR_MIN,
            HEALTH_SCORE_NEEDS_ATTENTION_MIN,
        ] {
            assert!(v <= 100);
        }
    }

    #[test]
    fn growth_minima_are_sane() {
        assert_eq!(GROWTH_MIN_WINDOW_MINUTES, 20);
        assert_eq!(GROWTH_MIN_WINDOW_SECS, 1200);
        assert_eq!(GROWTH_MIN_WINDOW_MILLIS, 1_200_000);
        assert!(GROWTH_MIN_SLOPE_MB_PER_MIN > 0.0);
        assert!(GROWTH_MIN_SLOPE_BYTES_PER_SEC > 0.0);
        assert!(GROWTH_MIN_R2 > 0.0 && GROWTH_MIN_R2 <= 1.0);
        assert!(GROWTH_MIN_R2 >= 0.5 && GROWTH_MIN_R2 < 1.0);
        assert!(GROWTH_MIN_SAMPLES >= 2);
        assert!(GROWTH_IDLE_CPU_THRESHOLD_PERCENT >= 0.0);
        assert!(GROWTH_HIGH_RATE_MB_PER_MIN > GROWTH_MIN_SLOPE_MB_PER_MIN);
        // Derived slope consistency
        let expected = GROWTH_MIN_SLOPE_MB_PER_MIN * BYTES_PER_MB as f64 / 60.0;
        assert!(approx_eq(GROWTH_MIN_SLOPE_BYTES_PER_SEC, expected, 1e-6));
    }

    #[test]
    fn cooldowns_are_ordered_and_match_spec() {
        assert_eq!(COOLDOWN_PER_PROCESS_SECS, 300);
        assert_eq!(COOLDOWN_GLOBAL_SECS, 600);
        assert_eq!(COOLDOWN_POST_OPTIMIZATION_FREEZE_SECS, 60);
        assert!(COOLDOWN_POST_OPTIMIZATION_FREEZE_SECS < COOLDOWN_PER_PROCESS_SECS);
        assert!(COOLDOWN_PER_PROCESS_SECS < COOLDOWN_GLOBAL_SECS);
        assert!(COOLDOWN_REVERT_HISTORY_TTL_SECS > COOLDOWN_GLOBAL_SECS);
        // Spec mandates 5m / 10m / 60s
        assert_eq!(COOLDOWN_PER_PROCESS_SECS, 5 * 60);
        assert_eq!(COOLDOWN_GLOBAL_SECS, 10 * 60);
    }

    #[test]
    fn candidate_ranking_weights_sum_to_one_and_penalties_ordered() {
        let weights = [
            CANDIDATE_WEIGHT_WORKING_SET,
            CANDIDATE_WEIGHT_IDLE_DURATION,
            CANDIDATE_WEIGHT_CPU_ACTIVITY,
            CANDIDATE_WEIGHT_GROWTH_TREND,
            CANDIDATE_WEIGHT_RISK,
        ];
        for w in weights {
            assert!((0.0..=1.0).contains(&w));
            assert!(w.is_finite());
        }
        let sum: f64 = weights.iter().sum();
        assert!(
            approx_eq(sum, 1.0, 1e-9),
            "candidate weights must sum to 1.0, got {sum}"
        );
        // Penalties demote: double < single < 1.0
        assert!(CANDIDATE_REVERT_PENALTY_DOUBLE < CANDIDATE_REVERT_PENALTY_SINGLE);
        assert!(CANDIDATE_REVERT_PENALTY_SINGLE < 1.0);
        assert!(CANDIDATE_REVERT_PENALTY_DOUBLE > 0.0);
        assert!(CANDIDATE_FRESH_BONUS >= 1.0 && CANDIDATE_FRESH_BONUS < 1.2);
        assert!(CANDIDATE_MIN_WORKING_SET_BYTES > 0);
        assert!(CANDIDATE_MIN_IDLE_SECS > 0);
        assert!(CANDIDATE_MAX_CPU_PERCENT_IDLE > 0.0);
        assert!(CANDIDATE_MAX_CANDIDATES > 0);
        assert_eq!(
            CANDIDATE_MAX_CPU_PERCENT_IDLE,
            GROWTH_IDLE_CPU_THRESHOLD_PERCENT
        );
        assert_eq!(
            CANDIDATE_MAX_CPU_PERCENT_IDLE,
            PROCESS_IDLE_CPU_THRESHOLD_PERCENT
        );
    }

    #[test]
    fn candidate_normalization_and_grade_constants_are_sane() {
        // Normalization ceilings sit above the rankability floors so there is
        // a real linear region between "rankable at all" and "saturated".
        assert!(CANDIDATE_NORM_WORKING_SET_BYTES > CANDIDATE_MIN_WORKING_SET_BYTES);
        assert!(CANDIDATE_NORM_IDLE_SECS >= CANDIDATE_MIN_IDLE_SECS);
        // Risk-grade ladder: strictly decreasing from full credit, Moderate
        // stays above zero (it is eligible, spec Section 12).
        assert_eq!(CANDIDATE_RISK_SCORE_SAFE, 1.0);
        assert!(CANDIDATE_RISK_SCORE_SAFE > CANDIDATE_RISK_SCORE_LOW);
        assert!(CANDIDATE_RISK_SCORE_LOW > CANDIDATE_RISK_SCORE_MODERATE);
        assert!(CANDIDATE_RISK_SCORE_MODERATE > 0.0);
        // Neutral growth sits between measured-flat (1.0) and measured-fast
        // (0.0) — exactly the midpoint by construction intent.
        assert!((0.0..=1.0).contains(&CANDIDATE_GROWTH_UNMEASURED_NEUTRAL));
        assert!(
            approx_eq(CANDIDATE_GROWTH_UNMEASURED_NEUTRAL, 0.5, 1e-9),
            "neutral must be the midpoint of the growth axis"
        );
        // Preference boost: a tie-breaker, never substance.
        assert!(CANDIDATE_PREF_BOOST_ALWAYS_WHEN_IDLE >= 1.0);
        assert!(CANDIDATE_PREF_BOOST_ALWAYS_WHEN_IDLE < 1.2);
    }

    #[test]
    fn notification_cooldowns_ordered_and_match_spec() {
        assert_eq!(NOTIFY_COOLDOWN_HIGH_PRESSURE_SECS, 15 * 60);
        assert_eq!(NOTIFY_COOLDOWN_CRITICAL_PRESSURE_SECS, 5 * 60);
        assert_eq!(NOTIFY_COOLDOWN_ABNORMAL_GROWTH_PER_PROCESS_SECS, 60 * 60);
        assert_eq!(NOTIFY_COOLDOWN_IGNORE_SECS, 60 * 60);
        assert_eq!(NOTIFY_COOLDOWN_OPTIMIZATION_DONE_SECS, 0);
        // Critical must be more urgent (shorter) than high
        assert!(NOTIFY_COOLDOWN_CRITICAL_PRESSURE_SECS < NOTIFY_COOLDOWN_HIGH_PRESSURE_SECS);
        // Ignore is 1h, same as abnormal growth per-process — both throttle spam
        assert!(NOTIFY_COOLDOWN_IGNORE_SECS >= NOTIFY_COOLDOWN_CRITICAL_PRESSURE_SECS);
        assert!(NOTIFY_COOLDOWN_DONT_SHOW_AGAIN_SENTINEL_SECS == u64::MAX);
        assert!(TRAY_TOOLTIP_THROTTLE_SECS > 0);
        assert!(TRAY_TOOLTIP_THROTTLE_SECS < COOLDOWN_POST_OPTIMIZATION_FREEZE_SECS);
    }

    #[test]
    fn analyzer_thresholds_ordered_and_match_spec() {
        assert_eq!(ANALYZER_T0_SECS, 0);
        assert_eq!(ANALYZER_T10_SECS, 10);
        assert_eq!(ANALYZER_T30_SECS, 30);
        assert!(ANALYZER_T0_SECS < ANALYZER_T10_SECS);
        assert!(ANALYZER_T10_SECS < ANALYZER_T30_SECS);
        assert!((0.0..=1.0).contains(&ANALYZER_REVERT_THRESHOLD_RATIO));
        assert_eq!(ANALYZER_REVERT_THRESHOLD_RATIO, 0.80);
        assert!(ANALYZER_MIN_SUSTAINED_RECOVERY_BYTES > 0);
    }

    #[test]
    fn history_tiers_ordered_and_match_spec() {
        assert_eq!(HISTORY_TIER1_DURATION_SECS, 5 * 60);
        assert_eq!(HISTORY_TIER1_RESOLUTION_SECS, 1);
        assert_eq!(HISTORY_TIER2_DURATION_SECS, 60 * 60);
        assert_eq!(HISTORY_TIER2_RESOLUTION_SECS, 10);
        assert_eq!(HISTORY_TIER3_DURATION_SECS, 24 * 60 * 60);
        assert_eq!(HISTORY_TIER3_RESOLUTION_SECS, 60);
        assert_eq!(HISTORY_SQLITE_MAX_BYTES, 20 * BYTES_PER_MB);
        assert_eq!(HISTORY_VACUUM_INTERVAL_DAYS, 7);
        // Durations strictly increasing
        assert!(HISTORY_TIER1_DURATION_SECS < HISTORY_TIER2_DURATION_SECS);
        assert!(HISTORY_TIER2_DURATION_SECS < HISTORY_TIER3_DURATION_SECS);
        // Resolutions strictly increasing
        assert!(HISTORY_TIER1_RESOLUTION_SECS < HISTORY_TIER2_RESOLUTION_SECS);
        assert!(HISTORY_TIER2_RESOLUTION_SECS < HISTORY_TIER3_RESOLUTION_SECS);
        // Tier3 cap fits budget
        assert!(HISTORY_SQLITE_MAX_BYTES == 20 * 1024 * 1024);
    }

    #[test]
    fn safety_and_smart_thresholds_sane() {
        assert_eq!(SMART_OPTIMIZE_SUSTAINED_PRESSURE_SECS, 30);
        assert_eq!(SAFETY_FOREGROUND_GRACE_SECS, 5);
        assert_eq!(SAFETY_USER_ACTIVE_GRACE_SECS, 5);
        assert_eq!(SAFETY_MIN_IDLE_SECS, CANDIDATE_MIN_IDLE_SECS);
        // Smart trigger is longer than escalate window
        assert!(SMART_OPTIMIZE_SUSTAINED_PRESSURE_SECS >= HYSTERESIS_ESCALATE_SECS);
        // Foreground grace is tiny vs cooldowns
        assert!(SAFETY_FOREGROUND_GRACE_SECS < COOLDOWN_PER_PROCESS_SECS);
        assert!(PROCESS_IDLE_WINDOW_SECS == CANDIDATE_MIN_IDLE_SECS);
    }

    #[test]
    fn byte_helpers_sane() {
        assert_eq!(BYTES_PER_KB, 1024);
        assert_eq!(BYTES_PER_MB, 1024 * 1024);
        assert_eq!(BYTES_PER_GB, 1024 * 1024 * 1024);
        assert_eq!(BYTES_PER_MB, BYTES_PER_KB * 1024);
        assert_eq!(BYTES_PER_GB, BYTES_PER_MB * 1024);
    }

    /// The protected-name list is spec Section 10 data, quoted verbatim:
    /// exactly these thirteen entries, pre-lowered, unique.
    #[test]
    fn risk_protected_process_names_match_spec_section_10() {
        let spec_order = [
            "system",
            "registry",
            "memory compression",
            "smss.exe",
            "csrss.exe",
            "wininit.exe",
            "services.exe",
            "lsass.exe",
            "winlogon.exe",
            "svchost.exe",
            "dwm.exe",
            "fontdrvhost.exe",
            "ctfmon.exe",
        ];
        assert_eq!(RISK_PROTECTED_PROCESS_NAMES.len(), spec_order.len());
        for (actual, expected) in RISK_PROTECTED_PROCESS_NAMES.iter().zip(spec_order) {
            assert_eq!(
                *actual, expected,
                "list must quote spec Section 10 verbatim"
            );
        }
        // Pre-normalized contract: comparisons rely on already-lowercase data.
        for name in RISK_PROTECTED_PROCESS_NAMES {
            assert_eq!(
                name.to_ascii_lowercase(),
                *name,
                "entries must be stored lowercase"
            );
        }
        let unique: std::collections::HashSet<_> =
            RISK_PROTECTED_PROCESS_NAMES.iter().copied().collect();
        assert_eq!(
            unique.len(),
            RISK_PROTECTED_PROCESS_NAMES.len(),
            "no duplicates"
        );
    }

    #[test]
    fn diagnostics_budgets_sane() {
        assert!(LEAK_TEST_MAX_RSS_GROWTH_MB > 0);
        assert_eq!(LEAK_TEST_MAX_RSS_GROWTH_MB, 10);
        assert_eq!(DIAGNOSTICS_IDLE_RSS_BUDGET_MB, 100);
        assert!(DIAGNOSTICS_AVG_CPU_BUDGET_PERCENT > 0.0);
        assert_eq!(DIAGNOSTICS_AVG_CPU_BUDGET_PERCENT, 1.0);
    }
}
