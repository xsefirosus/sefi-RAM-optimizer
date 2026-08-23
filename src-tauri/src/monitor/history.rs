//! Three-tier memory history (plan P2-T6, spec Section 14).
//!
//! Downsampling with explicit retention — never 86,400 raw rows per day:
//!
//! ```text
//! Tier 1:  1s  resolution, in-memory ring, last 5 minutes
//! Tier 2:  10s aggregates, in-memory ring, last 1 hour
//! Tier 3:  60s aggregates, SQLite,         last 24 hours
//! ```
//!
//! Every aggregate carries **min / max / mean** per window so spikes survive
//! downsampling instead of vanishing between chart points. Windows also keep
//! the worst [`PressureLevel`] (severity order, spec Section 8) and the
//! top-5 processes of the window's **peak** sample, so a spike keeps its
//! attribution.
//!
//! Tier 3 lives in SQLite (`rusqlite`, bundled) behind a hard 20 MB cap
//! ([`HISTORY_SQLITE_MAX_BYTES`]): after every flush the file size is checked
//! via `PRAGMA page_count × page_size` and the **oldest rows are pruned** when
//! the cap would be exceeded; rows older than 24 h are age-pruned on the same
//! pass. `VACUUM` runs at most weekly, tracked by a timestamp in the
//! `history_meta` table so restarts do not reset the cadence.
//!
//! Honesty rules inherited from the rest of the codebase: unavailable metrics
//! stay absent (`None`) — a window with no readable pagefile percentage
//! reports `None`, never `0.0`; non-finite inputs are treated as no evidence.
//! Production paths in this module contain no `unwrap`/`expect`/panicking
//! index; every failure surfaces as [`HistoryError`].
//!
//! Wired since plan P2-T7: the sampler feeds every memory snapshot in, and
//! `src/commands.rs` exposes the JSON wire shapes for the chart layer.

use std::path::PathBuf;
use std::time::{Duration, SystemTime};

use parking_lot::Mutex as ParkingMutex;
use rusqlite::{Connection, OptionalExtension};
use serde::{Deserialize, Serialize};

use crate::intelligence::pressure::PressureLevel;
use crate::intelligence::thresholds::{
    HISTORY_SQLITE_MAX_BYTES, HISTORY_TIER1_DURATION_SECS, HISTORY_TIER1_RESOLUTION_SECS,
    HISTORY_TIER2_DURATION_SECS, HISTORY_TIER2_RESOLUTION_SECS, HISTORY_TIER3_DURATION_SECS,
    HISTORY_TIER3_RESOLUTION_SECS, HISTORY_VACUUM_INTERVAL_DAYS,
};

// ── sizing constants (derived from thresholds, spec Section 14) ──────────────

/// Tier 1 ring capacity: 5 minutes at 1 Hz.
const TIER1_CAPACITY: usize =
    (HISTORY_TIER1_DURATION_SECS / HISTORY_TIER1_RESOLUTION_SECS) as usize;

/// Tier 2 ring capacity: 1 hour in 10-second windows.
const TIER2_CAPACITY: usize =
    (HISTORY_TIER2_DURATION_SECS / HISTORY_TIER2_RESOLUTION_SECS) as usize;

/// Tier 2 window width in milliseconds.
const TIER2_WINDOW_MS: u64 = HISTORY_TIER2_RESOLUTION_SECS * 1000;

/// Tier 3 window width in milliseconds.
const TIER3_WINDOW_MS: u64 = HISTORY_TIER3_RESOLUTION_SECS * 1000;

/// Tier 3 retention horizon in milliseconds (24 h).
const TIER3_RETENTION_MS: u64 = HISTORY_TIER3_DURATION_SECS * 1000;

/// Weekly vacuum interval in milliseconds.
const VACUUM_INTERVAL_MS: u64 = HISTORY_VACUUM_INTERVAL_DAYS * 24 * 60 * 60 * 1000;

/// Completed Tier-3 windows buffered in memory before a single transaction
/// flushes them. Bounds worst-case tail loss on crash to <5 minutes while
/// amortizing transaction overhead; [`HistoryStore::flush`] drains sooner.
const TIER3_BATCH_WINDOWS: usize = 5;

/// Oldest-row delete chunk for size-cap pruning. Deleting in chunks keeps any
/// single statement short and converges quickly (each iteration re-measures).
const PRUNE_CHUNK_ROWS: i64 = 120;

/// Minimum accepted database cap in bytes. Below one meaningful page cluster
/// the store would prune itself empty on every flush, which no operator wants.
const MIN_DB_BYTES: u64 = 64 * 1024;

/// Schema DDL. `CREATE IF NOT EXISTS` only — v1 is append-only by design;
/// future schema changes must migrate forward without destroying history.
const SCHEMA_SQL: &str = "
CREATE TABLE IF NOT EXISTS mem_history (
    ts_ms      INTEGER PRIMARY KEY NOT NULL,
    used_min   INTEGER NOT NULL,
    used_max   INTEGER NOT NULL,
    used_mean  REAL    NOT NULL,
    avail_min  INTEGER NOT NULL,
    avail_max  INTEGER NOT NULL,
    avail_mean REAL    NOT NULL,
    commit_min INTEGER NOT NULL,
    commit_max INTEGER NOT NULL,
    commit_mean REAL   NOT NULL,
    pf_min     REAL,
    pf_max     REAL,
    pf_mean    REAL,
    pressure   INTEGER NOT NULL,
    top5_json  TEXT    NOT NULL
);
CREATE TABLE IF NOT EXISTS history_meta (
    key   TEXT PRIMARY KEY NOT NULL,
    value TEXT NOT NULL
);
";

const META_LAST_VACUUM_MS: &str = "last_vacuum_ms";

// ── error taxonomy (seam S4) ─────────────────────────────────────────────────

/// Every fallible path in the history store funnels through this type.
/// No variant panics; callers decide how to degrade.
#[derive(Debug, thiserror::Error)]
pub enum HistoryError {
    /// Underlying SQLite failure (open, write, query, prune).
    #[error("history database error: {0}")]
    Db(#[from] rusqlite::Error),
    /// Stored data failed to decode (corrupt file or foreign schema).
    #[error("history data corrupt: {0}")]
    Corrupt(String),
    /// `range()` called with a value outside the UI range set.
    #[error("invalid history range {requested}s; allowed: 300, 1800, 3600, 21600, 86400")]
    InvalidRange { requested: u64 },
    /// Configuration rejected at the trust boundary (constructor).
    #[error("invalid history configuration: {0}")]
    InvalidConfig(String),
}

// ── data model ───────────────────────────────────────────────────────────────

/// One process worth remembering in history (spec Section 14: top 5 only).
///
/// Serialized to JSON for the Tier-3 `top5_json` column; camelCase keys are
/// the deliberate storage format so the future chart wire layer can reuse it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TopProcess {
    /// Image name without path, e.g. `"chrome.exe"`.
    pub name: String,
    /// Working set at sampling time, bytes.
    pub working_set_bytes: u64,
}

