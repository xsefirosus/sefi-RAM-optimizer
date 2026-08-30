/**
 * OptimizeResult (plan P3-T6) — the optimization result screen per spec
 * Section 17.
 *
 * Layout contract:
 *
 *   Optimization Complete
 *   Available RAM      1.2 GB → 4.1 GB
 *   Memory Pressure    HIGH → MODERATE
 *   Processes Optimized  4
 *   Processes Skipped    17   [expandable: reason per process]
 *
 * Honesty rules (spec Sections 11 and 13):
 * - REVERTED outcomes are styled neutral — a revert is information, not a
 *   failure and not a success; it recovers nothing.
 * - SUSTAINED rows headline their recovered MB.
 * - A minimal-improvement run renders as SUCCESS with the spec sentence,
 *   never as failure, and there is no retry prompt anywhere on this screen.
 */

import { useState } from "react";

import type {
  MemoryReadingDto,
  OptimizationReportDto,
} from "../../lib/optimize";
import { formatBytes } from "../../lib/format";

function ReadingRow({ label, before, after }: {
  label: string;
  before: string;
  after: string;
}) {
  return (
    <div className="flex items-baseline justify-between gap-4 border-b border-white/5 py-2 last:border-b-0">
      <dt className="text-sm text-zinc-300">{label}</dt>
      <dd className="text-sm font-medium tabular-nums">
        {before} <span aria-hidden className="text-zinc-300">→</span>{" "}
        <span className="text-zinc-100">{after}</span>
      </dd>
    </div>
  );
}

function pressureLabel(reading: MemoryReadingDto): string {
  return reading.pressure;
}

