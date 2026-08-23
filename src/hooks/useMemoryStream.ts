import { useEffect, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import type { MemorySnapshot } from "../lib/types";
import { MEMORY_SNAPSHOT_EVENT } from "../lib/events";

/**
 * Subscribes to `memory://snapshot` via Tauri `listen()`.
 *
 * The Rust sampler owns the tiered polling loop (spec Section 5) — this
 * hook never uses `setInterval` or invokes a Tauri command on a timer.
 */
export function useMemoryStream() {
  const [snapshot, setSnapshot] = useState<MemorySnapshot | null>(null);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    let unlisten: (() => void) | undefined;
    let cancelled = false;

    listen<MemorySnapshot>(MEMORY_SNAPSHOT_EVENT, (event) => {
      if (!cancelled) {
        setSnapshot(event.payload);
      }
    })
      .then((fn) => {
        unlisten = fn;
      })
      .catch((err: unknown) => {
        if (!cancelled) setError(String(err));
      });

    return () => {
      cancelled = true;
      if (unlisten) unlisten();
    };
  }, []);

  return { snapshot, error } as const;
}