/// One instantaneous history sample pushed by the sampler (once wired).
///
/// Timestamps follow the repo-wide convention: Unix epoch **milliseconds**
/// held as `u64` (see `platform/types.rs`). Callers pass whatever they
/// measured; the store sanitizes at this trust boundary — it never trusts
/// caller ordering of `top_processes` and never stores non-finite floats.
#[derive(Debug, Clone, PartialEq)]
pub struct HistorySample {
    /// Unix epoch milliseconds.
    pub ts_ms: u64,
    /// Physical bytes in use (total − available).
    pub used_physical_bytes: u64,
    /// Physical bytes available to processes (free + standby).
    pub available_physical_bytes: u64,
    /// Current commit charge, bytes.
    pub commit_usage_bytes: u64,
    /// Paging File `% Usage`; `None` when the counter is unavailable —
    /// honest absence per spec Section 6, never fabricated as 0.0.
    pub pagefile_usage_percentage: Option<f64>,
    /// Classified pressure level for this sample (spec Section 8).
    pub pressure: PressureLevel,
    /// Candidate top processes; the store keeps the largest five by
    /// working set regardless of caller order (top-5-only rule).
    pub top_processes: Vec<TopProcess>,
}

/// Min / max / mean triple for a byte-count metric inside one window.
///
/// `mean` is the exact arithmetic mean over every raw sample merged into the
/// window (`f64`). Min and max are exact `u64` values — this pair is what
/// makes spikes survive downsampling (spec Section 14).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MetricAgg {
    /// Smallest observation in the window.
    pub min: u64,
    /// Largest observation in the window.
    pub max: u64,
    /// Arithmetic mean over the window's raw samples.
    pub mean: f64,
}

/// Min / max / mean for a ratio metric (pagefile %). Whole-window absence
/// (`None`) means no evidence was recorded — never a fabricated number.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RatioAgg {
    /// Smallest finite observation; `None` if none existed.
    pub min: Option<f64>,
    /// Largest finite observation; `None` if none existed.
    pub max: Option<f64>,
    /// Mean over the observations that existed; `None` if none existed.
    pub mean: Option<f64>,
}

/// One chart-ready point at any resolution.
///
/// Tier-1 points carry `min == max == mean` (raw sample). Resolution is the
/// caller's concern via the queried range; the shape is uniform so the chart
/// layer swaps datasets without branching (plan P2-T7).
#[derive(Debug, Clone, PartialEq)]
pub struct HistoryPoint {
    /// Window start (or raw sample time), Unix epoch milliseconds.
    pub ts_ms: u64,
    /// RAM usage aggregate.
    pub used: MetricAgg,
    /// Available RAM aggregate.
    pub available: MetricAgg,
    /// Commit charge aggregate.
    pub commit: MetricAgg,
    /// Pagefile % aggregate; `None` = no evidence in the window.
    pub pagefile: Option<RatioAgg>,
    /// Worst pressure level observed in the window.
    pub pressure_worst: PressureLevel,
    /// Top processes of the window's peak sample (≤ 5, working-set desc).
    pub top_processes: Vec<TopProcess>,
}

/// Finalized window aggregate — the internal currency shared by the Tier-2
/// ring, the Tier-3 pending buffer, and the SQLite row shape.
#[derive(Debug, Clone, PartialEq)]
struct WindowAgg {
    window_start_ms: u64,
    used: MetricAgg,
    available: MetricAgg,
    commit: MetricAgg,
    pagefile: Option<RatioAgg>,
    pressure_worst: PressureLevel,
    top_processes: Vec<TopProcess>,
}

impl WindowAgg {
    fn to_point(&self) -> HistoryPoint {
        HistoryPoint {
            ts_ms: self.window_start_ms,
            used: self.used,
            available: self.available,
            commit: self.commit,
            pagefile: self.pagefile,
            pressure_worst: self.pressure_worst,
            top_processes: self.top_processes.clone(),
        }
    }

    fn from_row(row: &rusqlite::Row<'_>) -> Result<Self, HistoryError> {
        let ts_i64: i64 = row.get("ts_ms")?;
        let ts_ms = u64::try_from(ts_i64)
            .map_err(|_| HistoryError::Corrupt(format!("negative ts_ms {ts_i64}")))?;
        let get_u = |col: &str| -> Result<u64, HistoryError> {
            let v: i64 = row.get(col)?;
            u64::try_from(v).map_err(|_| HistoryError::Corrupt(format!("negative {col} {v}")))
        };
        let get_f = |col: &str| -> Result<f64, HistoryError> { Ok(row.get(col)?) };
        let pf_min: Option<f64> = row.get("pf_min")?;
        let pf_max: Option<f64> = row.get("pf_max")?;
        let pf_mean: Option<f64> = row.get("pf_mean")?;
        // Presence bits must agree: the writer stores all three or none.
        let pagefile = match (pf_min, pf_max, pf_mean) {
            (Some(min), Some(max), Some(mean)) => Some(RatioAgg {
                min: Some(min),
                max: Some(max),
                mean: Some(mean),
            }),
            (None, None, None) => None,
            (mins, maxs, means) => {
                return Err(HistoryError::Corrupt(format!(
                    "partial pagefile aggregate mins={mins:?} maxs={maxs:?} means={means:?}"
                )));
            }
        };
        let pressure_ord: i64 = row.get("pressure")?;
        let pressure_worst = level_from_u8(u8::try_from(pressure_ord).map_err(|_| {
            HistoryError::Corrupt(format!("pressure ordinal out of range: {pressure_ord}"))
        })?)
        .ok_or_else(|| {
            HistoryError::Corrupt(format!("unknown pressure ordinal: {pressure_ord}"))
        })?;
        let top_json: String = row.get("top5_json")?;
        let top_processes: Vec<TopProcess> = serde_json::from_str(&top_json)
            .map_err(|err| HistoryError::Corrupt(format!("bad top5_json: {err}")))?;
        Ok(Self {
            window_start_ms: ts_ms,
            used: MetricAgg {
                min: get_u("used_min")?,
                max: get_u("used_max")?,
                mean: get_f("used_mean")?,
            },
            available: MetricAgg {
                min: get_u("avail_min")?,
                max: get_u("avail_max")?,
                mean: get_f("avail_mean")?,
            },
            commit: MetricAgg {
                min: get_u("commit_min")?,
                max: get_u("commit_max")?,
                mean: get_f("commit_mean")?,
            },
            pagefile,
            pressure_worst,
            top_processes,
        })
    }
}

/// Per-window mutable accumulator fed by raw samples; finished into a
/// [`WindowAgg`] when its window closes. Sums use `u128` so even adversarial
/// `u64::MAX` inputs cannot distort the mean.
#[derive(Debug, Clone)]
struct WindowAcc {
    window_start_ms: u64,
    count: u64,
    used_min: u64,
    used_max: u64,
    used_sum: u128,
    avail_min: u64,
    avail_max: u64,
    avail_sum: u128,
    commit_min: u64,
    commit_max: u64,
    commit_sum: u128,
    pf_present: bool,
    pf_min: f64,
    pf_max: f64,
    pf_sum: f64,
    pressure_worst: PressureLevel,
    peak_used: u64,
    peak_top: Vec<TopProcess>,
}

impl WindowAcc {
    fn first(sample: &SanitizedSample, window_start_ms: u64) -> Self {
        let mut acc = Self {
            window_start_ms,
            count: 0,
            used_min: sample.used_physical_bytes,
            used_max: sample.used_physical_bytes,
            used_sum: 0,
            avail_min: sample.available_physical_bytes,
            avail_max: sample.available_physical_bytes,
            avail_sum: 0,
            commit_min: sample.commit_usage_bytes,
            commit_max: sample.commit_usage_bytes,
            commit_sum: 0,
            pf_present: false,
            pf_min: f64::INFINITY,
            pf_max: f64::NEG_INFINITY,
            pf_sum: 0.0,
            pressure_worst: sample.pressure,
            peak_used: 0,
            peak_top: Vec::new(),
        };
        acc.push(sample);
        acc
    }

