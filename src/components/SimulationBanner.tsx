/**
 * SimulationBanner — persistent top bar shown only when synthetic data is active
 * (plan P6-T6, spec Section 26).
 *
 * "SIMULATION MODE — data is synthetic" must be visually unmistakable and
 * persistent. When the `simulation` Cargo feature is absent the backend never
 * reports `simulation_mode=true`, so this component never renders in release
 * builds — synthetic data is unreachable without the feature flag.
 *
 * Frontend gating note: Vite builds with `VITE_SIMULATION` unset keep the
 * component code but the `enabled` prop stays `false` (backend gate), so the
 * banner is dead-code-eliminated in practice. A true compile-out would also
 * strip the import via `define: { 'import.meta.env.VITE_SIMULATION': '"false"' }`
 * — the `enabled` check is the contract the gate is verified against.
 */

export type SimulationBannerProps = {
  /** Whether synthetic data is currently active (from `get_simulation_mode`). */
  enabled: boolean;
};

export function SimulationBanner({ enabled }: SimulationBannerProps) {
  if (!enabled) return null;

  return (
    <div
      role="banner"
      aria-label="Simulation mode active"
      data-testid="simulation-banner"
      className="flex w-full items-center justify-center gap-2 bg-amber-400 px-4 py-2 text-center text-xs font-bold uppercase tracking-widest text-black shadow-[0_2px_10px_rgba(0,0,0,0.35)]"
    >
      <span aria-hidden className="inline-flex h-2 w-2 rounded-full bg-black" />
      SIMULATION MODE — data is synthetic
    </div>
  );
}

export default SimulationBanner;
