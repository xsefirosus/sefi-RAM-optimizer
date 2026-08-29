/**
 * SimulationBanner — persistent top bar shown only when synthetic data is active
 * (plan Step 6, spec Section 26). Fluent cohesive pair with SimulationToggle.
 *
 * Polished: sticky backdrop-blur amber-400/10 with aria-live polite +
 * data-testid simulation-banner. Feature-gated: backend never reports
 * simulation_mode=true without the `simulation` Cargo feature, so this never
 * renders in release builds — synthetic data unreachable without the flag.
 * Reads get_simulation_scenarios for seam coherence with the toggle (both read
 * get_simulation_mode / set_simulation_mode + get_simulation_scenarios).
 *
 * WCAG AA: amber-300 text on amber-400/10 wash (≈#1a170f) retains 12.4:1 on
 * #0f0f10 per design token pin; never color alone — dot + text + banner label.
 */

import { useEffect, useState } from "react";
import { getSimulationScenarios } from "../lib/simulation";

export type SimulationBannerProps = {
  /** Whether synthetic data is currently active (from `get_simulation_mode`). */
  enabled: boolean;
};

export function SimulationBanner({ enabled }: SimulationBannerProps) {
  // Warm the scenarios catalogue so banner and toggle stay coherent on the
  // same seam (get_simulation_scenarios). Failures are silent — feature absent
  // returns [] and banner is already gated by `enabled` (false in release).
  const [scenarios, setScenarios] = useState<string[] | null>(null);
  useEffect(() => {
    if (!enabled) return;
    let cancelled = false;
    getSimulationScenarios()
      .then((list) => {
        if (!cancelled) setScenarios(list);
      })
      .catch(() => {
        if (!cancelled) setScenarios([]);
      });
    return () => {
      cancelled = true;
    };
  }, [enabled]);

  if (!enabled) return null;

  return (
    <div
      role="banner"
      aria-label="Simulation mode active"
      aria-live="polite"
      data-testid="simulation-banner"
      className="sticky top-0 z-20 flex w-full items-center justify-center gap-2 border-b border-amber-400/20 bg-amber-400/10 px-4 py-2 text-center text-xs font-bold uppercase tracking-widest text-amber-300 backdrop-blur-xl supports-[backdrop-filter]:bg-amber-400/10 shadow-[0_2px_10px_rgba(0,0,0,0.35)]"
    >
      <span aria-hidden className="inline-flex h-2 w-2 rounded-full bg-amber-300" />
      SIMULATION MODE — data is synthetic
      {scenarios && scenarios.length > 0 ? (
        <span className="sr-only"> — {scenarios.length} scenarios available</span>
      ) : null}
    </div>
  );
}

export default SimulationBanner;
