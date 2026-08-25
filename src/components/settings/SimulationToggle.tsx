/**
 * SimulationToggle — Settings → Advanced → Simulation mode (plan P6-T6).
 *
 * Wires the `set_simulation_mode` command: toggling switches the backend
 * `SimulationProvider` delegate to `MockProvider`. The banner above the app
 * reads the same flag via `get_simulation_mode`.
 *
 * When the `simulation` Cargo feature is absent the toggle is disabled and
 * shows an honest message — synthetic data is not compiled into release builds.
 */

import { useEffect, useState } from "react";
import { getSimulationMode, setSimulationMode } from "../../lib/simulation";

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
  const [error, setError] = useState<string | null>(null);
  const [updating, setUpdating] = useState(false);

  useEffect(() => {
    if (controlledEnabled !== undefined) {
      // eslint-disable-next-line react-hooks/set-state-in-effect -- controlled mode syncs loading flag once; no cascading render loop
      setLoading(false);
      return;
    }
    let cancelled = false;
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
    } catch (err) {
      setError(String(err));
    } finally {
      setUpdating(false);
    }
  };

  if (loading) {
    return <p className="text-xs text-zinc-400">Loading simulation mode…</p>;
  }

  return (
    <div className="rounded-lg border border-white/10 bg-white/[0.03] p-4">
      <div className="flex items-center justify-between gap-4">
        <div>
          <h3 className="text-sm font-semibold text-zinc-100">Simulation mode</h3>
          <p className="mt-1 max-w-md text-xs leading-relaxed text-zinc-400">
            Use synthetic data from declarative JSON fixtures (spec Section 26) for
            testing and demos. When enabled a persistent banner appears and all
            metrics come from <code className="rounded bg-white/10 px-1">MockProvider</code>.
            Not available in release builds without the <code className="rounded bg-white/10 px-1">simulation</code> feature flag.
          </p>
        </div>
        <label className="inline-flex cursor-pointer items-center gap-2">
          <input
            type="checkbox"
            role="switch"
            aria-checked={enabled}
            aria-label="Simulation mode"
            checked={enabled}
            onChange={onToggle}
            disabled={updating}
            className="h-5 w-10 appearance-none rounded-full bg-zinc-700 p-0.5 transition-colors checked:bg-amber-400 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-sky-500 disabled:opacity-50"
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
        <p className="mt-3 text-xs font-medium text-amber-300">
          SIMULATION MODE — data is synthetic (persistent banner above).
        </p>
      ) : null}
    </div>
  );
}

export default SimulationToggle;
