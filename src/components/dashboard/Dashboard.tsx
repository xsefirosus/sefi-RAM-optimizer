import { useState } from "react";

import { useMemoryStream } from "../../hooks/useMemoryStream";
import { useProcessStream } from "../../hooks/useProcessStream";
import {
  runManualOptimization,
  type ManualRunOutcome,
} from "../../lib/optimize";
import { MemoryHistoryChart } from "../charts/MemoryHistoryChart";
import { OptimizeResult } from "../optimize/OptimizeResult";
import { MemoryTiles } from "./MemoryTiles";
import { ProcessTable } from "./ProcessTable";

type OptimizePhase =
  | { state: "idle" }
  | { state: "running" }
  | { state: "done"; outcome: ManualRunOutcome }
  | { state: "failed"; message: string };

/**
 * Dashboard (P1-T10) plus the manual Optimize action (plan P3-T6).
 *
 * The action invokes `optimize_manual` and renders the Section 17 result
 * screen in place. A full pass includes the analyzer's T+30 s measurement,
 * so the button disables with an honest progress note while it resolves.
 * Cooldown-busy is a status line, not an error; there is no retry prompt.
 */
export function Dashboard() {
  const { snapshot } = useMemoryStream();
  const { processes } = useProcessStream();
  const [optimize, setOptimize] = useState<OptimizePhase>({ state: "idle" });

  function startOptimize() {
    setOptimize({ state: "running" });
    runManualOptimization()
      .then((outcome) => setOptimize({ state: "done", outcome }))
      .catch((err: unknown) =>
        setOptimize({
          state: "failed",
          message: err instanceof Error ? err.message : String(err),
        }),
      );
  }

  return (
    <div className="space-y-5">
      <MemoryTiles snapshot={snapshot} />

      <div className="flex items-center gap-3">
        <button
          type="button"
          onClick={startOptimize}
          disabled={optimize.state === "running"}
          aria-busy={optimize.state === "running"}
          data-testid="optimize-button"
          className="rounded-lg bg-sky-500 px-4 py-2 text-sm font-semibold text-white shadow-[0_2px_10px_rgba(14,165,233,0.35)] transition hover:bg-sky-400 disabled:cursor-wait disabled:bg-zinc-600 disabled:text-zinc-300 focus-visible:outline focus-visible:outline-2 focus-visible:outline-sky-300"
        >
          Optimize now
        </button>
        {optimize.state === "running" && (
          // The analyzer measures T+0 / T+10 s / T+30 s — say so instead of
          // a spinner with no story.
          <p className="text-xs text-zinc-400">
            Trimming and measuring (T+30 s window)…
          </p>
        )}
        {optimize.state === "failed" && (
          <p role="alert" className="text-xs text-red-300">
            Optimization could not run: {optimize.message}
          </p>
        )}
        {optimize.state === "done" && optimize.outcome.kind === "busy" && (
          <p role="status" data-testid="busy-note" className="text-xs text-zinc-400">
            Next optimization available in {optimize.outcome.retryAfterSecs}s
            ({optimize.outcome.reason.toLowerCase().replace(/_/g, " ")}).
          </p>
        )}
      </div>

      {optimize.state === "done" && optimize.outcome.kind === "report" && (
        <OptimizeResult
          report={optimize.outcome.report}
          onClose={() => setOptimize({ state: "idle" })}
        />
      )}

      <MemoryHistoryChart />
      <ProcessTable processes={processes} />
      {/* a11y live region for screen readers when data updates */}
      <div className="sr-only" aria-live="polite" aria-atomic="false">
        {snapshot ? `Memory updated: ${(snapshot.usedPhysicalBytes / 1024 ** 3).toFixed(1)} GB used` : "Waiting for memory data"}
      </div>
    </div>
  );
}
