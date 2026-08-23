/**
 * History wire types + pure chart mappers (plan P2-T7).
 *
 * Mirrors `src-tauri/src/commands.rs` (`HistoryRangeWire` / `HistoryPointWire`,
 * serde camelCase) and the five UI ranges of
 * `src-tauri/src/monitor/history.rs` (`HistoryRange`). Keep 1:1 — the backend
 * rejects any range outside this exact set (`HistoryError::InvalidRange`).
 *
 * Units: the wire carries **bytes** like every other metric in this codebase;
 * conversion to GB for the chart happens here, once, at series-build time.
 */

import type { MemorySnapshot } from "./types";

/** One chart-ready history point (window mean, bytes). */
export interface HistoryPointDto {
  /** Window start (or raw sample time), Unix epoch milliseconds. */
  tsMs: number;
  usedBytes: number;
  availableBytes: number;
  commitBytes: number;
}

/** Response shape of the `history_range` Tauri command. */
export interface HistoryRangeResponse {
  rangeSecs: number;
  points: HistoryPointDto[];
}

/** The five UI ranges (spec Section 14) — keep in sync with Rust. */
export const HISTORY_RANGES = [
  { secs: 300, label: "5m" },
  { secs: 1800, label: "30m" },
  { secs: 3600, label: "1h" },
  { secs: 21600, label: "6h" },
  { secs: 86400, label: "24h" },
] as const;

/** A value from {@link HISTORY_RANGES}. */
export type HistoryRangeSecs = (typeof HISTORY_RANGES)[number]["secs"];

const GIB = 1024 ** 3;

/**
 * uPlot-aligned chart data in GB with explicit null gaps.
 * Structurally assignable to uPlot's `AlignedData` tuple form.
 */
export type ChartAlignedData = [xs: number[], ...series: (number | null)[][]];

/** Non-finite or missing bytes become a gap (null), never a fabricated 0. */
function toGb(bytes: number): number | null {
  return Number.isFinite(bytes) ? bytes / GIB : null;
}

/**
 * Map wire points (bytes) onto uPlot series (GB):
 * `[timestamps, used, available, commit]`, oldest → newest.
 */
export function toAlignedData(points: readonly HistoryPointDto[]): ChartAlignedData {
  const xs: number[] = [];
  const used: (number | null)[] = [];
  const available: (number | null)[] = [];
  const commit: (number | null)[] = [];
  for (const point of points) {
    xs.push(point.tsMs);
    used.push(toGb(point.usedBytes));
    available.push(toGb(point.availableBytes));
    commit.push(toGb(point.commitBytes));
  }
  return [xs, used, available, commit];
}

/** Convert one live memory snapshot into a history wire point. */
export function snapshotToHistoryPoint(snapshot: MemorySnapshot, tsMs: number): HistoryPointDto {
  return {
    tsMs,
    usedBytes: snapshot.usedPhysicalBytes,
    availableBytes: snapshot.availablePhysicalBytes,
    commitBytes: snapshot.commitUsageBytes,
  };
}

/**
 * Merge live tail samples into a fetched base window and trim to the range.
 *
 * - Tail samples at or before the last base timestamp are dropped (the next
 *   fetch covers them authoritatively).
 * - Everything older than `newest − rangeSecs` is trimmed so the buffer is
 *   bounded by the selected window regardless of event rate.
 */
export function mergeAndTrim(
  base: readonly HistoryPointDto[],
  tail: readonly HistoryPointDto[],
  rangeSecs: number,
): HistoryPointDto[] {
  const merged = base.slice();
  const lastBaseTs = base.length > 0 ? base[base.length - 1]!.tsMs : -1;
  for (const point of tail) {
    if (point.tsMs <= lastBaseTs) continue;
    if (merged.length > 0 && point.tsMs <= merged[merged.length - 1]!.tsMs) continue;
    merged.push(point);
  }
  if (merged.length === 0) return merged;
  const newest = merged[merged.length - 1]!.tsMs;
  const cutoff = newest - rangeSecs * 1000;
  let start = 0;
  while (start < merged.length && merged[start]!.tsMs < cutoff) start += 1;
  // Defensive cap: 1 Hz sampling means rangeSecs points is the honest ceiling;
  // +60 headroom tolerates bursty clocks without unbounded growth.
  const cap = rangeSecs + 60;
  if (merged.length - start > cap) start = merged.length - cap;
  return merged.slice(start);
}

/**
 * Append one live sample to the bounded live-tail buffer.
 *
 * - Monotonic guard: samples at or before the newest stored timestamp are
 *   ignored (the next fetch covers them authoritatively).
 * - Bounded growth: the buffer is trimmed back to `rangeSecs + 60` once it
 *   exceeds that by {@link TAIL_SLACK}, so per-event cost stays flat no
 *   matter how long the app runs — this is what keeps 1 Hz updates from
 *   slowly climbing in CPU.
 */
export const TAIL_SLACK = 256;

export function appendBounded(
  prev: HistoryPointDto[],
  point: HistoryPointDto,
  rangeSecs: number,
): HistoryPointDto[] {
  const lastTs = prev.length > 0 ? prev[prev.length - 1]!.tsMs : -1;
  if (point.tsMs <= lastTs) return prev; // stale → keep reference, React bails out
  const next = [...prev, point];
  const cap = rangeSecs + 60;
  if (next.length <= cap + TAIL_SLACK) return next;
  return next.slice(next.length - cap);
}