    fn push(&mut self, sample: &SanitizedSample) {
        self.count += 1;
        self.used_min = self.used_min.min(sample.used_physical_bytes);
        self.used_max = self.used_max.max(sample.used_physical_bytes);
        self.used_sum += u128::from(sample.used_physical_bytes);
        self.avail_min = self.avail_min.min(sample.available_physical_bytes);
        self.avail_max = self.avail_max.max(sample.available_physical_bytes);
        self.avail_sum += u128::from(sample.available_physical_bytes);
        self.commit_min = self.commit_min.min(sample.commit_usage_bytes);
        self.commit_max = self.commit_max.max(sample.commit_usage_bytes);
        self.commit_sum += u128::from(sample.commit_usage_bytes);
        if let Some(pf) = sample.pagefile_usage_percentage {
            self.pf_present = true;
            self.pf_min = self.pf_min.min(pf);
            self.pf_max = self.pf_max.max(pf);
            self.pf_sum += pf;
        }
        if sample.pressure > self.pressure_worst {
            self.pressure_worst = sample.pressure;
        }
        // `<=` so equal-usage later samples refresh attribution deterministically.
        if self.peak_used <= sample.used_physical_bytes {
            self.peak_used = sample.used_physical_bytes;
            self.peak_top = sample.top_processes.clone();
        }
    }

    fn finish(self) -> WindowAgg {
        let count = self.count as f64;
        let pagefile = if self.pf_present {
            let n = self.count.max(1) as f64;
            Some(RatioAgg {
                min: Some(self.pf_min),
                max: Some(self.pf_max),
                mean: Some(self.pf_sum / n),
            })
        } else {
            None
        };
        WindowAgg {
            window_start_ms: self.window_start_ms,
            used: MetricAgg {
                min: self.used_min,
                max: self.used_max,
                mean: self.mean_of(self.used_sum, count),
            },
            available: MetricAgg {
                min: self.avail_min,
                max: self.avail_max,
                mean: self.mean_of(self.avail_sum, count),
            },
            commit: MetricAgg {
                min: self.commit_min,
                max: self.commit_max,
                mean: self.mean_of(self.commit_sum, count),
            },
            pagefile,
            pressure_worst: self.pressure_worst,
            top_processes: self.peak_top,
        }
    }

    fn mean_of(&self, sum: u128, count: f64) -> f64 {
        if count == 0.0 {
            return 0.0;
        }
        sum as f64 / count
    }
}

/// Sanitized copy of a [`HistorySample`] after boundary validation.
/// Window buckets are computed per tier in [`feed_window`], not stored here.
#[derive(Debug, Clone)]
struct SanitizedSample {
    ts_ms: u64,
    used_physical_bytes: u64,
    available_physical_bytes: u64,
    commit_usage_bytes: u64,
    pagefile_usage_percentage: Option<f64>,
    pressure: PressureLevel,
    top_processes: Vec<TopProcess>,
}

/// Encode a [`PressureLevel`] as a stable ordinal for SQLite storage.
fn level_to_u8(level: PressureLevel) -> u8 {
    match level {
        PressureLevel::Normal => 0,
        PressureLevel::Low => 1,
        PressureLevel::Moderate => 2,
        PressureLevel::High => 3,
        PressureLevel::Critical => 4,
    }
}

/// Decode a stored ordinal back into a [`PressureLevel`]; `None` = corrupt.
fn level_from_u8(ord: u8) -> Option<PressureLevel> {
    match ord {
        0 => Some(PressureLevel::Normal),
        1 => Some(PressureLevel::Low),
        2 => Some(PressureLevel::Moderate),
        3 => Some(PressureLevel::High),
        4 => Some(PressureLevel::Critical),
        _ => None,
    }
}

/// Wall-clock epoch milliseconds; falls back to 0 if the clock is before the
/// epoch (which only disables vacuum scheduling — never a panic).
fn epoch_ms_now() -> u64 {
    SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map(|d| u64::try_from(d.as_millis()).unwrap_or(0))
        .unwrap_or(0)
}

// ── query seam (S2) ──────────────────────────────────────────────────────────

/// The five UI time ranges (spec Sections 14 and 17).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HistoryRange {
    /// Last 5 minutes — served from the Tier-1 raw ring.
    FiveMinutes,
    /// Last 30 minutes — Tier-2 aggregates.
    ThirtyMinutes,
    /// Last hour — Tier-2 aggregates.
    OneHour,
    /// Last 6 hours — Tier-3 SQLite aggregates.
    SixHours,
    /// Last 24 hours — Tier-3 SQLite aggregates.
    TwentyFourHours,
}

impl HistoryRange {
    /// Map a raw second count onto a UI range; anything outside the fixed
    /// set is rejected (trust boundary — the chart layer sends these values).
    #[must_use]
    pub fn from_secs(range_secs: u64) -> Option<Self> {
        match range_secs {
            300 => Some(Self::FiveMinutes),
            1800 => Some(Self::ThirtyMinutes),
            3600 => Some(Self::OneHour),
            21_600 => Some(Self::SixHours),
            86_400 => Some(Self::TwentyFourHours),
            _ => None,
        }
    }

    /// Range length in seconds.
    #[must_use]
    pub fn as_secs(self) -> u64 {
        match self {
            Self::FiveMinutes => 300,
            Self::ThirtyMinutes => 1800,
            Self::OneHour => 3600,
            Self::SixHours => 21_600,
            Self::TwentyFourHours => 86_400,
        }
    }

    /// Short display label for the range selector.
    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Self::FiveMinutes => "5m",
            Self::ThirtyMinutes => "30m",
            Self::OneHour => "1h",
            Self::SixHours => "6h",
            Self::TwentyFourHours => "24h",
        }
    }
}

/// Query result: which range was answered and its points, oldest first.
#[derive(Debug, Clone, PartialEq)]
pub struct SeriesView {
    /// The range that was selected for this query.
    pub range: HistoryRange,
    /// Points ordered oldest → newest.
    pub points: Vec<HistoryPoint>,
}

// ── configuration ────────────────────────────────────────────────────────────

/// Store configuration. Defaults mirror the thresholds module; the database
/// cap is overridable so operators (and tests) can shrink it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HistoryConfig {
    /// Hard cap for the SQLite file in bytes; pruning kicks in beyond this.
    pub max_db_bytes: u64,
}

impl Default for HistoryConfig {
    fn default() -> Self {
        Self {
            max_db_bytes: HISTORY_SQLITE_MAX_BYTES,
        }
    }
}

// ── the store ────────────────────────────────────────────────────────────────

struct Inner {
    t1: std::collections::VecDeque<SanitizedSample>,
    t2: std::collections::VecDeque<WindowAgg>,
    t2_open: Option<WindowAcc>,
    t3_pending: Vec<WindowAgg>,
    t3_open: Option<WindowAcc>,
    conn: Connection,
    newest_ts_ms: Option<u64>,
}

/// Three-tier bounded memory history (spec Section 14).
///
/// Cheap to clone into Tauri managed state: interior mutability behind a
/// [`parking_lot::Mutex`], `Send + Sync` (pinned by test).
pub struct HistoryStore {
    inner: ParkingMutex<Inner>,
    config: HistoryConfig,
}

