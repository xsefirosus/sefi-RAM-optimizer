import { useState } from "react";

import { useMemoryStream } from "../../hooks/useMemoryStream";
import { useProcessStream } from "../../hooks/useProcessStream";
import {
  runManualOptimization,
  runSmartOptimization,
  type ManualRunOutcome,
  type SmartOutcome,
} from "../../lib/optimize";
import type { MemorySnapshot } from "../../lib/types";
import { MemoryHistoryChart } from "../charts/MemoryHistoryChart";
import { OptimizeResult } from "../optimize/OptimizeResult";
import { MemoryTiles } from "./MemoryTiles";
import { ProcessTable } from "./ProcessTable";

type OptimizePhase =
  | { state: "idle" }
  | { state: "running" }
  | { state: "done"; outcome: ManualRunOutcome }
  | { state: "failed"; message: string };

type SmartPhase =
  | { state: "idle" }
  | { state: "running" }
  | { state: "done"; outcome: SmartOutcome }
  | { state: "failed"; message: string };

function isHealthGood(snapshot: MemorySnapshot | null): boolean {
  if (!snapshot) return false;
  const availGB = snapshot.availablePhysicalBytes / 1024 ** 3;
  const commitPct = snapshot.commitPercentage ?? 0;
  // Healthy when comfortably above the LOW pressure band (4 GB) and commit
  // well below its LOW threshold (55%) — mirrors the intelligence thresholds.
  return availGB > 4 && commitPct < 55;
}

/**
 * Dashboard (P1-T10) plus manual Optimize (P3-T6) and Smart Optimize (P4-T3).
 *
 * Manual: user-initiated "Optimize now" — always available, primary action.
 * Smart: sustained-pressure triggered, de-emphasized when health good per
 * spec Section 16 ("When health is good, the dashboard must say so plainly
 * and de-emphasize the optimize buttons. Do not manufacture urgency.").
 *
 * Both actions share the Section 17 result screen; smart adds a stoppedEarly
 * note when pressure improves one level and the engine stops early.
 */
export function Dashboard() {
  const { snapshot } = useMemoryStream();
  const { processes } = useProcessStream();
  const [optimize, setOptimize] = useState<OptimizePhase>({ state: "idle" });
  const [smart, setSmart] = useState<SmartPhase>({ state: "idle" });

  const healthGood = isHealthGood(snapshot as MemorySnapshot | null);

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

  function startSmartOptimize() {
    setSmart({ state: "running" });
    runSmartOptimization()
      .then((outcome) => setSmart({ state: "done", outcome }))
      .catch((err: unknown) =>
        setSmart({
          state: "failed",
          message: err instanceof Error ? err.message : String(err),
        }),
      );
  }

  const smartBusy = smart.state === "running";
  const manualBusy = optimize.state === "running";

  return (
    <div className="space-y-5">
      <MemoryTiles snapshot={snapshot} />

      <div className="flex flex-wrap items-center gap-3">
        <button
          type="button"
          onClick={startOptimize}
          disabled={manualBusy || smartBusy}
          aria-busy={manualBusy}
          data-testid="optimize-button"
          className="rounded-lg bg-sky-500 px-4 py-2 text-sm font-semibold text-white shadow-[0_2px_10px_rgba(14,165,233,0.35)] transition hover:bg-sky-400 disabled:cursor-wait disabled:bg-zinc-600 disabled:text-zinc-300 focus-visible:outline focus-visible:outline-2 focus-visible:outline-sky-300"
        >
          Optimize now
        </button>

        <button
          type="button"
          onClick={startSmartOptimize}
          disabled={smartBusy || manualBusy}
          aria-busy={smartBusy}
          data-testid="smart-optimize-button"
          className={
            healthGood
              ? "rounded-lg border border-white/10 bg-transparent px-4 py-2 text-sm font-medium text-zinc-300 transition hover:bg-white/5 disabled:cursor-wait disabled:opacity-50 focus-visible:outline focus-visible:outline-2 focus-visible:outline-zinc-400"
              : "rounded-lg border border-sky-500/20 bg-sky-500/10 px-4 py-2 text-sm font-semibold text-sky-300 transition hover:bg-sky-500/20 disabled:cursor-wait disabled:opacity-50 focus-visible:outline focus-visible:outline-2 focus-visible:outline-sky-300"
          }
          title={
            healthGood
              ? "System health is good — Smart Optimize will check sustained pressure first"
              : "Smart Optimize — runs when sustained HIGH pressure detected"
          }
        >
          Smart Optimize
        </button>

        {(manualBusy || smartBusy) && (
          <p className="text-xs text-zinc-400">Trimming and measuring (T+30 s window)…</p>
        )}
        {optimize.state === "failed" && (
          <p role="alert" className="text-xs text-red-300">
            Optimization could not run: {optimize.message}
          </p>
        )}
        {smart.state === "failed" && (
          <p role="alert" className="text-xs text-red-300">
            Smart Optimize could not run: {smart.message}
          </p>
        )}
        {optimize.state === "done" && optimize.outcome.kind === "busy" && (
          <p role="status" data-testid="busy-note" className="text-xs text-zinc-400">
            Next optimization available in {optimize.outcome.retryAfterSecs}s
            ({optimize.outcome.reason.toLowerCase().replace(/_/g, " ")}).
          </p>
        )}
        {smart.state === "done" && smart.outcome.kind === "busy" && (
          <p role="status" data-testid="smart-busy-note" className="text-xs text-zinc-400">
            Next Smart Optimize available in {smart.outcome.retryAfterSecs}s
            ({smart.outcome.reason.toLowerCase().replace(/_/g, " ")}).
          </p>
        )}
        {smart.state === "done" && smart.outcome.kind === "notTriggered" && (
          <p role="status" data-testid="smart-not-triggered-note" className="text-xs text-zinc-400">
            Smart Optimize not triggered — pressure is {smart.outcome.current} (needs sustained{" "}
            {smart.outcome.needed} for {smart.outcome.requiredSecs}s, currently {smart.outcome.sustainedSecs}
            s).
          </p>
        )}
      </div>

      {optimize.state === "done" && optimize.outcome.kind === "report" && (
        <OptimizeResult
          report={optimize.outcome.report}
          onClose={() => setOptimize({ state: "idle" })}
        />
      )}

      {smart.state === "done" && smart.outcome.kind === "report" && (
        <OptimizeResult
          report={smart.outcome.report}
          stoppedEarly={smart.outcome.stoppedEarly}
          onClose={() => setSmart({ state: "idle" })}
        />
      )}

      <MemoryHistoryChart />
      <ProcessTable processes={processes} />
      {/* a11y live region for screen readers when data updates */}
      <div className="sr-only" aria-live="polite" aria-atomic="false">
        {snapshot
          ? `Memory updated: ${(snapshot.usedPhysicalBytes / 1024 ** 3).toFixed(1)} GB used`
          : "Waiting for memory data"}
      </div>
    </div>
  );
}
