/**
 * Diagnostics page (plan P6-T1, spec Section 24).
 *
 * Sections: Physical Memory / Kernel / Commit / Pagefile metric cards, the
 * sortable-filterable process table, and (since P6-T2) the SefiRAM
 * Self-Monitor card showing SefiRAM's own working set/CPU against the
 * Section 24 budgets. The §24 metric cards reuse the same
 * `memory://snapshot` stream as the dashboard; the self-monitor uses its own
 * `self://metrics` stream + `get_self_metrics` first-paint invoke.
 *
 * Honesty contract (spec Section 6): a metric with no documented source is
 * an em dash plus the centralized unavailability tooltip — never zero,
 * never an estimate. Active/Modified/Zeroed/Free are permanently null
 * (forbidden NT APIs); Standby/pools/commit/pagefile-% populate when their
 * documented sources read; Pagefile Used/Available have no snapshot field
 * at all and therefore always render as unavailable.
 */

import { DiagnosticsProcessTable } from "./DiagnosticsProcessTable";
import { MetricCard, MetricRow } from "./MetricCard";
import { SelfMonitorPanel } from "./SelfMonitorPanel";
import { UNAVAILABLE_METRIC_TOOLTIP } from "../../lib/diagnostics";
import { DASH, formatBytes, formatPercent, ratioPercent } from "../../lib/format";
import { useMemoryStream } from "../../hooks/useMemoryStream";
import { useProcessStream } from "../../hooks/useProcessStream";
import { useSelfMetrics } from "../../hooks/useSelfMetrics";
import type { MemorySnapshot, ProcessSnapshot, SelfMetrics } from "../../lib/types";

/** Em dash + (?) tooltip trigger explaining WHY a metric cannot be shown. */
export function UnavailableMetric() {
  return (
    <span
      data-testid="unavailable-metric"
      title={UNAVAILABLE_METRIC_TOOLTIP}
      className="cursor-help whitespace-nowrap text-zinc-400"
    >
      {DASH} <span aria-hidden className="text-zinc-400">(?)</span>
      <span className="sr-only"> unavailable</span>
    </span>
  );
}

type Props = {
  snapshot: MemorySnapshot | null;
  processes: ProcessSnapshot[] | null;
  /**
   * SefiRAM's own metrics (P6-T2). Optional so existing pure-props call
   * sites keep compiling; absent = the panel renders honest dashes.
   */
  selfMetrics?: SelfMetrics | null;
};

/**
 * Presentational core: pure props so the snapshot→UI seam is directly
 * testable without a Tauri event loop.
 */
export function DiagnosticsSections({ snapshot, processes, selfMetrics }: Props) {
  const commitPct =
    snapshot?.commitPercentage ??
    ratioPercent(snapshot?.commitUsageBytes ?? null, snapshot?.commitLimitBytes ?? null);

  return (
    <div className="space-y-5" aria-label="Diagnostics">
      <div className="grid grid-cols-1 gap-3 sm:grid-cols-2 lg:grid-cols-4">
        <MetricCard title="Physical Memory">
          <MetricRow label="Active">
            <UnavailableMetric />
          </MetricRow>
          <MetricRow label="Standby">
            {snapshot?.standbyBytes != null ? (
              formatBytes(snapshot.standbyBytes)
            ) : (
              <UnavailableMetric />
            )}
          </MetricRow>
          <MetricRow label="Modified">
            <UnavailableMetric />
          </MetricRow>
          <MetricRow label="Free">
            <UnavailableMetric />
          </MetricRow>
          <MetricRow label="Zeroed">
            <UnavailableMetric />
          </MetricRow>
        </MetricCard>

        <MetricCard title="Kernel">
          <MetricRow label="Paged Pool">
            {snapshot?.pagedPoolBytes != null ? (
              formatBytes(snapshot.pagedPoolBytes)
            ) : (
              <UnavailableMetric />
            )}
          </MetricRow>
          <MetricRow label="Nonpaged Pool">
            {snapshot?.nonpagedPoolBytes != null ? (
              formatBytes(snapshot.nonpagedPoolBytes)
            ) : (
              <UnavailableMetric />
            )}
          </MetricRow>
        </MetricCard>

        <MetricCard title="Commit">
          <MetricRow label="Committed">
            {snapshot ? formatBytes(snapshot.commitUsageBytes) : <UnavailableMetric />}
          </MetricRow>
          <MetricRow label="Commit Limit">
            {snapshot ? formatBytes(snapshot.commitLimitBytes) : <UnavailableMetric />}
          </MetricRow>
          <MetricRow label="Commit %">
            {commitPct != null ? formatPercent(commitPct) : <UnavailableMetric />}
          </MetricRow>
        </MetricCard>

        <MetricCard title="Pagefile">
          {/* No documented source for pagefile byte counts in the snapshot
              (PDH exposes only aggregate % usage) — always honest dashes. */}
          <MetricRow label="Used" testId="pagefile-used">
            <UnavailableMetric />
          </MetricRow>
          <MetricRow label="Available" testId="pagefile-available">
            <UnavailableMetric />
          </MetricRow>
          <MetricRow label="Usage %">
            {snapshot?.pagefileUsagePercentage != null ? (
              formatPercent(snapshot.pagefileUsagePercentage)
            ) : (
              <UnavailableMetric />
            )}
          </MetricRow>
        </MetricCard>
      </div>

      {/* P6-T2: SefiRAM's own budget, enforced not aspirational (§24). */}
      <div className="grid grid-cols-1 gap-3 lg:grid-cols-3">
        <SelfMonitorPanel metrics={selfMetrics ?? null} />
      </div>

      <DiagnosticsProcessTable processes={processes} />
    </div>
  );
}

/**
 * Live container: subscribes through the SAME event-stream hooks the
 * dashboard uses (no polling loop of any kind here) plus the self://metrics
 * stream for SefiRAM's own numbers (P6-T2).
 */
export function DiagnosticsPage() {
  const { snapshot } = useMemoryStream();
  const { processes } = useProcessStream();
  const { metrics } = useSelfMetrics();
  return (
    <DiagnosticsSections
      snapshot={snapshot}
      processes={processes}
      selfMetrics={metrics}
    />
  );
}
