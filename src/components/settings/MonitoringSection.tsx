/**
 * MonitoringSection — Settings → Monitoring (spec Section 23).
 *
 * Controls snapped to MEMORY_INTERVALS_MS / PROCESS_INTERVALS_MS tiers and
 * history retention clamped to the Tier-1..Tier-3 span. Validation at the
 * trust boundary: selects constrain to allowed tiers, number input clamps.
 */

import type { Settings } from "../../lib/settings";
import {
  MEMORY_INTERVALS_MS,
  PROCESS_INTERVALS_MS,
  HISTORY_RETENTION_SECS_OPTIONS,
  formatMemoryInterval,
  formatProcessInterval,
  formatRetention,
} from "../../lib/settings";

type Props = {
  settings: Settings;
  onPatch: (patch: Partial<Settings>) => void;
  disabled?: boolean;
};

export function MonitoringSection({ settings, onPatch, disabled }: Props) {
  return (
    <section
      aria-labelledby="monitoring-heading"
      className="relative overflow-hidden rounded-xl border border-white/10 bg-white/[0.04] px-5 py-4 backdrop-blur-xl shadow-[0_4px_24px_rgba(0,0,0,0.25),inset_0_1px_0_rgba(255,255,255,0.06)]"
    >
      <div aria-hidden className="pointer-events-none absolute inset-0 rounded-xl bg-gradient-to-b from-white/[0.07] to-transparent" />
      <div className="relative">
        <h3 id="monitoring-heading" className="text-sm font-semibold tracking-tight text-zinc-100">
          Monitoring
        </h3>
        <p className="mt-1 text-xs leading-relaxed text-zinc-400">
          Poll cadence and history window. Intervals snap to the nearest supported tier on save.
        </p>

        <div className="mt-4 grid gap-4 sm:grid-cols-2">
          <div>
            <label htmlFor="memory-interval-select" className="block text-sm font-medium text-zinc-200">
              Memory poll interval
            </label>
            <p className="mt-0.5 text-xs text-zinc-500">Tiered sampler — memory tier.</p>
            <select
              id="memory-interval-select"
              value={String(settings.memoryPollIntervalMs)}
              disabled={disabled}
              onChange={(e) => onPatch({ memoryPollIntervalMs: Number(e.target.value) })}
              className="mt-2 w-full rounded-lg border border-white/10 bg-white/[0.06] px-3 py-2 text-sm text-zinc-100 backdrop-blur focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-sky-500 disabled:opacity-50"
            >
              {MEMORY_INTERVALS_MS.map((ms) => (
                <option key={ms} value={String(ms)} className="bg-zinc-900 text-zinc-100">
                  {formatMemoryInterval(ms)} {ms === 1000 ? "(default)" : ""}
                </option>
              ))}
            </select>
          </div>

          <div>
            <label htmlFor="process-interval-select" className="block text-sm font-medium text-zinc-200">
              Process poll interval
            </label>
            <p className="mt-0.5 text-xs text-zinc-500">Tiered sampler — process tier.</p>
            <select
              id="process-interval-select"
              value={String(settings.processPollIntervalMs)}
              disabled={disabled}
              onChange={(e) => onPatch({ processPollIntervalMs: Number(e.target.value) })}
              className="mt-2 w-full rounded-lg border border-white/10 bg-white/[0.06] px-3 py-2 text-sm text-zinc-100 backdrop-blur focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-sky-500 disabled:opacity-50"
            >
              {PROCESS_INTERVALS_MS.map((ms) => (
                <option key={ms} value={String(ms)} className="bg-zinc-900 text-zinc-100">
                  {formatProcessInterval(ms)} {ms === 3000 ? "(default)" : ""}
                </option>
              ))}
            </select>
          </div>

          <div className="sm:col-span-2">
            <label htmlFor="history-retention-select" className="block text-sm font-medium text-zinc-200">
              History retention
            </label>
            <p className="mt-0.5 text-xs text-zinc-500">How long samples stay on disk (Tier-3 cap 24h).</p>
            <select
              id="history-retention-select"
              value={String(settings.historyRetentionSecs)}
              disabled={disabled}
              onChange={(e) => onPatch({ historyRetentionSecs: Number(e.target.value) })}
              className="mt-2 w-full max-w-xs rounded-lg border border-white/10 bg-white/[0.06] px-3 py-2 text-sm text-zinc-100 backdrop-blur focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-sky-500 disabled:opacity-50"
            >
              {HISTORY_RETENTION_SECS_OPTIONS.map((secs) => (
                <option key={secs} value={String(secs)} className="bg-zinc-900 text-zinc-100">
                  {formatRetention(secs)} {secs === 86400 ? "(max, default)" : ""}
                </option>
              ))}
            </select>
          </div>
        </div>
      </div>
    </section>
  );
}

export default MonitoringSection;
