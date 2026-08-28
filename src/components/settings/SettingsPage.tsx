/**
 * SettingsPage — full Settings surface per spec Section 23 (plan Step 2).
 *
 * Composed from GeneralSection + MonitoringSection + SmartOptimizationSection +
 * NotificationsSection + AdvancedSection, wired to existing get_settings /
 * set_settings Tauri commands and SharedSettings clamping. No new backend deps,
 * pure src/components/* .
 *
 * Seams under test (pre-agreed, contract-first at API seam):
 * 1. get_settings → initial Settings snapshot (schema-fixed camelCase).
 * 2. set_settings(incoming) → clamped Settings returned + persisted.
 * 3. Section controls → onPatch → set_settings wire (tier snaps / range clamps visible via backend echo).
 * 4. Loading / error / empty honesty states remain WCAG-pinnable.
 *
 * Minimization ladder: reuse Settings type from src/lib/settings.ts (rung 2),
 * reuse invoke from @tauri-apps/api (rung 5), native select/input (rung 4),
 * single patch helper (rung 6) before expanding.
 */

import { useCallback, useEffect, useRef, useState } from "react";
import { getSettings, setSettings } from "../../lib/settings";
import type { Settings } from "../../lib/settings";
import { AdvancedSection } from "./AdvancedSection";
import { ExclusionsManager } from "./ExclusionsManager";
import { GeneralSection } from "./GeneralSection";
import { MonitoringSection } from "./MonitoringSection";
import { NotificationsSection } from "./NotificationsSection";
import { SimulationToggle } from "./SimulationToggle";
import { SmartOptimizationSection } from "./SmartOptimizationSection";

export type SettingsPageProps = {
  simulationEnabled?: boolean;
  onSimulationEnabledChange?: (enabled: boolean) => void;
};

export function SettingsPage({ simulationEnabled, onSimulationEnabledChange }: SettingsPageProps) {
  const [settings, setSettingsState] = useState<Settings | null>(null);
  const [loading, setLoading] = useState(true);
  const [saving, setSaving] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [saveError, setSaveError] = useState<string | null>(null);
  const mountedRef = useRef(true);

  useEffect(() => {
    mountedRef.current = true;
    let cancelled = false;
    // eslint-disable-next-line react-hooks/set-state-in-effect -- initial fetch syncs loading flag once; no cascading loop
    setLoading(true);
    setError(null);
    getSettings()
      .then((snapshot) => {
        if (!cancelled && mountedRef.current) setSettingsState(snapshot);
      })
      .catch((err: unknown) => {
        if (!cancelled && mountedRef.current) setError(String(err));
      })
      .finally(() => {
        if (!cancelled && mountedRef.current) setLoading(false);
      });
    return () => {
      cancelled = true;
      mountedRef.current = false;
    };
  }, []);

  const handlePatch = useCallback(
    async (patch: Partial<Settings>) => {
      if (!settings) return;
      const next: Settings = { ...settings, ...patch };
      setSaving(true);
      setSaveError(null);
      try {
        const saved = await setSettings(next);
        if (mountedRef.current) setSettingsState(saved);
      } catch (err: unknown) {
        if (mountedRef.current) setSaveError(String(err));
      } finally {
        if (mountedRef.current) setSaving(false);
      }
    },
    [settings],
  );

  if (loading) {
    return (
      <div className="space-y-6" aria-busy="true" aria-live="polite">
        <div>
          <h2 className="text-lg font-semibold tracking-tight">Settings</h2>
          <p className="mt-1 text-xs text-zinc-400">Loading preferences…</p>
        </div>
        <div className="animate-pulse space-y-4">
          <div className="h-32 rounded-xl bg-white/[0.04]" />
          <div className="h-40 rounded-xl bg-white/[0.04]" />
          <div className="h-48 rounded-xl bg-white/[0.04]" />
        </div>
      </div>
    );
  }

  if (error) {
    return (
      <div className="space-y-6">
        <div>
          <h2 className="text-lg font-semibold tracking-tight">Settings</h2>
          <p className="mt-1 text-xs text-zinc-400">General, monitoring, smart optimization, notifications, and advanced.</p>
        </div>
        <div role="alert" className="rounded-xl border border-red-500/20 bg-red-500/10 px-4 py-3 text-sm text-red-300">
          Could not load settings: {error}
        </div>
        <button
          type="button"
          onClick={() => window.location.reload()}
          className="rounded-lg bg-sky-500 px-4 py-2 text-sm font-semibold text-white focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-sky-300"
        >
          Retry
        </button>
      </div>
    );
  }

  if (!settings) {
    return (
      <div className="space-y-6">
        <div>
          <h2 className="text-lg font-semibold tracking-tight">Settings</h2>
          <p className="mt-1 text-xs text-zinc-400">No settings available.</p>
        </div>
      </div>
    );
  }

  return (
    <div className="space-y-6">
      <div>
        <h2 className="text-lg font-semibold tracking-tight">Settings</h2>
        <p className="mt-1 text-xs leading-relaxed text-zinc-400">
          General, monitoring, smart optimization, notifications, and advanced options. Changes save
          immediately and are clamped to the validated ranges on the backend.
        </p>
      </div>

      {saveError ? (
        <div role="alert" className="rounded-lg border border-red-500/20 bg-red-500/10 px-4 py-3 text-sm text-red-300">
          Could not save settings: {saveError}
        </div>
      ) : null}

      <div aria-live="polite" aria-atomic="false" className="sr-only">
        {saving ? "Saving settings…" : "Settings ready"}
      </div>

      <div className="space-y-5">
        <GeneralSection settings={settings} onPatch={handlePatch} disabled={saving} />
        <MonitoringSection settings={settings} onPatch={handlePatch} disabled={saving} />
        <SmartOptimizationSection settings={settings} onPatch={handlePatch} disabled={saving} />
        <NotificationsSection settings={settings} onPatch={handlePatch} disabled={saving} />
        <ExclusionsManager />
        <AdvancedSection />
        {/* Simulation toggle preserved from Step 1 placeholder until Step 6 polishes it into AdvancedSection.
            Controlled props keep banner in sync when present; fallback to internal state when absent. */}
        <section aria-labelledby="simulation-inline-heading" className="space-y-3">
          <h3 id="simulation-inline-heading" className="text-sm font-semibold text-zinc-200">
            Advanced — Simulation
          </h3>
          <SimulationToggle
            controlledEnabled={simulationEnabled}
            onEnabledChange={onSimulationEnabledChange}
          />
        </section>
      </div>

      <p className="text-center text-xs text-zinc-500">Values are clamped and persisted — invalid inputs snap to the nearest valid tier.</p>
    </div>
  );
}

export default SettingsPage;
