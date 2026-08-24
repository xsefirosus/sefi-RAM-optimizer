import { useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import type { SelfMetrics } from "../lib/types";
import { SELF_METRICS_EVENT } from "../lib/events";

/**
 * SefiRAM's own metrics: one initial `get_self_metrics` invoke for first
 * paint, then `self://metrics` events pushed by the sampler's memory-tier
 * tick. Never a timer — the Rust sampler owns all cadence (spec Section 5).
 */
export function useSelfMetrics() {
  const [metrics, setMetrics] = useState<SelfMetrics | null>(null);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    let unlisten: (() => void) | undefined;
    let cancelled = false;

    const apply = (next: SelfMetrics) => {
      if (!cancelled) setMetrics(next);
    };

    invoke<SelfMetrics>("get_self_metrics")
      .then(apply)
      .catch((err: unknown) => {
        if (!cancelled) setError(String(err));
      });

    listen<SelfMetrics>(SELF_METRICS_EVENT, (event) => {
      apply(event.payload);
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

  return { metrics, error } as const;
}