export function OptimizeResult({
  report,
  stoppedEarly,
  onClose,
}: {
  report: OptimizationReportDto;
  stoppedEarly?: boolean;
  onClose?: () => void;
}) {
  const [skipsOpen, setSkipsOpen] = useState(false);
  const skipsId = "optimize-result-skipped-list";

  const minimal = report.honestOutcome === "minimal";

  return (
    <section
      aria-labelledby="optimize-result-title"
      className="rounded-xl border border-white/10 bg-white/[0.03] p-5 backdrop-blur"
    >
      {/* Completion is announced politely to screen readers. */}
      <p role="status" className="sr-only">
        Optimization complete. {report.optimizedCount} processes optimized,{" "}
        {report.skipped.length} skipped.
        {minimal ? " Minimal improvement." : ""}
        {stoppedEarly ? " Stopped early — pressure improved." : ""}
      </p>

      <div className="flex items-center gap-3">
        <h2 id="optimize-result-title" className="text-base font-semibold tracking-tight">
          Optimization Complete
        </h2>
        {onClose && (
          <button
            type="button"
            onClick={onClose}
            className="ml-auto rounded-lg border border-white/10 px-3 py-1 text-xs text-zinc-300 hover:bg-white/5 focus-visible:outline focus-visible:outline-2 focus-visible:outline-sky-400"
          >
            Back to dashboard
          </button>
        )}
      </div>

      {/* Spec Section 17 readings */}
      <dl className="mt-3">
        <ReadingRow
          label="Available RAM"
          before={formatBytes(report.before.availableBytes)}
          after={formatBytes(report.after.availableBytes)}
        />
        <ReadingRow
          label="Commit"
          before={formatBytes(report.before.commitBytes)}
          after={formatBytes(report.after.commitBytes)}
        />
        <ReadingRow
          label="Memory Pressure"
          before={pressureLabel(report.before)}
          after={pressureLabel(report.after)}
        />
      </dl>

      <div className="mt-4 grid grid-cols-2 gap-3">
        <div className="rounded-lg border border-white/10 bg-white/[0.02] p-3">
          <p className="text-xs uppercase tracking-wide text-zinc-300">Processes Optimized</p>
          <p className="mt-1 text-xl font-semibold tabular-nums" data-testid="optimized-count">
            {report.optimizedCount}
          </p>
          {report.sustainedRecoveredBytes > 0 && (
            <p className="text-xs text-emerald-300">
              {formatBytes(report.sustainedRecoveredBytes)} sustained
            </p>
          )}
        </div>
        <div className="rounded-lg border border-white/10 bg-white/[0.02] p-3">
          <p className="text-xs uppercase tracking-wide text-zinc-300">Processes Skipped</p>
          <p className="mt-1 text-xl font-semibold tabular-nums" data-testid="skipped-count">
            {report.skipped.length}
          </p>
        </div>
      </div>

      {/* Expandable skip list — native button = keyboard operable by UA;
          aria-expanded + aria-controls expose the disclosure state. */}
      {report.skipped.length > 0 && (
        <div className="mt-3">
          <button
            type="button"
            aria-expanded={skipsOpen}
            aria-controls={skipsId}
            data-testid="skip-toggle"
            onClick={() => setSkipsOpen((open) => !open)}
            className="w-full rounded-lg border border-white/10 px-3 py-2 text-left text-sm text-zinc-200 hover:bg-white/5 focus-visible:outline focus-visible:outline-2 focus-visible:outline-sky-400"
          >
            <span aria-hidden className="mr-2 inline-block w-3">
              {skipsOpen ? "▾" : "▸"}
            </span>
            Why were processes skipped?
          </button>
          <ul
            id={skipsId}
            hidden={!skipsOpen}
            data-testid="skip-list"
            className="mt-2 space-y-1.5"
          >
            {report.skipped.map((skip) => (
              <li
                key={`${skip.pid}-${skip.reason}`}
                className="rounded-lg border border-white/5 bg-white/[0.02] px-3 py-2"
              >
                <p className="text-sm">
                  <span className="font-medium">{skip.name || `PID ${skip.pid}`}</span>{" "}
                  <span className="text-zinc-300">· PID {skip.pid}</span>
                </p>
                <p className="text-xs text-zinc-300">
                  <span className="font-mono uppercase text-zinc-300">{skip.reason}</span>{" "}
                  — {skip.detail}
                </p>
              </li>
            ))}
          </ul>
        </div>
      )}

      {/* Per-process outcomes (spec Section 13 report items). REVERTED is
          deliberately neutral zinc — honest information, not failure. */}
      {report.optimized.length > 0 && (
        <ul className="mt-3 space-y-1.5" data-testid="optimized-list">
          {report.optimized.map((row) => (
            <li
              key={`${row.pid}-${row.outcome}`}
              className="flex items-center justify-between gap-3 rounded-lg border border-white/5 bg-white/[0.02] px-3 py-2"
            >
              <span className="truncate text-sm">
                {row.name || `PID ${row.pid}`}
                <span className="ml-2 text-zinc-300">· PID {row.pid}</span>
              </span>
              {row.outcome === "SUSTAINED" ? (
                <span className="shrink-0 rounded-full border border-sky-500/20 bg-sky-500/10 px-2.5 py-0.5 text-xs font-medium text-sky-300">
                  Sustained {formatBytes(row.recoveredBytes)}
                </span>
              ) : (
                <span className="shrink-0 rounded-full border border-white/10 bg-white/5 px-2.5 py-0.5 text-xs font-medium text-zinc-300">
                  Reverted within 30 s
                </span>
              )}
            </li>
          ))}
        </ul>
      )}

      {/* Spec Section 13: minimal improvement IS an acceptable successful
          outcome. Success styling; no retry prompt, ever. */}
      {minimal && (
        <p
          data-testid="minimal-banner"
          className="mt-4 rounded-lg border border-emerald-500/20 bg-emerald-500/10 px-3 py-2 text-sm text-emerald-300"
        >
          Windows is already managing memory efficiently. Optimization produced
          minimal improvement.
        </p>
      )}

      {/* Smart Optimize early-stop (spec Section 12): stopped as soon as
          pressure improved one level. */}
      {stoppedEarly && (
        <p
          data-testid="stopped-early-note"
          className="mt-3 rounded-lg border border-sky-500/20 bg-sky-500/10 px-3 py-2 text-sm text-sky-300"
        >
          Stopped early — pressure improved one level. No further trimming needed.
        </p>
      )}
    </section>
  );
}