impl HistoryStore {
    /// Open (creating if needed) the history database at `db_path` with
    /// default configuration (spec cap: 20 MB).
    pub fn open(db_path: PathBuf) -> Result<Self, HistoryError> {
        Self::open_with(db_path, HistoryConfig::default())
    }

    /// Open with an explicit configuration. `max_db_bytes` must be at least
    /// [`MIN_DB_BYTES`]; anything smaller is rejected up front (trust-boundary
    /// validation — a cap below the floor would prune the store empty).
    pub fn open_with(db_path: PathBuf, config: HistoryConfig) -> Result<Self, HistoryError> {
        if config.max_db_bytes < MIN_DB_BYTES {
            return Err(HistoryError::InvalidConfig(format!(
                "max_db_bytes {} is below the {}-byte floor",
                config.max_db_bytes, MIN_DB_BYTES
            )));
        }
        let conn = Connection::open(&db_path)?;
        conn.busy_timeout(Duration::from_millis(2_000))?;
        conn.execute_batch(SCHEMA_SQL)?;
        // Reopen continuity: the newest persisted timestamp seeds the same
        // state a live session would have, so range()/age-prune work before
        // the first push after a restart.
        let newest_persisted: Option<i64> =
            conn.query_row("SELECT MAX(ts_ms) FROM mem_history", [], |row| row.get(0))?;
        // Fresh databases seed "now" so the first real vacuum waits a week
        // instead of firing immediately; stale markers trigger VACUUM here.
        maybe_vacuum(&conn, epoch_ms_now())?;
        let inner = Inner {
            t1: std::collections::VecDeque::with_capacity(TIER1_CAPACITY + 1),
            t2: std::collections::VecDeque::with_capacity(TIER2_CAPACITY + 1),
            t2_open: None,
            t3_pending: Vec::new(),
            t3_open: None,
            conn,
            newest_ts_ms: newest_persisted.and_then(|v| u64::try_from(v).ok()),
        };
        Ok(Self {
            inner: ParkingMutex::new(inner),
            config,
        })
    }

    /// Push one sample into the tiers. Sanitizes at the boundary (top-5
    /// enforcement, non-finite rejection) and fans out: Tier-1 ring, Tier-2
    /// 10 s windows, Tier-3 60 s windows (buffered, batch-flushed).
    pub fn push_sample(&self, sample: HistorySample) -> Result<(), HistoryError> {
        let sanitized = sanitize(sample);
        let mut inner = self.inner.lock();

        inner.newest_ts_ms = Some(match inner.newest_ts_ms {
            Some(newest) => newest.max(sanitized.ts_ms),
            None => sanitized.ts_ms,
        });

        // Tier 1: raw ring, keep the last five minutes (inclusive cutoff).
        let newest = inner.newest_ts_ms.unwrap_or_default();
        let tier1_cutoff = newest.saturating_sub(HISTORY_TIER1_DURATION_SECS * 1000);
        inner.t1.push_back(sanitized.clone());
        while matches!(inner.t1.front(), Some(front) if front.ts_ms < tier1_cutoff)
            || inner.t1.len() > TIER1_CAPACITY
        {
            if inner.t1.pop_front().is_none() {
                break;
            }
        }

        // Tier 2: 10 s windows in memory. The ring plus the open window stay
        // within capacity together so queries never over-report.
        if let Some(closed) = feed_window(&mut inner.t2_open, &sanitized, TIER2_WINDOW_MS) {
            inner.t2.push_back(closed);
            while inner.t2.len() + usize::from(inner.t2_open.is_some()) > TIER2_CAPACITY {
                if inner.t2.pop_front().is_none() {
                    break;
                }
            }
        }

        // Tier 3: 60 s windows buffered for a batched SQLite transaction.
        if let Some(closed) = feed_window(&mut inner.t3_open, &sanitized, TIER3_WINDOW_MS) {
            inner.t3_pending.push(closed);
            if inner.t3_pending.len() >= TIER3_BATCH_WINDOWS {
                flush_locked(&mut inner, self.config.max_db_bytes)?;
            }
        }
        Ok(())
    }

    /// Query one of the five UI ranges. Returns points oldest-first from the
    /// appropriate tier; Tier-3 answers include windows still pending flush
    /// so the chart is never missing the newest minute.
    pub fn range(&self, range_secs: u64) -> Result<SeriesView, HistoryError> {
        let range = HistoryRange::from_secs(range_secs).ok_or(HistoryError::InvalidRange {
            requested: range_secs,
        })?;
        let inner = self.inner.lock();
        let newest = match inner.newest_ts_ms {
            Some(newest) => newest,
            None => {
                return Ok(SeriesView {
                    range,
                    points: Vec::new(),
                })
            }
        };
        let cutoff = newest.saturating_sub(range.as_secs() * 1000);
        let mut points = match range {
            HistoryRange::FiveMinutes => inner
                .t1
                .iter()
                .filter(|s| s.ts_ms >= cutoff)
                .map(raw_sample_point)
                .collect::<Vec<_>>(),
            HistoryRange::ThirtyMinutes | HistoryRange::OneHour => {
                let mut pts = inner
                    .t2
                    .iter()
                    .filter(|agg| agg.window_start_ms >= cutoff)
                    .map(WindowAgg::to_point)
                    .collect::<Vec<_>>();
                // The in-progress window is real data — include its partial
                // aggregate so the chart shows the live minute.
                if let Some(partial) = inner.t2_open.clone().map(WindowAcc::finish) {
                    if partial.window_start_ms >= cutoff {
                        pts.push(partial.to_point());
                    }
                }
                pts
            }
            HistoryRange::SixHours | HistoryRange::TwentyFourHours => {
                let mut pts = Vec::new();
                let mut stmt = inner.conn.prepare(
                    "SELECT ts_ms, used_min, used_max, used_mean, avail_min, avail_max, \
                     avail_mean, commit_min, commit_max, commit_mean, pf_min, pf_max, \
                     pf_mean, pressure, top5_json FROM mem_history \
                     WHERE ts_ms >= ?1 ORDER BY ts_ms ASC",
                )?;
                let mut rows = stmt.query([cutoff as i64])?;
                while let Some(row) = rows.next()? {
                    pts.push(WindowAgg::from_row(row)?.to_point());
                }
                // Merge windows not yet flushed to disk so the tail is fresh,
                // then the live partial window on top.
                pts.extend(
                    inner
                        .t3_pending
                        .iter()
                        .filter(|agg| agg.window_start_ms >= cutoff)
                        .map(WindowAgg::to_point),
                );
                if let Some(partial) = inner.t3_open.clone().map(WindowAcc::finish) {
                    if partial.window_start_ms >= cutoff {
                        pts.push(partial.to_point());
                    }
                }
                pts
            }
        };
        points.sort_unstable_by_key(|point| point.ts_ms);
        Ok(SeriesView { range, points })
    }

    /// Durably write all pending Tier-3 windows in one transaction, then run
    /// age-prune, size-cap prune, and (if due) the weekly vacuum. Returns the
    /// number of windows written. Call on shutdown; `push_sample` also calls
    /// this automatically once [`TIER3_BATCH_WINDOWS`] accumulate.
    pub fn flush(&self) -> Result<usize, HistoryError> {
        let mut inner = self.inner.lock();
        flush_locked(&mut inner, self.config.max_db_bytes)
    }

