/**
 * AdvancedSection — Settings → Advanced (spec Section 23).
 *
 * Export diagnostics affordance placeholder (local-only, no backend dep).
 * Real export will wire in a later step; this keeps the section honest and
 * grep-countable while preserving the Fluent card language.
 */

export function AdvancedSection() {
  return (
    <section
      aria-labelledby="advanced-section-heading"
      className="relative overflow-hidden rounded-xl border border-white/10 bg-white/[0.04] px-5 py-4 backdrop-blur-xl shadow-[0_4px_24px_rgba(0,0,0,0.25),inset_0_1px_0_rgba(255,255,255,0.06)]"
    >
      <div aria-hidden className="pointer-events-none absolute inset-0 rounded-xl bg-gradient-to-b from-white/[0.07] to-transparent" />
      <div className="relative">
        <h3 id="advanced-section-heading" className="text-sm font-semibold tracking-tight text-zinc-100">
          Advanced
        </h3>
        <p className="mt-1 text-xs leading-relaxed text-zinc-400">Diagnostics and developer options.</p>

        <div className="mt-4 rounded-lg border border-white/10 bg-white/[0.03] p-4">
          <h4 className="text-sm font-medium text-zinc-200">Export diagnostics</h4>
          <p className="mt-1 max-w-md text-xs leading-relaxed text-zinc-400">
            Save a redacted diagnostics snapshot for support. This is a local-only export — no data leaves
            your machine until you share it. (Coming soon — placeholder affordance for step 5 wiring.)
          </p>
          <button
            type="button"
            disabled
            aria-disabled="true"
            title="Export diagnostics — coming soon"
            data-testid="export-diagnostics-button"
            className="mt-3 inline-flex items-center rounded-lg border border-white/10 bg-white/[0.06] px-3 py-1.5 text-xs font-medium text-zinc-300 opacity-60 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-sky-500 disabled:cursor-not-allowed"
          >
            Export diagnostics
          </button>
          <p className="mt-2 text-[11px] text-zinc-500">Placeholder — no filesystem access in this slice (spec §23).</p>
        </div>
      </div>
    </section>
  );
}

export default AdvancedSection;
