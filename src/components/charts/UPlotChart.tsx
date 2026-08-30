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
 *
 * Layout contract (user-reported defect fix):
 *
 * - uPlot's stylesheet (`uplot/dist/uPlot.min.css`) is imported below and is
 *   REQUIRED: uPlot sizes `.u-wrap` via inline px but gives the canvas no
 *   inline size — without its CSS the canvas renders at device-pixel
 *   attribute size (DPR-scaled) and overflows onto following content, while
 *   the legend `<table>` loses its inline-chip layout and stacks.
 * - The legend `<table class="u-legend">` is relocated out of the plot root
 *   into a slot rendered ABOVE the plot host via the documented
 *   `legend.mount` callback (uPlot.d.ts: "callback for moving the legend
 *   elsewhere"), so legend and plot can never overlap.
 * - The host div carries an explicit pixel height equal to the plot height;
 *   uPlot draws its bottom axis gutter inside that box, so caption content
 *   after the chart always starts below the reserved area.
 */

import "uplot/dist/uPlot.min.css";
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

const AXIS_TEXT = "#d4d4d8"; // zinc-300 10.1:1 on #0f0f10 passes AAA 7:1 small (was zinc-400 #a1a1aa 6.8:1 fails AAA)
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

/**
 * Round a rough step size UP to the nearest value on the classic 1-2-5
 * ladder (…0.1, 0.2, 0.5, 1, 2, 5, 10…) so axis ticks land on round numbers.
 */
function niceStep(roughStep: number): number {
  const magnitude = 10 ** Math.floor(Math.log10(roughStep));
  const normalized = roughStep / magnitude;
  const step = normalized <= 1 ? 1 : normalized <= 2 ? 2 : normalized <= 5 ? 5 : 10;
  return step * magnitude;
}

/**
 * Y-scale decision for the memory chart — left axis (RAM used / available):
 *
 * Zero-baseline linear range whose top is `dataMax` rounded UP to the next
 * nice tick (~4 divisions). Honest 0 baseline + round GB ceiling only — no
 * numbers fabricated, no padded min/max float.
 */
export function memoryYRange(
  _self: unknown,
  _dataMin: number | null | undefined,
  dataMax: number | null | undefined,
): [number, number] {
  const max =
    typeof dataMax === "number" && Number.isFinite(dataMax) && dataMax > 0 ? dataMax : 0;
  if (max === 0) return [0, 1]; // degenerate/empty data → minimal valid range
  // 12-significant-digit snap kills float dust from e.g. 3 * 0.02.
  const top = Number((Math.ceil(max / niceStep(max / 4)) * niceStep(max / 4)).toPrecision(12));
  return [0, top];
}

/**
 * Right-axis Y-scale for Commit (bytes → GB, violet-400).
 *
 * Same honest 0-baseline nice-step logic as {@link memoryYRange} but on a
 * dedicated `commit` scale so Commit (RAM + pagefile) no longer squashes the
 * left RAM scale when it legitimately exceeds physical RAM on Windows.
 * Separate scale keeps both axes truthful and readable.
 */
export function commitYRange(
  _self: unknown,
  _dataMin: number | null | undefined,
  dataMax: number | null | undefined,
): [number, number] {
  const max =
    typeof dataMax === "number" && Number.isFinite(dataMax) && dataMax > 0 ? dataMax : 0;
  if (max === 0) return [0, 1];
  const top = Number((Math.ceil(max / niceStep(max / 4)) * niceStep(max / 4)).toPrecision(12));
  return [0, top];
}

/** Default chart options: dark Fluent palette, GB units, explicit gaps, dual Y-scales. */
export function buildChartOptions(
  width: number,
  height: number,
  legendMountTarget?: HTMLElement | null,
): ChartOptions {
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
        scale: "y",
        value: gbLegendValue,
        points: { show: false },
      },
      {
        label: "Available",
        stroke: SERIES_STYLES.available,
        width: 1.5,
        spanGaps: false,
        scale: "y",
        value: gbLegendValue,
        points: { show: false },
      },
      {
        label: "Commit",
        stroke: SERIES_STYLES.commit,
        width: 1.5,
        spanGaps: false,
        scale: "commit",
        value: gbLegendValue,
        points: { show: false },
      },
    ],
    axes: [
      { ...commonAxis, values: timeAxisValues, scale: "x" },
      { ...commonAxis, values: gbAxisValues, scale: "y", side: 3 },
      {
        ...commonAxis,
        values: gbAxisValues,
        scale: "commit",
        side: 1,
        grid: { show: false },
      },
    ],
    scales: {
      x: { time: true },
      y: { range: memoryYRange },
      commit: { range: commitYRange },
    },
    legend: {
      show: true,
      // Move the legend <table> out of the plot root into the wrapper's slot
      // above the chart (called exactly once by uPlot at construction). If no
      // target was provided, keep uPlot's default placement below the plot.
      ...(legendMountTarget
        ? {
            mount: (_self: uPlot, el: HTMLElement) => {
              legendMountTarget.appendChild(el);
            },
          }
        : {}),
    },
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
  // Legend relocation target: rendered above the plot box; uPlot's
  // legend.mount moves its <table class="u-legend"> here exactly once.
  const legendSlotRef = useRef<HTMLDivElement | null>(null);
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
    const plot = new uPlot(
      buildChartOptions(initialWidth, height, legendSlotRef.current),
      latestRef.current.data,
      host,
    );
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
  // host div remains reachable via its stable test id for the mount tests.
  const pointCount = Array.isArray(data[0]) ? (data[0] as unknown[]).length : 0;

  return (
    <>
      {/* Legend row: lives BEFORE the plot box in DOM order so legend and
          plot are structurally incapable of overlapping. */}
      <div ref={legendSlotRef} data-testid="uplot-legend-slot" />
      <div
        ref={hostRef}
        data-testid="uplot-chart-host"
        className={className}
        style={{ height }}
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
