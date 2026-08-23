/**
 * useHistoryRange (plan P2-T7): one history window for the chart.
 *
 * Data flow, in order:
 *
 * 1. On mount and on every range change: `invoke("history_range", …)` fetches
 *    the authoritative window from the Rust `HistoryStore` (tier 1/2/3).
 * 2. Between fetches, live samples arrive from the existing
 *    `memory://snapshot` Tauri event (the sampler thread's 1 Hz tier) and are
 *    appended to the tail — no polling, no timers.
 * 3. The merged buffer is trimmed to the selected window so memory stays
 *    bounded regardless of how long the app runs.
 *
 * Stale-response guard: a slow response for a previous range is discarded so
 * switching ranges can never paint the wrong window.
 */

import { useEffect, useMemo, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";

import { MEMORY_SNAPSHOT_EVENT } from "../lib/events";
import type { MemorySnapshot } from "../lib/types";
import {
  appendBounded,
  mergeAndTrim,
  snapshotToHistoryPoint,
  type HistoryPointDto,
  type HistoryRangeResponse,
  type HistoryRangeSecs,
} from "../lib/history";

export function useHistoryRange(rangeSecs: HistoryRangeSecs) {
  const [basePoints, setBasePoints] = useState<HistoryPointDto[] | null>(null);
  const [tail, setTail] = useState<HistoryPointDto[]>([]);
  const [error, setError] = useState<string | null>(null);

  // Reset the window when the range changes. Done during render (guarded on
  // the previous range) per React's "adjust state when a prop changes"
  // pattern — setState inside the effect body is disallowed by lint and
  // causes cascading renders.
  const [prevRange, setPrevRange] = useState(rangeSecs);
  if (prevRange !== rangeSecs) {
    setPrevRange(rangeSecs);
    setBasePoints(null);
    setTail([]);
    setError(null);
  }

  // Fetch on mount / range change. The per-effect `cancelled` flag discards
  // responses that outlive their own range switch.
  useEffect(() => {
    let cancelled = false;
    invoke<HistoryRangeResponse>("history_range", { rangeSecs })
      .then((response) => {
        if (!cancelled) setBasePoints(response.points);
      })
      .catch((err: unknown) => {
        if (!cancelled) setError(err instanceof Error ? err.message : String(err));
      });
    return () => {
      cancelled = true;
    };
  }, [rangeSecs]);

  // Live append from the sampler stream while this range is mounted.
  useEffect(() => {
    let cancelled = false;
    let unlisten: (() => void) | undefined;

    listen<MemorySnapshot>(MEMORY_SNAPSHOT_EVENT, (event) => {
      if (cancelled) return;
      const point = snapshotToHistoryPoint(event.payload, Date.now());
      setTail((prev) => appendBounded(prev, point, rangeSecs));
    })
      .then((fn) => {
        unlisten = fn;
      })
      .catch((err: unknown) => {
        if (!cancelled) setError(err instanceof Error ? err.message : String(err));
      });

    return () => {
      cancelled = true;
      if (unlisten) unlisten();
    };
  }, [rangeSecs]);

  const points = useMemo(
    () => (basePoints === null ? null : mergeAndTrim(basePoints, tail, rangeSecs)),
    [basePoints, tail, rangeSecs],
  );

  return { points, loading: basePoints === null && error === null, error } as const;
}
