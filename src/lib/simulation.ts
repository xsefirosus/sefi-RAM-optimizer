/**
 * Simulation IPC helpers (plan P6-T6).
 *
 * Thin wrappers over Tauri commands `get_simulation_mode`,
 * `set_simulation_mode`, and `get_simulation_scenarios`.
 *
 * When the `simulation` Cargo feature is absent the commands either return
 * `false`/`[]` or reject — the frontend degrades gracefully and the banner
 * never appears (release gate).
 */

import { invoke } from "@tauri-apps/api/core";

/** Whether synthetic data is currently active. */
export async function getSimulationMode(): Promise<boolean> {
  try {
    const enabled = await invoke<boolean>("get_simulation_mode");
    return !!enabled;
  } catch {
    // Feature absent or command missing → release build, never synthetic
    return false;
  }
}

/** Toggle synthetic data. Resolves to the new flag or rejects with a message. */
export async function setSimulationMode(enabled: boolean): Promise<boolean> {
  return invoke<boolean>("set_simulation_mode", { enabled });
}

/** List of declarative fixture stems (only when feature enabled, else []). */
export async function getSimulationScenarios(): Promise<string[]> {
  try {
    const list = await invoke<string[]>("get_simulation_scenarios");
    return Array.isArray(list) ? list : [];
  } catch {
    return [];
  }
}
