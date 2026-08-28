/**
 * NotificationsSection — Settings → Notifications (spec Section 23).
 *
 * Per-type enable toggles: notifyHighPressure, notifyCriticalPressure,
 * notifyAbnormalGrowth, notifyOptimizationDone. Wired to get_settings / set_settings.
 */

import type { Settings } from "../../lib/settings";

type Props = {
  settings: Settings;
  onPatch: (patch: Partial<Settings>) => void;
  disabled?: boolean;
};

const ROWS: Array<{
  key: keyof Pick<Settings, "notifyHighPressure" | "notifyCriticalPressure" | "notifyAbnormalGrowth" | "notifyOptimizationDone">;
  label: string;
  description: string;
}> = [
  {
    key: "notifyHighPressure",
    label: "High pressure",
    description: "When memory pressure is high for sustained window.",
  },
  {
    key: "notifyCriticalPressure",
    label: "Critical pressure",
    description: "When available memory is critically low.",
  },
  {
    key: "notifyAbnormalGrowth",
    label: "Abnormal growth",
    description: "Potential abnormal growth detected per process (R²-gated).",
  },
  {
    key: "notifyOptimizationDone",
    label: "Optimization completed",
    description: "Receipt after every successful optimization pass.",
  },
];

export function NotificationsSection({ settings, onPatch, disabled }: Props) {
  return (
    <section
      aria-labelledby="notifications-heading"
      className="relative overflow-hidden rounded-xl border border-white/10 bg-white/[0.04] px-5 py-4 backdrop-blur-xl shadow-[0_4px_24px_rgba(0,0,0,0.25),inset_0_1px_0_rgba(255,255,255,0.06)]"
    >
      <div aria-hidden className="pointer-events-none absolute inset-0 rounded-xl bg-gradient-to-b from-white/[0.07] to-transparent" />
      <div className="relative">
        <h3 id="notifications-heading" className="text-sm font-semibold tracking-tight text-zinc-100">
          Notifications
        </h3>
        <p className="mt-1 text-xs leading-relaxed text-zinc-400">
          Choose which system events may show a notification. Types respect their per-type cooldowns.
        </p>

        <div className="mt-4 space-y-3">
          {ROWS.map((row) => (
            <label
              key={row.key}
              className="flex cursor-pointer items-center justify-between gap-4 rounded-lg border border-white/10 bg-white/[0.02] px-4 py-3 transition hover:bg-white/[0.04] has-[input:focus-visible]:outline has-[input:focus-visible]:outline-2 has-[input:focus-visible]:outline-sky-400 has-[input:focus-visible]:outline-offset-2"
            >
              <span>
                <span className="block text-sm font-medium text-zinc-100">{row.label}</span>
                <span className="mt-0.5 block text-xs text-zinc-400">{row.description}</span>
              </span>
              <input
                type="checkbox"
                role="switch"
                aria-checked={settings[row.key]}
                aria-label={row.label}
                checked={settings[row.key]}
                disabled={disabled}
                onChange={(e) => onPatch({ [row.key]: e.target.checked } as Partial<Settings>)}
                className="h-5 w-10 shrink-0 appearance-none rounded-full bg-zinc-700 p-0.5 transition-colors checked:bg-sky-500 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-sky-500 disabled:opacity-50"
              />
            </label>
          ))}
        </div>
      </div>
    </section>
  );
}

export default NotificationsSection;
