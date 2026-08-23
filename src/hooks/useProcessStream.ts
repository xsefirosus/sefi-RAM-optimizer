import { useEffect, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import type { ProcessSnapshot } from "../lib/types";
import { PROCESS_SNAPSHOT_EVENT } from "../lib/events";

/**
 * Subscribes to `process://snapshot` via Tauri `listen()`.
 *
 * The Rust sampler owns the tiered polling loop (spec Section 5) — this
 * hook never uses `setInterval` or invokes a Tauri command on a timer.
 */
export function useProcessStream() {
  const [processes, setProcesses] = useState<ProcessSnapshot[] | null>(null);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    let unlisten: (() => void) | undefined;
    let cancelled = false;

    listen<ProcessSnapshot[]>(PROCESS_SNAPSHOT_EVENT, (event) => {
      if (!cancelled) {
        setProcesses(event.payload);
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

  return { processes, error } as const;
}
