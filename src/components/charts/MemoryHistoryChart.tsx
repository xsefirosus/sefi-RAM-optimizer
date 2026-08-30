/**
 * Memory history chart card (plan P2-T7 + P1.1 Step 4 polish).
 *
 * Composition: `useHistoryRange` (fetch + live tail) → `toAlignedData`
 * (bytes → GB) → `UPlotChart` (single imperative instance, dual Y-scales:
 * RAM used/available on left `y` via `memoryYRange`, Commit on right
 * `commit` via `commitYRange`, shared time X, `spanGaps: false`), with the
 * accessible `RangeSelector` controlling the window. Follows the dashboard's
 * Fluent-dark tile language (white/[0.06] surface, hairline border, blur).
 */

import { useMemo, useState } from "react";
import { useHistoryRange } from "../../hooks/useHistoryRange";
import { toAlignedData, type HistoryRangeSecs } from "../../lib/history";
import { HistoryExport } from "./HistoryExport";
import { RangeSelector } from "./RangeSelector";
import { UPlotChart } from "./UPlotChart";

export function MemoryHistoryChart() {
  const [range, setRange] = useState<HistoryRangeSecs>(300);
  const { points, loading, error } = useHistoryRange(range);
  const aligned = useMemo(() => toAlignedData(points ?? []), [points]);

  // Accessible text summary for screen readers (spec 28: charts have
  // accessible text summaries). Summarizes range, point count and latest
  // values in human-readable form; polite live region announces updates.
  const summary = useMemo(() => {
    if (!points || points.length === 0) {
      return `Memory history chart — ${range}s window, no samples yet.`;
    }
    const latest = points[points.length - 1]!;
    const gib = (b: number) => (b / 1024 ** 3).toFixed(2);
    return `Memory history chart — ${range}s window with ${points.length} samples. Latest: used ${gib(latest.usedBytes)} GB, available ${gib(latest.availableBytes)} GB, commit ${gib(latest.commitBytes)} GB.`;
  }, [points, range]);

  return (
    <section
      aria-label="Memory history"
      aria-busy={loading}
      className="relative overflow-hidden rounded-xl border border-white/10 bg-white/[0.06] backdrop-blur-xl px-5 py-4 shadow-[0_4px_24px_rgba(0,0,0,0.25),inset_0_1px_0_rgba(255,255,255,0.06)]"
    >
      <div className="pointer-events-none absolute inset-0 rounded-xl bg-gradient-to-b from-white/[0.07] to-transparent" aria-hidden />
      <div className="relative">
        <div className="mb-3 flex flex-wrap items-center justify-between gap-2">
          <h2 className="text-[11px] font-semibold uppercase tracking-[0.14em] text-zinc-200">
            Memory history
          </h2>
          <div className="flex flex-wrap items-center gap-2">
            <RangeSelector value={range} onChange={setRange} />
            <HistoryExport points={points} rangeSecs={range} />
          </div>
        </div>

        {error ? (
          <p role="alert" className="mb-2 text-xs text-rose-300">
            History unavailable: {error}
          </p>
        ) : null}

        <UPlotChart data={aligned} height={220} className="w-full" ariaLabel="RAM used, available, and commit over time" />

        {/* SR-only verbose chart summary (spec 28) + live update */}
        <p data-testid="chart-summary" className="sr-only" aria-live="polite">
          {summary}
        </p>
        <p data-testid="chart-summary-static" className="sr-only">
          Time-series chart with three series: RAM used, available, and commit, spanning the selected time range. Values update at 1 Hz.
        </p>

        <p className="mt-2 text-xs text-zinc-300" aria-live="polite">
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
