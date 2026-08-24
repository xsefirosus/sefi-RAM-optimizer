/**
 * Diagnostics page (plan P6-T1, spec Section 24).
 *
 * Sections: Physical Memory / Kernel / Commit / Pagefile metric cards plus
 * the sortable-filterable process table. Every value comes from the same
 * `memory://snapshot` stream the dashboard uses — the existing
 * useMemoryStream/useProcessStream hooks are reused verbatim, so this page
 * adds NO new polling and NO new Tauri command.
 *
 * Honesty contract (spec Section 6): a metric with no documented source is
 * an em dash plus the centralized unavailability tooltip — never zero,
 * never an estimate. Active/Modified/Zeroed/Free are permanently null
 * (forbidden NT APIs); Standby/pools/commit/pagefile-% populate when their
 * documented sources read; Pagefile Used/Available have no snapshot field
 * at all and therefore always render as unavailable.
 */

import { DiagnosticsProcessTable } from "./DiagnosticsProcessTable";
import { UNAVAILABLE_METRIC_TOOLTIP } from "../../lib/diagnostics";
import { DASH, formatBytes, formatPercent, ratioPercent } from "../../lib/format";
import { useMemoryStream } from "../../hooks/useMemoryStream";
import { useProcessStream } from "../../hooks/useProcessStream";
import type { MemorySnapshot, ProcessSnapshot } from "../../lib/types";

/** Em dash + (?) tooltip trigger explaining WHY a metric cannot be shown. */
export function UnavailableMetric() {
  return (
    <span
      data-testid="unavailable-metric"
      title={UNAVAILABLE_METRIC_TOOLTIP}
      className="cursor-help whitespace-nowrap text-zinc-500"
    >
      {DASH} <span aria-hidden className="text-zinc-600">(?)</span>
      <span className="sr-only"> unavailable</span>
    </span>
  );
}

/** One labelled metric row inside a card. */
function MetricRow({
  label,
  children,
  testId,
}: {
  label: string;
  children: React.ReactNode;
  testId?: string;
}) {
  return (
    <div
      className="flex items-baseline justify-between gap-4 border-b border-white/[0.04] py-1.5 last:border-b-0"
      data-testid={testId}
    >
      <dt className="text-xs text-zinc-400">{label}</dt>
      <dd className="text-sm font-medium tabular-nums text-zinc-100">{children}</dd>
    </div>
  );
}

/** One Fluent-style diagnostics card with its spec §24 heading. */
function MetricCard({
  title,
  children,
}: {
  title: string;
  children: React.ReactNode;
}) {
  return (
    <section
      aria-labelledby={`diagnostics-${title.toLowerCase().replace(/\s+/g, "-")}-heading`}
      className="rounded-xl border border-white/10 bg-white/[0.04] px-5 py-4 backdrop-blur-xl shadow-[0_8px_32px_rgba(0,0,0,0.35),inset_0_1px_0_rgba(255,255,255,0.05)]"
    >
      <h2
        id={`diagnostics-${title.toLowerCase().replace(/\s+/g, "-")}-heading`}
        className="mb-2 text-[11px] font-semibold uppercase tracking-[0.14em] text-zinc-400"
      >
        {title}
      </h2>
      <dl>{children}</dl>
    </section>
  );
}

type Props = {
  snapshot: MemorySnapshot | null;
  processes: ProcessSnapshot[] | null;
};

/**
 * Presentational core: pure props so the snapshot→UI seam is directly
 * testable without a Tauri event loop.
 */
export function DiagnosticsSections({ snapshot, processes }: Props) {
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

      <DiagnosticsProcessTable processes={processes} />
    </div>
  );
}

/**
 * Live container: subscribes through the SAME event-stream hooks the
 * dashboard uses (no polling loop of any kind here).
 */
export function DiagnosticsPage() {
  const { snapshot } = useMemoryStream();
  const { processes } = useProcessStream();
  return <DiagnosticsSections snapshot={snapshot} processes={processes} />;
}
