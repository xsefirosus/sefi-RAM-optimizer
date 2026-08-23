/**
 * Memory history chart card (plan P2-T7).
 *
 * Composition: `useHistoryRange` (fetch + live tail) → `toAlignedData`
 * (bytes → GB) → `UPlotChart` (single imperative instance), with the
 * accessible `RangeSelector` controlling the window. Follows the dashboard's
 * Fluent-dark tile language (white/[0.06] surface, hairline border, blur).
 */

import { useMemo, useState } from "react";
import { useHistoryRange } from "../../hooks/useHistoryRange";
import { toAlignedData, type HistoryRangeSecs } from "../../lib/history";
import { RangeSelector } from "./RangeSelector";
import { UPlotChart } from "./UPlotChart";

export function MemoryHistoryChart() {
  const [range, setRange] = useState<HistoryRangeSecs>(300);
  const { points, loading, error } = useHistoryRange(range);
  const aligned = useMemo(() => toAlignedData(points ?? []), [points]);

  return (
    <section
      aria-label="Memory history"
      aria-busy={loading}
      className="relative overflow-hidden rounded-xl border border-white/10 bg-white/[0.06] backdrop-blur-xl px-5 py-4 shadow-[0_4px_24px_rgba(0,0,0,0.25),inset_0_1px_0_rgba(255,255,255,0.06)]"
    >
      <div className="pointer-events-none absolute inset-0 rounded-xl bg-gradient-to-b from-white/[0.07] to-transparent" aria-hidden />
      <div className="relative">
        <div className="mb-3 flex flex-wrap items-center justify-between gap-2">
          <h2 className="text-[11px] font-semibold tracking-[0.14em] text-zinc-400 uppercase">
            Memory history
          </h2>
          <RangeSelector value={range} onChange={setRange} />
        </div>

        {error ? (
          <p role="alert" className="mb-2 text-xs text-rose-300">
            History unavailable: {error}
          </p>
        ) : null}

        <UPlotChart data={aligned} height={220} className="w-full" ariaLabel="RAM used, available, and commit over time" />

        <p className="mt-2 text-xs text-zinc-500" aria-live="polite">
          {loading && !error
            ? "Loading history…"
            : points !== null && points.length === 0
              ? "No samples yet in this window — history fills as the sampler runs."
              : "Live samples stream in at 1 Hz; gaps mean no sample was recorded."}
        </p>
      </div>
    </section>
  );
}
