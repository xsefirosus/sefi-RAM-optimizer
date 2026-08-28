/**
 * Settings IPC helpers + types (plan P5-T3, spec Section 23).
 *
 * Mirrors `src-tauri/src/persistence/settings.rs` `Settings` struct and
 * the `get_settings`/`set_settings` Tauri commands (camelCase, plain JSON).
 *
 * Clamping is enforced by the backend `Settings::clamped` at load/save.
 * Frontend validates at the trust boundary (number inputs with min/max,
 * select tier snaps) and always shows the backend-clamped result after save.
 */

import { invoke } from "@tauri-apps/api/core";

export type ThemeSetting = "system" | "dark" | "light";

export interface Settings {
  startWithWindows: boolean;
  minimizeToTray: boolean;
  theme: ThemeSetting;
  memoryPollIntervalMs: number;
  processPollIntervalMs: number;
  historyRetentionSecs: number;
  smartEnabled: boolean;
  minIdleDurationSecs: number;
  minMemoryThresholdMb: number;
  cooldownSecs: number;
  notifyHighPressure: boolean;
  notifyCriticalPressure: boolean;
  notifyAbnormalGrowth: boolean;
  notifyOptimizationDone: boolean;
  simulationMode: boolean;
}

/** Allowed tiers — must match `src-tauri/src/monitor/sampler.rs`. */
export const MEMORY_INTERVALS_MS = [500, 1000, 2000, 5000] as const;
export const PROCESS_INTERVALS_MS = [2000, 3000, 5000, 10000] as const;

export type MemoryIntervalMs = (typeof MEMORY_INTERVALS_MS)[number];
export type ProcessIntervalMs = (typeof PROCESS_INTERVALS_MS)[number];

/** Retention options — covers the Tier-1..Tier-3 span (300s..86400s). */
export const HISTORY_RETENTION_SECS_OPTIONS = [300, 1800, 3600, 21600, 86400] as const;

/** Smart Optimization bounds — mirror `intelligence/thresholds.rs` SETTINGS_* */
export const SMART_MIN_IDLE_MIN_SECS = 0;
export const SMART_MIN_IDLE_MAX_SECS = 600;
export const SMART_MEMORY_THRESHOLD_MIN_MB = 1;
export const SMART_MEMORY_THRESHOLD_MAX_MB = 1024;
export const SMART_COOLDOWN_MIN_SECS = 60;
export const SMART_COOLDOWN_MAX_SECS = 3600;
export const HISTORY_RETENTION_MIN_SECS = 300;
export const HISTORY_RETENTION_MAX_SECS = 86400;

export const THEME_OPTIONS: readonly ThemeSetting[] = ["system", "dark", "light"] as const;

/**
 * Snap to nearest allowed tier; ties resolve to lower tier (matches backend `snap_to_nearest`).
 * Pure helper — leaves a runnable check behind (sefi: ceiling — frontend mapping stays JS-only; backend is source of truth).
 */
export function snapToNearest(value: number, allowed: readonly number[]): number {
  let best = allowed[0] as number;
  let bestDiff = Math.abs(value - best);
  for (let i = 1; i < allowed.length; i++) {
    const candidate = allowed[i] as number;
    const diff = Math.abs(value - candidate);
    if (diff < bestDiff) {
      best = candidate;
      bestDiff = diff;
    }
  }
  return best;
}

export function clampRange(value: number, min: number, max: number): number {
  return Math.min(Math.max(value, min), max);
}

/** Fetch current settings snapshot. */
export async function getSettings(): Promise<Settings> {
  return invoke<Settings>("get_settings");
}

/** Persist settings — backend clamps and returns the clamped snapshot. */
export async function setSettings(next: Settings): Promise<Settings> {
  return invoke<Settings>("set_settings", { incoming: next });
}

/** Human labels for intervals. */
export function formatMemoryInterval(ms: number): string {
  if (ms < 1000) return `${ms} ms`;
  return `${ms / 1000} s`;
}
export function formatProcessInterval(ms: number): string {
  if (ms < 1000) return `${ms} ms`;
  return `${ms / 1000} s`;
}
export function formatRetention(secs: number): string {
  if (secs < 3600) return `${secs / 60}m`;
  if (secs < 86400) return `${secs / 3600}h`;
  return `${secs / 86400}d`;
}
