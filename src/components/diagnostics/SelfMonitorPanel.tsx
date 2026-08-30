/**
 * Self-monitoring panel (plan P6-T2, spec Section 24 budget block).
 *
 * "If a RAM optimizer cannot show its own numbers, it has no credibility."
 * Shows SefiRAM's own PID, working set, CPU % and uptime, live, fed by the
 * `self://metrics` sampler event (the backend samples itself on the SAME
 * memory-tier tick — no new polling loop anywhere).
 *
 * Budget badges compare each live value against the SELF_* constants
 * (`src/lib/diagnostics.ts`, mirroring the Rust thresholds verbatim):
 * pass = emerald, fail = AMBER INFORMATIONAL (honest visibility, not
 * urgency styling), unknown = calm zinc. Values are the raw tracked
 * numbers; a not-yet-sampled metric is an em dash, never zero.
 */

import {
  budgetBadgeText,
  cpuBudgetState,
  formatUptime,
  rssBudgetState,
  SELF_CPU_BUDGET_PERCENT,
  SELF_RSS_BUDGET_MB,
  type BudgetState,
} from "../../lib/diagnostics";
import { DASH, formatBytes, formatCpu } from "../../lib/format";
import type { SelfMetrics } from "../../lib/types";
import { MetricCard, MetricRow } from "./MetricCard";

/** Badge styling per verdict: fail stays amber/informational by design. */
const BADGE_STYLES: Record<BudgetState, string> = {
  pass: "border-emerald-500/20 bg-emerald-500/10 text-emerald-300",
  fail: "border-amber-500/30 bg-amber-500/10 text-amber-300",
  unknown: "border-white/10 bg-white/[0.04] text-zinc-300",
};

function BudgetBadge({ state, label, testId }: { state: BudgetState; label: string; testId: string }) {
  return (
    <span
      data-testid={testId}
      data-state={state}
      title={`Spec Section 24 budget: ${label} (enforced, not aspirational)`}
      className={`inline-flex items-center gap-1 rounded-full border px-2 py-0.5 text-[10px] font-medium leading-none ${BADGE_STYLES[state]}`}
    >
      {budgetBadgeText(state, label)}
    </span>
  );
}

type Props = {
  /** Latest self metrics; null until the first fetch/event arrives. */
  metrics: SelfMetrics | null;
};

/**
 * Presentational core: pure props so the metrics→UI seam is directly
 * testable without a Tauri event loop.
 */
export function SelfMonitorPanel({ metrics }: Props) {
  const ws = metrics?.workingSetBytes ?? null;
  const cpu = metrics?.cpuPercent ?? null;
  const uptime = metrics?.uptimeSecs ?? null;
  const rssState = rssBudgetState(ws);
  const cpuState = cpuBudgetState(cpu);

  return (
    <MetricCard title="SefiRAM Self-Monitor">
      <MetricRow label="PID" testId="self-pid">
        {metrics ? (
          metrics.pid
        ) : (
          <span className="text-zinc-300">{DASH}</span>
        )}
      </MetricRow>
      <MetricRow label="Working Set" testId="self-working-set">
        <span className="inline-flex items-center gap-2">
          {formatBytes(ws)}
          <BudgetBadge
            state={rssState}
            label={`${SELF_RSS_BUDGET_MB} MB`}
            testId="rss-budget-badge"
          />
        </span>
      </MetricRow>
      <MetricRow label="CPU" testId="self-cpu">
        <span className="inline-flex items-center gap-2">
          {formatCpu(cpu)}
          <BudgetBadge
            state={cpuState}
            label={`${SELF_CPU_BUDGET_PERCENT}%`}
            testId="cpu-budget-badge"
          />
        </span>
      </MetricRow>
      <MetricRow label="Uptime" testId="self-uptime">
        {uptime != null ? (
          formatUptime(uptime)
        ) : (
          <span className="text-zinc-300">{DASH}</span>
        )}
      </MetricRow>
    </MetricCard>
  );
}
