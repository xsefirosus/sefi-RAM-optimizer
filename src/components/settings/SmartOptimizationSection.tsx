/**
 * SmartOptimizationSection — Settings → Smart Optimization (spec Section 23).
 *
 * Controls: smartEnabled, minIdleDurationSecs (0..600), minMemoryThresholdMb (1..1024),
 * cooldownSecs (60..3600). Validates with min/max at the boundary and shows the
 * clamped value after the backend round-trip.
 */

import type { Settings } from "../../lib/settings";
import {
  SMART_COOLDOWN_MAX_SECS,
  SMART_COOLDOWN_MIN_SECS,
  SMART_MEMORY_THRESHOLD_MAX_MB,
  SMART_MEMORY_THRESHOLD_MIN_MB,
  SMART_MIN_IDLE_MAX_SECS,
  SMART_MIN_IDLE_MIN_SECS,
} from "../../lib/settings";

type Props = {
  settings: Settings;
  onPatch: (patch: Partial<Settings>) => void;
  disabled?: boolean;
};

export function SmartOptimizationSection({ settings, onPatch, disabled }: Props) {
  return (
    <section
      aria-labelledby="smart-heading"
      className="relative overflow-hidden rounded-xl border border-white/10 bg-white/[0.04] px-5 py-4 backdrop-blur-xl shadow-[0_4px_24px_rgba(0,0,0,0.25),inset_0_1px_0_rgba(255,255,255,0.06)]"
    >
      <div aria-hidden className="pointer-events-none absolute inset-0 rounded-xl bg-gradient-to-b from-white/[0.07] to-transparent" />
      <div className="relative">
        <h3 id="smart-heading" className="text-sm font-semibold tracking-tight text-zinc-100">
          Smart Optimization
        </h3>
        <p className="mt-1 text-xs leading-relaxed text-zinc-300">
          Automatic trimming when sustained pressure is detected. All thresholds clamp to
          the ranges validated against engine tuning.
        </p>

        <div className="mt-4 space-y-4">
          <label className="flex cursor-pointer items-center justify-between gap-4 rounded-lg border border-white/10 bg-white/[0.02] px-4 py-3 transition hover:bg-white/[0.04] has-[input:focus-visible]:outline has-[input:focus-visible]:outline-2 has-[input:focus-visible]:outline-sky-400 has-[input:focus-visible]:outline-offset-2">
            <span>
              <span className="block text-sm font-medium text-zinc-100">Enable Smart Optimization</span>
              <span className="mt-0.5 block text-xs text-zinc-300">Run automatically when pressure stays high.</span>
            </span>
            <input
              type="checkbox"
              role="switch"
              aria-checked={settings.smartEnabled}
              aria-label="Enable Smart Optimization"
              checked={settings.smartEnabled}
              disabled={disabled}
              onChange={(e) => onPatch({ smartEnabled: e.target.checked })}
              className="h-5 w-10 shrink-0 appearance-none rounded-full bg-zinc-700 p-0.5 transition-colors checked:bg-sky-500 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-sky-500 disabled:opacity-50"
            />
          </label>

          <div className="grid gap-4 sm:grid-cols-3">
            <div>
              <label htmlFor="min-idle-input" className="block text-xs font-medium text-zinc-200">
                Min idle (secs)
              </label>
              <input
                id="min-idle-input"
                type="number"
                inputMode="numeric"
                min={SMART_MIN_IDLE_MIN_SECS}
                max={SMART_MIN_IDLE_MAX_SECS}
                step={1}
                value={settings.minIdleDurationSecs}
                disabled={disabled}
                onChange={(e) => {
                  const raw = Number(e.target.value);
                  if (Number.isFinite(raw)) onPatch({ minIdleDurationSecs: Math.round(raw) });
                }}
                className="mt-1.5 w-full rounded-lg border border-white/10 bg-white/[0.06] px-3 py-2 text-sm tabular-nums text-zinc-100 placeholder:text-zinc-500 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-sky-500 disabled:opacity-50"
              />
              <p className="mt-1 text-[11px] text-zinc-300">
                {SMART_MIN_IDLE_MIN_SECS}–{SMART_MIN_IDLE_MAX_SECS}s
              </p>
            </div>

            <div>
              <label htmlFor="min-memory-input" className="block text-xs font-medium text-zinc-200">
                Min memory (MB)
              </label>
              <input
                id="min-memory-input"
                type="number"
                inputMode="numeric"
                min={SMART_MEMORY_THRESHOLD_MIN_MB}
                max={SMART_MEMORY_THRESHOLD_MAX_MB}
                step={1}
                value={settings.minMemoryThresholdMb}
                disabled={disabled}
                onChange={(e) => {
                  const raw = Number(e.target.value);
                  if (Number.isFinite(raw)) onPatch({ minMemoryThresholdMb: Math.round(raw) });
                }}
                className="mt-1.5 w-full rounded-lg border border-white/10 bg-white/[0.06] px-3 py-2 text-sm tabular-nums text-zinc-100 placeholder:text-zinc-500 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-sky-500 disabled:opacity-50"
              />
              <p className="mt-1 text-[11px] text-zinc-300">
                {SMART_MEMORY_THRESHOLD_MIN_MB}–{SMART_MEMORY_THRESHOLD_MAX_MB} MB
              </p>
            </div>

            <div>
              <label htmlFor="cooldown-input" className="block text-xs font-medium text-zinc-200">
                Cooldown (secs)
              </label>
              <input
                id="cooldown-input"
                type="number"
                inputMode="numeric"
                min={SMART_COOLDOWN_MIN_SECS}
                max={SMART_COOLDOWN_MAX_SECS}
                step={1}
                value={settings.cooldownSecs}
                disabled={disabled}
                onChange={(e) => {
                  const raw = Number(e.target.value);
                  if (Number.isFinite(raw)) onPatch({ cooldownSecs: Math.round(raw) });
                }}
                className="mt-1.5 w-full rounded-lg border border-white/10 bg-white/[0.06] px-3 py-2 text-sm tabular-nums text-zinc-100 placeholder:text-zinc-500 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-sky-500 disabled:opacity-50"
              />
              <p className="mt-1 text-[11px] text-zinc-300">
                {SMART_COOLDOWN_MIN_SECS}–{SMART_COOLDOWN_MAX_SECS}s
              </p>
            </div>
          </div>
        </div>
      </div>
    </section>
  );
}

export default SmartOptimizationSection;
