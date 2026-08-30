/**
 * SimulationToggle — Settings → Advanced → Simulation mode (plan Step 6).
 *
 * Cohesive Fluent pair with SimulationBanner: accessible role=switch with
 * aria-checked, loading/error/empty states, and honest feature-gate message
 * "Not available in release builds". Both read get_simulation_mode /
 * set_simulation_mode + get_simulation_scenarios; banner never renders when
 * feature absent (release builds return false/[]).
 *
 * Seams under test (pre-agreed, contract-first at API seam):
 * 1. get_simulation_mode → initial flag (release gate → false).
 * 2. get_simulation_scenarios → catalogue ([] when feature absent).
 * 3. set_simulation_mode(enabled) → toggled flag or honest error when absent.
 * 4. loading → "Loading simulation mode…" aria-busy honest.
 * 5. error → role=alert red-400 line.
 * 6. empty/feature-gate → "Not available in release builds" when catalogue [].
 * 7. success → enabled line "SIMULATION MODE — data is synthetic" amber-300.
 *
 * WCAG AA: never color alone — On/Off text + switch state, amber line + banner,
 * focus-visible ring sky-500, 4.5:1 text on #0f0f10 (zinc-100/300).
 * No new deps — reuses @tauri-apps/api via simulation lib (rung 5), native
 * checkbox role=switch (rung 4), tailwind (rung 5).
 */

import { useEffect, useState } from "react";
import { getSimulationMode, getSimulationScenarios, setSimulationMode } from "../../lib/simulation";

export type SimulationToggleProps = {
  /** Controlled enabled value (when App manages state, banner and toggle stay in sync). */
  controlledEnabled?: boolean;
  /** Notify parent when the flag changes (so the banner updates). */
  onEnabledChange?: (enabled: boolean) => void;
};

export function SimulationToggle({ controlledEnabled, onEnabledChange }: SimulationToggleProps) {
  const [internalEnabled, setInternalEnabled] = useState(false);
  const enabled = controlledEnabled ?? internalEnabled;
  const setEnabled = (next: boolean) => {
    if (controlledEnabled === undefined) setInternalEnabled(next);
    onEnabledChange?.(next);
  };

  const [loading, setLoading] = useState(controlledEnabled === undefined);
  const [scenariosLoading, setScenariosLoading] = useState(true);
  const [scenarios, setScenarios] = useState<string[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [updating, setUpdating] = useState(false);

  // Fetch simulation mode (unless controlled) + scenarios catalogue
  useEffect(() => {
    let cancelled = false;

    if (controlledEnabled !== undefined) {
      // eslint-disable-next-line react-hooks/set-state-in-effect -- controlled mode syncs loading flag once; no cascading loop
      setLoading(false);
    } else {
      getSimulationMode()
        .then((flag) => {
          if (!cancelled) setInternalEnabled(flag);
        })
        .catch((err) => {
          if (!cancelled) setError(String(err));
        })
        .finally(() => {
          if (!cancelled) setLoading(false);
        });
    }

    // Always fetch scenarios so toggle and banner share the same seam (feature gate honest)
    getSimulationScenarios()
      .then((list) => {
        if (!cancelled) {
          setScenarios(list);
          setScenariosLoading(false);
        }
      })
      .catch(() => {
        if (!cancelled) {
          setScenarios([]);
          setScenariosLoading(false);
        }
      });

    return () => {
      cancelled = true;
    };
  }, [controlledEnabled]);

  const onToggle = async () => {
    const next = !enabled;
    setUpdating(true);
    setError(null);
    try {
      const result = await setSimulationMode(next);
      setEnabled(result);
      // Refresh scenarios after toggle (catalogue may become visible on enable)
      try {
        const list = await getSimulationScenarios();
        setScenarios(list);
      } catch {
        // keep previous catalogue on refresh failure
      }
    } catch (err) {
      setError(String(err));
    } finally {
      setUpdating(false);
    }
  };

  if (loading || scenariosLoading) {
    return (
      <p className="text-xs text-zinc-300" aria-live="polite" aria-busy="true">
        Loading simulation mode…
      </p>
    );
  }

  const isFeatureAbsent = scenarios !== null && scenarios.length === 0;
  const disableSwitch = updating || isFeatureAbsent;

  return (
    <div className="rounded-lg border border-white/10 bg-white/[0.03] p-4 backdrop-blur-xl">
      <div className="flex items-center justify-between gap-4">
        <div>
          <h3 className="text-sm font-semibold text-zinc-100">Simulation mode</h3>
          <p className="mt-1 max-w-md text-xs leading-relaxed text-zinc-300">
            Use synthetic data from declarative JSON fixtures (spec Section 26) for testing and demos. When
            enabled a persistent banner appears and all metrics come from{" "}
            <code className="rounded bg-white/10 px-1">MockProvider</code>. Not available in release builds
            without the <code className="rounded bg-white/10 px-1">simulation</code> feature flag.
          </p>
          {isFeatureAbsent ? (
            <p className="mt-2 text-xs font-medium text-zinc-300" data-testid="simulation-feature-gate">
              Not available in release builds.
            </p>
          ) : null}
          {!isFeatureAbsent && scenarios && scenarios.length > 0 ? (
            <p className="mt-2 text-xs text-zinc-300" aria-live="polite">
              {scenarios.length} scenario{scenarios.length === 1 ? "" : "s"} available
              <span className="sr-only">: {scenarios.join(", ")}</span>
            </p>
          ) : null}
          {isFeatureAbsent && !scenariosLoading ? (
            <p className="mt-1 text-xs text-zinc-300">No simulation scenarios — catalogue empty.</p>
          ) : null}
        </div>
        <label className="inline-flex cursor-pointer items-center gap-2">
          <input
            type="checkbox"
            role="switch"
            aria-checked={enabled}
            aria-label="Simulation mode"
            checked={enabled}
            onChange={onToggle}
            disabled={disableSwitch}
            aria-describedby={isFeatureAbsent ? "simulation-feature-gate" : undefined}
            className="h-5 w-10 appearance-none rounded-full bg-zinc-700 p-0.5 transition-colors checked:bg-amber-400 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-sky-500 disabled:opacity-50 disabled:cursor-not-allowed"
          />
          <span className="text-xs font-medium text-zinc-300">{enabled ? "On" : "Off"}</span>
        </label>
      </div>
      {error ? (
        <p role="alert" className="mt-3 text-xs text-red-400">
          {error}
        </p>
      ) : null}
      {enabled ? (
        <p className="mt-3 text-xs font-medium text-amber-300">SIMULATION MODE — data is synthetic (persistent banner above).</p>
      ) : null}
    </div>
  );
}

export default SimulationToggle;