    /// Current SQLite file size as `page_count × page_size` — the same
    /// measurement the size-cap prune uses. Exposed for the Diagnostics
    /// self-monitoring panel (spec Section 19).
    pub fn db_bytes(&self) -> Result<u64, HistoryError> {
        let inner = self.inner.lock();
        db_file_bytes(&inner.conn)
    }
}

// ── internals (pure helpers + SQLite plumbing) ───────────────────────────────

/// Bucket a timestamp to its window start (`window_ms` aligned floor).
/// A timestamp exactly on a boundary belongs to the newer window.
fn bucket_start(ts_ms: u64, window_ms: u64) -> u64 {
    ts_ms / window_ms * window_ms
}

/// Merge a sanitized sample into the open accumulator for its window; when
/// the sample belongs to a newer window, close and return the previous one.
/// Samples older than the open window are dropped upstream by monotonicity
/// of the sampler stream (late data would otherwise resurrect closed rows).
fn feed_window(
    slot: &mut Option<WindowAcc>,
    sample: &SanitizedSample,
    window_ms: u64,
) -> Option<WindowAgg> {
    let want_start = bucket_start(sample.ts_ms, window_ms);
    match slot {
        Some(acc) if acc.window_start_ms == want_start => {
            acc.push(sample);
            None
        }
        Some(acc) => {
            let finished = std::mem::replace(acc, WindowAcc::first(sample, want_start)).finish();
            Some(finished)
        }
        None => {
            *slot = Some(WindowAcc::first(sample, want_start));
            None
        }
    }
}

/// Trust-boundary sanitization: enforce top-5 (sorted by working set desc,
/// name tiebreak), reject non-finite ratios as no evidence, align buckets.
fn sanitize(sample: HistorySample) -> SanitizedSample {
    let mut top = sample.top_processes;
    top.sort_by(|a, b| {
        b.working_set_bytes
            .cmp(&a.working_set_bytes)
            .then_with(|| a.name.cmp(&b.name))
    });
    top.truncate(5);
    SanitizedSample {
        ts_ms: sample.ts_ms,
        used_physical_bytes: sample.used_physical_bytes,
        available_physical_bytes: sample.available_physical_bytes,
        commit_usage_bytes: sample.commit_usage_bytes,
        pagefile_usage_percentage: sample
            .pagefile_usage_percentage
            .filter(|value| value.is_finite()),
        pressure: sample.pressure,
        top_processes: top,
    }
}

/// Tier-1 view of a raw sample: identity aggregate (min == max == mean).
fn raw_sample_point(sample: &SanitizedSample) -> HistoryPoint {
    let value = MetricAgg {
        min: sample.used_physical_bytes,
        max: sample.used_physical_bytes,
        mean: sample.used_physical_bytes as f64,
    };
    let available = MetricAgg {
        min: sample.available_physical_bytes,
        max: sample.available_physical_bytes,
        mean: sample.available_physical_bytes as f64,
    };
    let commit = MetricAgg {
        min: sample.commit_usage_bytes,
        max: sample.commit_usage_bytes,
        mean: sample.commit_usage_bytes as f64,
    };
    let pagefile = sample.pagefile_usage_percentage.map(|value| RatioAgg {
        min: Some(value),
        max: Some(value),
        mean: Some(value),
    });
    HistoryPoint {
        ts_ms: sample.ts_ms,
        used: value,
        available,
        commit,
        pagefile,
        pressure_worst: sample.pressure,
        top_processes: sample.top_processes.clone(),
    }
}

/// Insert one finalized window. `INSERT OR REPLACE` makes retries of the
/// same window idempotent instead of constraint errors.
fn insert_window(conn: &Connection, agg: &WindowAgg) -> Result<(), HistoryError> {
    let top_json = serde_json::to_string(&agg.top_processes)
        .map_err(|err| HistoryError::Corrupt(format!("top5 serialize failed: {err}")))?;
    let (pf_min, pf_max, pf_mean) = match agg.pagefile {
        Some(ratio) => (ratio.min, ratio.max, ratio.mean),
        None => (None, None, None),
    };
    conn.execute(
        "INSERT OR REPLACE INTO mem_history (
            ts_ms, used_min, used_max, used_mean,
            avail_min, avail_max, avail_mean,
            commit_min, commit_max, commit_mean,
            pf_min, pf_max, pf_mean, pressure, top5_json
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15)",
        rusqlite::params![
            agg.window_start_ms as i64,
            agg.used.min as i64,
            agg.used.max as i64,
            agg.used.mean,
            agg.available.min as i64,
            agg.available.max as i64,
            agg.available.mean,
            agg.commit.min as i64,
            agg.commit.max as i64,
            agg.commit.mean,
            pf_min,
            pf_max,
            pf_mean,
            i64::from(level_to_u8(agg.pressure_worst)),
            top_json,
        ],
    )?;
    Ok(())
}

/// File size exactly as the spec cap measures it: pages on disk.
fn db_file_bytes(conn: &Connection) -> Result<u64, HistoryError> {
    let pages: i64 = conn.query_row("PRAGMA page_count", [], |row| row.get(0))?;
    let page_size: i64 = conn.query_row("PRAGMA page_size", [], |row| row.get(0))?;
    Ok(u64::try_from(pages.saturating_mul(page_size)).unwrap_or(u64::MAX))
}

/// Prune oldest rows until the file fits the cap (spec Section 14: prune
/// oldest on write). `DELETE` only moves pages to the freelist — `page_count`
/// keeps the high-water mark — so each deletion round is followed by
/// `VACUUM` to actually return pages to the OS before re-measuring. The file
/// is ≤ 20 MB by construction, so this stays cheap. An exhausted table
/// (cap below header overhead) logs and stops rather than looping forever.
fn enforce_size_cap(conn: &Connection, cap_bytes: u64) -> Result<(), HistoryError> {
    loop {
        if db_file_bytes(conn)? <= cap_bytes {
            return Ok(());
        }
        let deleted = conn.execute(
            "DELETE FROM mem_history WHERE ts_ms IN \
             (SELECT ts_ms FROM mem_history ORDER BY ts_ms ASC LIMIT ?1)",
            [PRUNE_CHUNK_ROWS],
        )?;
        if deleted == 0 {
            tracing::debug!(cap_bytes, "history db cannot shrink further under size cap");
            return Ok(());
        }
        conn.execute_batch("VACUUM")?;
    }
}

/// Read a meta-table string value.
fn get_meta(conn: &Connection, key: &str) -> Result<Option<String>, HistoryError> {
    Ok(conn
        .query_row(
            "SELECT value FROM history_meta WHERE key = ?1",
            [key],
            |row| row.get(0),
        )
        .optional()?)
}

/// Write a meta-table string value.
fn set_meta(conn: &Connection, key: &str, value: u64) -> Result<(), HistoryError> {
    conn.execute(
        "INSERT OR REPLACE INTO history_meta(key, value) VALUES (?1, ?2)",
        rusqlite::params![key, value.to_string()],
    )?;
    Ok(())
}

/// Run VACUUM at most weekly (spec Section 14), tracked durably so restarts
/// do not reset the cadence. Runs outside any transaction (SQLite requires
/// it); a missing or corrupt marker self-heals to "vacuum now".
fn maybe_vacuum(conn: &Connection, now_ms: u64) -> Result<(), HistoryError> {
    let last = match get_meta(conn, META_LAST_VACUUM_MS)? {
        None => return set_meta(conn, META_LAST_VACUUM_MS, now_ms),
        Some(raw) => raw.parse::<u64>().unwrap_or(0),
    };
    if now_ms.saturating_sub(last) >= VACUUM_INTERVAL_MS {
        conn.execute_batch("VACUUM")?;
        set_meta(conn, META_LAST_VACUUM_MS, now_ms)?;
        tracing::debug!("history database vacuumed (weekly cadence)");
    }
    Ok(())
}

