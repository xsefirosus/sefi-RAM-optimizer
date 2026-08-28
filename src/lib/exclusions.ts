/**
 * Exclusions IPC helpers + types (plan Step 3, spec Section 19).
 *
 * Thin wrappers over Tauri commands `get_exclusions` / `set_exclusion` /
 * `remove_exclusion` that sit atop the existing `ExclusionStore` durable seam
 * (managed in `src-tauri/src/lib.rs` as `exclusions.json`). No new crate.
 *
 * Commands are thin: the store's `set_mode` already folds `trim()+to_lowercase`
 * at every write AND read, preserves latest spelling, and `list()` is
 * deterministically ordered by folded path (BTreeMap). Gate enforcement stays
 * inside `SafetyManager` — UI only CRUDs.
 *
 * Wire shape is camelCase: `{ path, mode, foldedKey }` where `mode` is
 * `neverOptimize` | `alwaysWhenIdle` | `ignore` and `foldedKey` is the
 * case-insensitive lookup key shown in the UI.
 */

import { invoke } from "@tauri-apps/api/core";

export type ExclusionModeWire = "neverOptimize" | "alwaysWhenIdle" | "ignore";

export interface ExclusionEntry {
  path: string;
  mode: ExclusionModeWire;
  foldedKey: string;
}

export const EXCLUSION_MODES: readonly ExclusionModeWire[] = [
  "neverOptimize",
  "alwaysWhenIdle",
  "ignore",
] as const;

export const EXCLUSION_MODE_LABELS: Record<ExclusionModeWire, string> = {
  neverOptimize: "Never Optimize",
  alwaysWhenIdle: "Always When Idle",
  ignore: "Ignore",
};

export const EXCLUSION_MODE_DESCRIPTIONS: Record<ExclusionModeWire, string> = {
  neverOptimize: "Never trim this process — blocked everywhere.",
  alwaysWhenIdle: "Only trim when this process has shown idle (ranking layer decides).",
  ignore: "Hide from process lists — still never trimmed.",
};

/** Fold a path the same way the Rust store does (trim + lowercase) — for optimistic UI and filtering. */
export function foldKey(path: string): string {
  return path.trim().toLowerCase();
}

/** Whether a mode wire is known (trust-boundary check mirroring backend). */
export function isExclusionModeWire(value: string): value is ExclusionModeWire {
  return (EXCLUSION_MODES as readonly string[]).includes(value);
}

/** Fetch every exclusion, ordered by folded path. */
export async function getExclusions(): Promise<ExclusionEntry[]> {
  return invoke<ExclusionEntry[]>("get_exclusions");
}

/** Insert or overwrite one exclusion (case-insensitive folded key, latest spelling wins). */
export async function setExclusion(path: string, mode: ExclusionModeWire): Promise<ExclusionEntry> {
  return invoke<ExclusionEntry>("set_exclusion", { path, mode });
}

/** Remove one exclusion by path (any casing). Returns true when a row was removed. */
export async function removeExclusion(path: string): Promise<boolean> {
  return invoke<boolean>("remove_exclusion", { path });
}
