/**
 * Shared diagnostics card primitives (plan P6-T1; extracted in P6-T2 so the
 * SelfMonitorPanel reuses the exact same Fluent-style card and metric row
 * instead of duplicating markup — single definition site).
 */

/** One labelled metric row inside a card. */
export function MetricRow({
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
export function MetricCard({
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