/// Flush pending Tier-3 windows (one transaction), then age-prune beyond
/// 24 h, enforce the size cap, and honor the vacuum schedule. Lock held by
/// the caller; returns the number of windows written.
fn flush_locked(inner: &mut Inner, cap_bytes: u64) -> Result<usize, HistoryError> {
    // Finalize the in-progress window so a shutdown flush loses nothing:
    // a partial 60 s aggregate over real samples is honest data.
    if let Some(acc) = inner.t3_open.take() {
        inner.t3_pending.push(acc.finish());
    }
    let pending = std::mem::take(&mut inner.t3_pending);
    if !pending.is_empty() {
        let tx = inner.conn.transaction()?;
        for agg in &pending {
            insert_window(&tx, agg)?;
        }
        // Age-based retention: tier 3 keeps exactly the last 24 hours
        // relative to the newest sample seen (synthetic-clock friendly).
        if let Some(newest) = inner.newest_ts_ms {
            let cutoff = newest.saturating_sub(TIER3_RETENTION_MS);
            tx.execute("DELETE FROM mem_history WHERE ts_ms < ?1", [cutoff as i64])?;
        }
        tx.commit()?;
    }
    enforce_size_cap(&inner.conn, cap_bytes)?;
    maybe_vacuum(&inner.conn, epoch_ms_now())?;
    Ok(pending.len())
}

