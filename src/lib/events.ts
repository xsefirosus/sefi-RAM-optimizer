/**
 * Tauri event names for the tiered sampler (spec Section 5).
 *
 * The Rust monitor sampler emits these on a background thread; the
 * frontend subscribes via `listen()` — never `setInterval`.
 * Keep these strings 1:1 with `src-tauri/src/monitor/sampler.rs`
 * (`MEMORY_EVENT` / `PROCESS_EVENT`).
 */

export const MEMORY_SNAPSHOT_EVENT = "memory://snapshot" as const;
export const PROCESS_SNAPSHOT_EVENT = "process://snapshot" as const;

export type SamplerEventName =
  | typeof MEMORY_SNAPSHOT_EVENT
  | typeof PROCESS_SNAPSHOT_EVENT;
