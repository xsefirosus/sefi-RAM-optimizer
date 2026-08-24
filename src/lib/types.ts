/**
 * TypeScript mirror of `src-tauri/src/platform/types.rs` and `error.rs`
 * (task P1-T1). Keep 1:1 with the Rust definitions: camelCase keys,
 * `T | null` for every Rust `Option<T>`, and the same externally tagged
 * error encoding (`"accessDenied"` | `{ os: number }`).
 *
 * Timestamp convention (matches the Rust module comment): all times are
 * Unix epoch milliseconds, e.g. `ProcessSnapshot.startTimeMs`.
 */

/** Exact six-variant mirror of Rust `ProviderError`. */
export type ProviderError =
  | 'accessDenied'
  | 'processGone'
  | 'invalidHandle'
  | 'unsupported'
  | 'counterUnavailable'
  | { os: number };

/** One pagefile entry of {@link SystemInfo.pagefiles}. */
export interface PagefileInfo {
  path: string;
  /** Configured initial size in MiB; null = system-managed. */
  minSizeMb: number | null;
  /** Configured maximum size in MiB; null = system-managed. */
  maxSizeMb: number | null;
}

/** Static host description (spec Section 2 detection list). */
export interface SystemInfo {
  windowsVersion: string;
  buildNumber: number;
  architecture: string;
  totalRamBytes: number;
  cpuModel: string;
  logicalCores: number;
  pagefiles: PagefileInfo[];
  elevated: boolean;
}

/**
 * System-wide memory metrics (spec Section 6). Fields that can be
 * unavailable are null and render in the UI as "—".
 */
export interface MemorySnapshot {
  totalPhysicalBytes: number;
  usedPhysicalBytes: number;
  availablePhysicalBytes: number;
  /** null = no documented source (needs forbidden undocumented APIs). */
  freePhysicalBytes: number | null;
  /** null = no documented source (PDH checked in P2-T2; stays null forever). */
  activeBytes: number | null;
  /** PDH since P2-T2; null when the counter is unavailable. */
  standbyBytes: number | null;
  /** null = no documented source (PDH checked in P2-T2; stays null forever). */
  modifiedBytes: number | null;
  /** null = no documented source (PDH checked in P2-T2; stays null forever). */
  zeroedBytes: number | null;
  commitUsageBytes: number;
  commitLimitBytes: number;
  /** null when the commit limit is zero (ratio undefined, never faked). */
  commitPercentage: number | null;
  pagefileUsagePercentage: number | null;
  pagedPoolBytes: number | null;
  nonpagedPoolBytes: number | null;
  systemCacheBytes: number | null;
  pageFaultsPerSec: number | null;
  hardPageFaultsPerSec: number | null;
}

/** One process row from enumeration (spec Section 7). */
export interface ProcessSnapshot {
  pid: number;
  name: string;
  accessDenied: boolean;
  executablePath: string | null;
  cpuPercent: number | null;
  workingSetBytes: number | null;
  privateBytes: number | null;
  commitBytes: number | null;
  peakWorkingSetBytes: number | null;
  pagedPoolBytes: number | null;
  nonpagedPoolBytes: number | null;
  pageFaultCount: number | null;
  threadCount: number | null;
  handleCount: number | null;
  startTimeMs: number | null;
}

/**
 * Detail-view payload: a full ProcessSnapshot serialized flat into the same
 * JSON object (Rust uses `#[serde(flatten)]`) plus lazily resolved fields.
 */
export type ProcessDetail = ProcessSnapshot & {
  publisher: string | null;
  signatureVerified: boolean | null;
};

/** Result of one working-set trim attempt (`{ pre_ws, post_ws, error }`). */
export interface TrimOutcome {
  preWorkingSetBytes: number;
  postWorkingSetBytes: number | null;
  error: ProviderError | null;
}

/**
 * SefiRAM's own resource metrics for the self-monitoring panel
 * (plan P6-T2, spec Section 24 budget block). TS mirror of
 * `monitor/self_monitor.rs` `SelfMetrics`, 1:1 camelCase.
 *
 * `null` = not yet observed or unreadable — renders as "—", never zero.
 */
export interface SelfMetrics {
  /** This process's identifier; always known. */
  pid: number;
  workingSetBytes: number | null;
  cpuPercent: number | null;
  uptimeSecs: number | null;
}