// ── tests ────────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    // 60 s-aligned synthetic epoch: every sample stream maps onto clean
    // windows (a real clock is aligned the same way by bucket_start()).
    const BASE_TS: u64 = 1_700_000_040_000;

    /// Best-effort unique temp directory (stdlib only, house pattern from
    /// P1-T8): pid + nanos + atomic counter; removed on drop when possible.
    struct TempDir(PathBuf);

    impl TempDir {
        fn new(label: &str) -> Self {
            static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
            let n = COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let nanos = SystemTime::now()
                .duration_since(SystemTime::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0);
            let dir = std::env::temp_dir().join(format!(
                "sefiram-history-{label}-{}-{nanos}-{n}",
                std::process::id()
            ));
            std::fs::create_dir_all(&dir).expect("create temp dir");
            TempDir(dir)
        }

        fn path(&self) -> PathBuf {
            self.0.join("history.sqlite")
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn mb(bytes: u64) -> u64 {
        bytes * 1024 * 1024
    }

    fn sample(ts_ms: u64, used_mb: u64) -> HistorySample {
        HistorySample {
            ts_ms,
            used_physical_bytes: mb(used_mb),
            available_physical_bytes: mb(16_384 - used_mb.min(16_383)),
            commit_usage_bytes: mb(used_mb * 2),
            pagefile_usage_percentage: Some(10.0),
            pressure: PressureLevel::Normal,
            top_processes: vec![TopProcess {
                name: "base.exe".into(),
                working_set_bytes: mb(100),
            }],
        }
    }

    fn push_mb(store: &HistoryStore, ts_ms: u64, used_mb: u64) {
        store
            .push_sample(sample(ts_ms, used_mb))
            .expect("push sample");
    }

    fn approx(actual: f64, expected: f64) {
        assert!(
            (actual - expected).abs() < 1e-9,
            "expected {expected}, got {actual}"
        );
    }

    // ── seam S4: construction & validation ───────────────────────────────

    #[test]
    fn level_roundtrip_all_variants() {
        for level in [
            PressureLevel::Normal,
            PressureLevel::Low,
            PressureLevel::Moderate,
            PressureLevel::High,
            PressureLevel::Critical,
        ] {
            assert_eq!(level_from_u8(level_to_u8(level)), Some(level));
        }
        assert_eq!(level_from_u8(5), None);
        assert_eq!(level_from_u8(255), None);
    }

    #[test]
    fn store_is_send_sync_for_managed_state() {
        fn assert_send_sync<T: Send + Sync>() {}
        assert_send_sync::<HistoryStore>();
    }

    #[test]
    fn open_creates_reusable_database() {
        let tmp = TempDir::new("open");
        let path = tmp.path();
        {
            let store = HistoryStore::open(path.clone()).expect("first open");
            store.flush().expect("flush empty");
        }
        // Second open against the same file must succeed (schema IF NOT EXISTS).
        let store = HistoryStore::open(path.clone()).expect("reopen");
        store.flush().expect("flush again");
    }

    #[test]
    fn open_fails_cleanly_on_unwritable_path() {
        let tmp = TempDir::new("badpath");
        let nested = tmp.0.join("nope").join("deeper").join("db.sqlite");
        let result = HistoryStore::open(nested);
        assert!(result.is_err(), "missing parent directory must be Err");
    }

    #[test]
    fn config_rejects_caps_below_floor() {
        let tmp = TempDir::new("tinycap");
        let tiny = HistoryStore::open_with(tmp.path(), HistoryConfig { max_db_bytes: 1 });
        assert!(tiny.is_err(), "1-byte cap must be rejected");
        let zero = HistoryStore::open_with(tmp.path(), HistoryConfig { max_db_bytes: 0 });
        assert!(zero.is_err(), "zero cap must be rejected");
    }

    #[test]
    fn range_validates_the_five_ui_ranges_only() {
        let tmp = TempDir::new("ranges");
        let store = HistoryStore::open(tmp.path()).expect("open");
        for secs in [300u64, 1800, 3600, 21_600, 86_400] {
            let view = store.range(secs).expect("valid UI range");
            assert_eq!(view.range.as_secs(), secs);
            assert!(view.points.is_empty(), "empty store yields no points");
        }
        for bad in [0, 299, 301, 1234, 999_999, u64::MAX] {
            assert!(
                matches!(
                    store.range(bad),
                    Err(HistoryError::InvalidRange { requested }) if requested == bad
                ),
                "{bad}s must be rejected"
            );
        }
    }

    // ── seam S1: fan-out, aggregation, eviction ──────────────────────────

    #[test]
    fn tier1_serves_raw_points_with_identity_aggregates() {
        let tmp = TempDir::new("t1raw");
        let store = HistoryStore::open(tmp.path()).expect("open");
        for sec in 0..5 {
            push_mb(&store, BASE_TS + sec * 1000, 8000 + sec);
        }
        let view = store.range(300).expect("range");
        assert_eq!(view.range, HistoryRange::FiveMinutes);
        assert_eq!(view.points.len(), 5);
        let first = &view.points[0];
        assert_eq!(first.ts_ms, BASE_TS);
        assert_eq!(first.used.min, first.used.max);
        approx(first.used.mean, first.used.min as f64);
        assert_eq!(first.pressure_worst, PressureLevel::Normal);
    }

    #[test]
    fn tier1_ring_evicts_at_five_minute_boundary_inclusively() {
        let tmp = TempDir::new("t1evict");
        let store = HistoryStore::open(tmp.path()).expect("open");
        // 300 samples fill the ring exactly.
        for sec in 0..300 {
            push_mb(&store, BASE_TS + sec * 1000, 8000);
        }
        let full = store.range(300).expect("range");
        assert_eq!(full.points.len(), TIER1_CAPACITY);
        assert_eq!(full.points[0].ts_ms, BASE_TS, "oldest still present");

        // One more sample: the oldest (BASE_TS) is evicted; the sample at
        // BASE_TS + 1000 remains. Newest − 5 min = BASE_TS + 1000, retained
        // by the inclusive cutoff.
        push_mb(&store, BASE_TS + 300 * 1000, 8000);
        let rolled = store.range(300).expect("range");
        assert_eq!(rolled.points.len(), TIER1_CAPACITY);
        assert_ne!(rolled.points[0].ts_ms, BASE_TS, "oldest evicted");
        assert_eq!(rolled.points[0].ts_ms, BASE_TS + 1000);
        assert_eq!(rolled.points.last().expect("tail").ts_ms, BASE_TS + 300_000);
    }

    #[test]
    fn tier2_window_aggregates_exact_min_max_mean() {
        let tmp = TempDir::new("t2fixture");
        let store = HistoryStore::open(tmp.path()).expect("open");
        // Three samples inside one 10 s window: 10, 20, 30 MiB.
        for (sec, mib) in [(0u64, 10u64), (2, 20), (5, 30)] {
            let mut s = sample(BASE_TS + sec * 1000, mib);
            s.pagefile_usage_percentage = Some((mib / 10) as f64); // 1.0, 2.0, 3.0
            store.push_sample(s).expect("push");
        }
        let view = store.range(3600).expect("range");
        assert_eq!(view.range, HistoryRange::OneHour);
        assert_eq!(view.points.len(), 1, "all samples land in one 10s window");
        let win = &view.points[0];
        assert!(
            win.window_bucket_is_aligned(TIER2_WINDOW_MS),
            "window start must sit on the 10 s grid"
        );
        assert_eq!(win.used.min, mb(10));
        assert_eq!(win.used.max, mb(30));
        approx(win.used.mean, mb(20) as f64);
        let pf = win.pagefile.expect("pagefile evidence exists");
        approx(pf.min.expect("min"), 1.0);
        approx(pf.max.expect("max"), 3.0);
        approx(pf.mean.expect("mean"), 2.0);
    }

    #[test]
    fn tier2_pagefile_absence_stays_none_not_zero() {
        let tmp = TempDir::new("t2none");
        let store = HistoryStore::open(tmp.path()).expect("open");
        for sec in 0..3 {
            let mut s = sample(BASE_TS + sec * 1000, 8000);
            s.pagefile_usage_percentage = None; // counter unavailable (PDH)
            store.push_sample(s).expect("push");
        }
        let win = &store.range(3600).expect("range").points[0];
        assert!(win.pagefile.is_none(), "absence must stay None");
    }

    #[test]
    fn nan_pagefile_treated_as_no_evidence() {
        let tmp = TempDir::new("nan");
        let store = HistoryStore::open(tmp.path()).expect("open");
        let mut s = sample(BASE_TS, 8000);
        s.pagefile_usage_percentage = Some(f64::NAN);
        store.push_sample(s).expect("push");
        let win = &store.range(3600).expect("range").points[0];
        assert!(win.pagefile.is_none(), "NaN must not become an aggregate");
    }

    #[test]
    fn spike_survives_tier2_downsampling_with_attribution() {
        let tmp = TempDir::new("spike");
        let store = HistoryStore::open(tmp.path()).expect("open");
        // Nine quiet samples then one massive spike in the same window.
        for sec in 0..9 {
            push_mb(&store, BASE_TS + sec * 1000, 8000);
        }
        let mut spiky = sample(BASE_TS + 9 * 1000, 15_000);
        spiky.pressure = PressureLevel::Critical;
        spiky.top_processes = vec![
            TopProcess {
                name: "hog.exe".into(),
                working_set_bytes: mb(14_000),
            },
            TopProcess {
                name: "quiet.exe".into(),
                working_set_bytes: mb(50),
            },
        ];
        store.push_sample(spiky).expect("push spike");

        let win = &store.range(3600).expect("range").points[0];
        assert_eq!(win.used.max, mb(15_000), "spike must survive in max");
        assert_eq!(win.used.min, mb(8_000), "baseline must survive in min");
        assert!(
            win.used.mean > mb(8_000) as f64 && win.used.mean < mb(15_000) as f64,
            "mean between extremes, got {}",
            win.used.mean
        );
        assert_eq!(win.pressure_worst, PressureLevel::Critical);
        assert_eq!(
            win.top_processes,
            vec![
                TopProcess {
                    name: "hog.exe".into(),
                    working_set_bytes: mb(14_000)
                },
                TopProcess {
                    name: "quiet.exe".into(),
                    working_set_bytes: mb(50)
                },
            ],
            "attribution is the peak sample's own top list"
        );
    }

    #[test]
    fn spike_survives_into_tier3_sqlite() {
        let tmp = TempDir::new("spike3");
        let store = HistoryStore::open(tmp.path()).expect("open");
        // Minute A quiet, minute B spiked, minute C quiet.
        for min in 0..3u64 {
            for sec in 0..60u64 {
                let mib = if min == 1 && sec == 30 { 15_000 } else { 8_000 };
                push_mb(&store, BASE_TS + min * 60_000 + sec * 1000, mib);
            }
        }
        store.flush().expect("flush");
        let view = store.range(86_400).expect("24h range");
        assert_eq!(view.range, HistoryRange::TwentyFourHours);
        assert_eq!(view.points.len(), 3, "three 60s windows");
        let spike_win = &view.points[1];
        assert_eq!(spike_win.used.max, mb(15_000));
        assert_eq!(spike_win.used.min, mb(8_000));
        assert_eq!(view.points[0].used.max, mb(8_000));
    }

    #[test]
    fn top5_truncation_sorts_by_working_set_desc() {
        let tmp = TempDir::new("top5");
        let store = HistoryStore::open(tmp.path()).expect("open");
        let mut s = sample(BASE_TS, 8000);
        s.top_processes = (0..8u64)
            .map(|i| TopProcess {
                name: format!("p{i}.exe"),
                working_set_bytes: mb(if i == 6 { 999 } else { 10 + i }),
            })
            .collect();
        store.push_sample(s).expect("push");
        let win = &store.range(300).expect("range").points[0];
        assert_eq!(win.top_processes.len(), 5, "hard top-5 limit");
        let wss: Vec<u64> = win
            .top_processes
            .iter()
            .map(|p| p.working_set_bytes)
            .collect();
        let mut sorted = wss.clone();
        sorted.sort_unstable_by(|a, b| b.cmp(a));
        assert_eq!(wss, sorted, "descending by working set");
        assert_eq!(wss[0], mb(999), "largest kept");
        // Working sets: p6=999 MiB, p7=17 MiB, p5=15, p4=14, p3=13 — those five
        // rank; p2 (12), p1 (11), p0 (10) are the ones that must be dropped.
        for dropped in ["p0.exe", "p1.exe", "p2.exe"] {
            assert!(
                !win.top_processes.iter().any(|p| p.name == dropped),
                "{dropped} is below the cut and must be dropped"
            );
        }
    }

    #[test]
    fn tier2_ring_evicts_beyond_one_hour_capacity() {
        let tmp = TempDir::new("t2evict");
        let store = HistoryStore::open(tmp.path()).expect("open");
        let windows = (TIER2_CAPACITY + 2) as u64; // push past the 360-window capacity
        for w in 0..windows {
            push_mb(&store, BASE_TS + w * TIER2_WINDOW_MS, 8000);
        }
        let view = store.range(3600).expect("range");
        assert_eq!(view.points.len(), TIER2_CAPACITY, "capacity bounded");
        assert_eq!(
            view.points[0].ts_ms,
            BASE_TS + 2 * TIER2_WINDOW_MS,
            "two oldest windows evicted"
        );
        assert_eq!(
            view.points.last().expect("tail").ts_ms,
            BASE_TS + (windows - 1) * TIER2_WINDOW_MS
        );
    }

    // ── seam S3: persistence, pruning, vacuum ────────────────────────────

    #[test]
    fn tier3_reopen_persists_tail() {
        let tmp = TempDir::new("reopen");
        let path = tmp.path();
        {
            let store = HistoryStore::open(path.clone()).expect("open");
            for min in 0..10u64 {
                for sec in 0..60u64 {
                    push_mb(&store, BASE_TS + min * 60_000 + sec * 1000, 8_000 + min);
                }
            }
            store.flush().expect("flush before drop");
        }
        let store = HistoryStore::open(path.clone()).expect("reopen same file");
        let view = store.range(86_400).expect("range after reopen");
        assert_eq!(view.points.len(), 10, "all ten 60s windows survived");
        assert_eq!(view.points[0].ts_ms, BASE_TS);
        assert_eq!(view.points[0].used.max, mb(8_000));
        assert_eq!(
            view.points[9].used.max,
            mb(8_009),
            "per-window max distinct"
        );
        assert_eq!(
            view.points[9].pressure_worst,
            PressureLevel::Normal,
            "pressure round-trips"
        );
    }

    #[test]
    fn tier3_age_prunes_to_24h_and_respects_small_cap() {
        let tmp = TempDir::new("prune");
        let store = HistoryStore::open_with(
            tmp.path(),
            HistoryConfig {
                max_db_bytes: MIN_DB_BYTES, // 64 KiB — forces aggressive pruning
            },
        )
        .expect("open with small cap");
        // 2,000 one-sample minutes ≈ 33.3 h: age-prune must cut to ≤ 1,440,
        // size-prune further to fit 64 KiB.
        for min in 0..2_000u64 {
            push_mb(&store, BASE_TS + min * 60_000, 8_000);
        }
        store.flush().expect("final flush");

        let bytes = store.db_bytes().expect("db size");
        assert!(
            bytes <= MIN_DB_BYTES,
            "size cap violated: {bytes} > {MIN_DB_BYTES}"
        );
        let view = store.range(86_400).expect("range");
        assert!(
            view.points.len() < 2_000,
            "pruning must have removed rows, got {}",
            view.points.len()
        );
        let tail = view.points.last().expect("tail");
        assert_eq!(
            tail.ts_ms,
            BASE_TS + 1_999 * 60_000,
            "newest window always survives"
        );
        assert!(view.points[0].ts_ms > BASE_TS, "oldest rows pruned away");
    }

    #[test]
    fn twenty_four_hours_of_synthetic_samples_stays_under_default_cap() {
        let tmp = TempDir::new("day");
        let store = HistoryStore::open(tmp.path()).expect("open");
        // 86,400 raw 1 Hz samples → exactly 1,440 Tier-3 windows. Each sample
        // carries a realistic top-5 payload so the row width is honest.
        for sec in 0..86_400u64 {
            let mut s = sample(BASE_TS + sec * 1000, 8_000 + (sec % 512));
            s.top_processes = (1..=5u64)
                .map(|i| TopProcess {
                    name: format!("proc{i}.exe"),
                    working_set_bytes: mb(500 * i),
                })
                .collect();
            store.push_sample(s).expect("push");
        }
        store.flush().expect("final flush");

        let bytes = store.db_bytes().expect("db size");
        assert!(
            bytes < HISTORY_SQLITE_MAX_BYTES,
            "24 h must stay under the 20 MB spec cap, got {bytes}"
        );
        let view = store.range(86_400).expect("24h range");
        assert_eq!(view.points.len(), 1_440, "every 60 s window present");
        // Spike integrity across the whole day: the injected peak
        // (8_000 + 511 MiB) recurs every 512 s in this sawtooth fixture
        // (seconds 511, 1023, … → 168 of the 86,400 samples). Each recurrence
        // must survive as its window's exact max; means stay below the peak.
        let peak = mb(8_000 + 511);
        let expected_carriers = 86_400u64 / 512; // 168 recurrences
        let carriers: Vec<&HistoryPoint> =
            view.points.iter().filter(|p| p.used.max == peak).collect();
        assert_eq!(
            carriers.len() as u64,
            expected_carriers,
            "every recurrence survives downsampling"
        );
        assert_eq!(
            carriers[0].ts_ms,
            BASE_TS + 8 * 60_000,
            "first recurrence lands in the window holding second 511"
        );
        assert!(
            view.points.iter().all(|p| p.used.mean <= p.used.max as f64),
            "mean never exceeds max in any window"
        );
    }

    #[test]
    fn weekly_vacuum_runs_when_last_vacuum_is_stale() {
        let tmp = TempDir::new("vacuum");
        let path = tmp.path();
        {
            let store = HistoryStore::open(path.clone()).expect("open");
            push_mb(&store, BASE_TS, 8000);
            store.flush().expect("flush");
        }
        // Backdate the vacuum marker directly through a raw connection —
        // simulates "a week has passed" without sleeping.
        {
            let conn = Connection::open(path.clone()).expect("raw open");
            conn.execute(
                "INSERT OR REPLACE INTO history_meta(key, value) VALUES (?1, '0')",
                [META_LAST_VACUUM_MS],
            )
            .expect("backdate meta");
        }
        let store = HistoryStore::open(path.clone()).expect("reopen triggers vacuum check");
        push_mb(&store, BASE_TS + 1000, 8001);
        store.flush().expect("flush");
        let conn = Connection::open(path.clone()).expect("verify open");
        let value: Option<String> = conn
            .query_row(
                "SELECT value FROM history_meta WHERE key = ?1",
                [META_LAST_VACUUM_MS],
                |r| r.get(0),
            )
            .optional()
            .expect("meta query");
        let stamped = value
            .expect("vacuum marker present")
            .parse::<u64>()
            .expect("numeric");
        assert!(stamped > 0, "vacuum must refresh the stale marker");
        drop(conn);
        drop(store);
    }

    #[test]
    fn fresh_database_does_not_vacuum_immediately() {
        let tmp = TempDir::new("novacuum");
        let path = tmp.path();
        let store = HistoryStore::open(path.clone()).expect("open");
        drop(store);
        let conn = Connection::open(path).expect("raw open");
        let value: Option<String> = conn
            .query_row(
                "SELECT value FROM history_meta WHERE key = ?1",
                [META_LAST_VACUUM_MS],
                |r| r.get(0),
            )
            .optional()
            .expect("meta query");
        // Fresh install records "now" so the first real vacuum waits a week.
        let stamped = value
            .expect("marker seeded on fresh db")
            .parse::<u64>()
            .expect("numeric");
        let now = epoch_ms_now();
        assert!(
            now.saturating_sub(stamped) < Duration::from_secs(60).as_millis() as u64,
            "fresh marker should be ~now ({stamped} vs {now})"
        );
    }

    // Guard: the alignment helper used in assertions stays honest.
    impl HistoryPoint {
        fn window_bucket_is_aligned(&self, window_ms: u64) -> bool {
            self.ts_ms.is_multiple_of(window_ms)
        }
    }
}
