/**
 * Manual optimization wire contract (plan P3-T6) — TypeScript mirror of
 * `src-tauri/src/optimize/manual.rs` DTOs, 1:1 camelCase under strict mode.
 *
 * The `optimize_manual` command answers a discriminated union:
 * `{ kind: "busy", … }` when the run-level cooldown binds (a status, not an
 * error), or `{ kind: "report", report }` carrying the full Section 17
 * receipt. Per-process outcomes use spec Section 11 vocabulary verbatim
 * ("SUSTAINED" | "REVERTED"); skip reasons reuse the gate's DenyReason
 * labels ("PROTECTED", "RECENTLY_REVERTED", …).
 */

import { invoke } from "@tauri-apps/api/core";

/** One before-or-after system reading on the result screen. */
export interface MemoryReadingDto {
  availableBytes: number;
  commitBytes: number;
  /** Uppercase pressure label, e.g. "NORMAL" | "HIGH". */
  pressure: string;
}

/** Working set of one process at T-pre / T+0 / T+10s / T+30s. */
export interface TimelineDto {
  pre: number;
  t0: number;
  t10: number;
  t30: number;
}

/** One process that was trimmed and measured to a verdict. */
export interface OptimizedProcessDto {
  pid: number;
  name: string;
  executablePath: string | null;
  /** "SUSTAINED" or "REVERTED" (spec Section 11 vocabulary). */
  outcome: "SUSTAINED" | "REVERTED";
  /** Bytes still released at T+30 s; always 0 for a reverted trim. */
  recoveredBytes: number;
  timeline: TimelineDto;
}

/**
 * One evaluated-but-not-optimized process. Covers gate denials AND attempts
 * that could not be judged — one transparent list (spec Section 17).
 */
export interface SkippedProcessDto {
  pid: number;
  /** Empty when even the name was unknown; UI falls back to the pid. */
  name: string;
  /** Stable uppercase reason label (DenyReason vocabulary for denials). */
  reason: string;
  /** Human-readable phrasing of the reason. */
  detail: string;
}

/** Full result-screen payload (spec Sections 13 and 17). */
export interface OptimizationReportDto {
  before: MemoryReadingDto;
  after: MemoryReadingDto;
  optimizedCount: number;
  optimized: OptimizedProcessDto[];
  skipped: SkippedProcessDto[];
  /** Sum of sustained recovery; reverts add zero (honesty rule). */
  sustainedRecoveredBytes: number;
  /**
   * "success" when sustained recovery reached the thresholds constant,
   * else "minimal" — presented as success by the UI (spec Section 13),
   * never as failure, never with a retry prompt.
   */
  honestOutcome: "success" | "minimal";
}

/** Response of the `optimize_manual` command (internally tagged in Rust). */
export type ManualRunOutcome =
  | { kind: "busy"; reason: string; retryAfterSecs: number }
  | { kind: "report"; report: OptimizationReportDto };

/** One user-initiated optimization pass. `pids` targets specific processes. */
export function runManualOptimization(pids?: number[]): Promise<ManualRunOutcome> {
  return invoke<ManualRunOutcome>("optimize_manual", { pids: pids ?? null });
}

/** Response of the `optimize_smart` command (plan P4-T3, spec Section 12). */
export type SmartOutcome =
  | { kind: "busy"; reason: string; retryAfterSecs: number }
  | {
      kind: "notTriggered";
      current: string;
      needed: string;
      sustainedSecs: number;
      requiredSecs: number;
    }
  | { kind: "report"; report: OptimizationReportDto; stoppedEarly: boolean };

/** One Smart Optimize pass — triggered only under sustained HIGH+ pressure. */
export function runSmartOptimization(): Promise<SmartOutcome> {
  return invoke<SmartOutcome>("optimize_smart");
}
