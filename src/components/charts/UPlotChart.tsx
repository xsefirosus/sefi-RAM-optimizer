/**
 * Thin React wrapper around uPlot (plan P2-T7).
 *
 * Performance contract — the reason this file is shaped the way it is:
 *
 * - The uPlot instance is created **once per mount** (effect with `[height]`
 *   deps only). Live 1 Hz samples flow in via `plot.setData(data)` on an
 *   existing canvas; the chart is **never re-mounted** per sample.
 * - Options are built exactly once, inside that same mount effect — not
 *   memoized per render. `props.options` changes after mount are ignored by
 *   design (they would require a rebuild); pass a `key` to force a remount if
 *   that is ever genuinely needed.
 * - A `ResizeObserver` keeps the plot responsive by calling `setSize` in
 *   place; the observer and the plot are destroyed only on unmount.
 * - Redundant updates are skipped: if the parent passes the same array
 *   reference the plot already holds, `setData` is not called again.
 */

import { useEffect, useRef } from "react";
import uPlot from "uplot";

type AlignedData = uPlot.AlignedData;
type ChartOptions = uPlot.Options;

/** Below this width axis labels stop being legible; clamp instead of collapse. */
const MIN_WIDTH = 80;

const SERIES_STYLES = {
  used: "#38bdf8", // sky-400
  available: "#34d399", // emerald-400
  commit: "#a78bfa", // violet-400
} as const;

const AXIS_TEXT = "#a1a1aa"; // zinc-400
const GRID_LINE = "rgba(255,255,255,0.06)";

function gbLegendValue(
  _self: uPlot,
  rawValue: number,
): string {
  return rawValue == null ? "—" : `${rawValue.toFixed(2)} GB`;
}

function timeAxisValues(
  _self: uPlot,
  splits: number[],
): (string | null)[] {
  return splits.map((ts) => new Date(ts).toLocaleTimeString([], { hour12: false }));
}

function gbAxisValues(_self: uPlot, splits: number[]): (string | null)[] {
  return splits.map((v) => `${Number(v.toFixed(1))} GB`);
}

/** Default chart options: dark Fluent palette, GB units, explicit gaps. */
export function buildChartOptions(width: number, height: number): ChartOptions {
  const commonAxis = {
    stroke: AXIS_TEXT,
    grid: { stroke: GRID_LINE, width: 1 },
    ticks: { stroke: GRID_LINE, width: 1 },
  };
  return {
    width: Math.max(width, MIN_WIDTH),
    height,
    // spanGaps stays false everywhere: null values must draw as gaps so an
    // honestly-absent sample never fabricates a continuous line.
    series: [
      { label: "Time" },
      {
        label: "RAM used",
        stroke: SERIES_STYLES.used,
        width: 1.5,
        spanGaps: false,
        value: gbLegendValue,
        points: { show: false },
      },
      {
        label: "Available",
        stroke: SERIES_STYLES.available,
        width: 1.5,
        spanGaps: false,
        value: gbLegendValue,
        points: { show: false },
      },
      {
        label: "Commit",
        stroke: SERIES_STYLES.commit,
        width: 1.5,
        spanGaps: false,
        value: gbLegendValue,
        points: { show: false },
      },
    ],
    axes: [
      { ...commonAxis, values: timeAxisValues },
      { ...commonAxis, values: gbAxisValues },
    ],
    legend: { show: true },
  };
}

type Props = {
  /** uPlot-aligned data: [timestamps, usedGB, availableGB, commitGB]. */
  data: AlignedData;
  /** Fixed plot height in CSS pixels (width comes from the container). */
  height?: number;
  className?: string;
  /** Accessible name announced for the whole chart region. */
  ariaLabel?: string;
};

export function UPlotChart({ data, height = 220, className, ariaLabel }: Props) {
  const hostRef = useRef<HTMLDivElement | null>(null);
  const plotRef = useRef<uPlot | null>(null);
  // Latest props readable inside the mount effect without re-running it.
  const latestRef = useRef({ data });
  // Written in an effect (never during render) and declared before the mount
  // effect so a same-commit data+height change still sees fresh data.
  useEffect(() => {
    latestRef.current = { data };
  }, [data]);

  useEffect(() => {
    const host = hostRef.current;
    if (!host) return;

    const initialWidth = Math.max(Math.floor(host.clientWidth || 0), MIN_WIDTH);
    const plot = new uPlot(buildChartOptions(initialWidth, height), latestRef.current.data, host);
    plotRef.current = plot;

    let observer: ResizeObserver | undefined;
    if (typeof ResizeObserver === "function") {
      observer = new ResizeObserver((entries) => {
        const entryWidth = entries[0]?.contentRect.width ?? host.clientWidth;
        const nextWidth = Math.max(Math.floor(entryWidth || 0), MIN_WIDTH);
        if (nextWidth !== plot.width) {
          plot.setSize({ width: nextWidth, height });
        }
      });
      observer.observe(host);
    }

    return () => {
      observer?.disconnect();
      plot.destroy();
      plotRef.current = null;
    };
  }, [height]);

  useEffect(() => {
    const plot = plotRef.current;
    if (plot && plot.data !== data) {
      // Imperative in-place update — no React re-mount, no option rebuild.
      plot.setData(data);
    }
  }, [data]);

  // Screen-reader summary of the series currently held (spec 28).
  // Number of points and last value per series; polite live so updates are
  // announced without interrupting the page. Rendered as a fragment so the
  // host div remains container.firstElementChild for the existing mount tests.
  const pointCount = Array.isArray(data[0]) ? (data[0] as unknown[]).length : 0;

  return (
    <>
      <div
        ref={hostRef}
        className={className}
        role="img"
        aria-label={ariaLabel ?? "Time series chart"}
      />
      {/* sr-only verbose fallback when JS canvas is not exposed to AT */}
      <p data-testid="uplot-sr-summary" className="sr-only" aria-live="polite">
        Chart with {pointCount} points: {ariaLabel ?? "Time series chart"}.
      </p>
    </>
  );
}
