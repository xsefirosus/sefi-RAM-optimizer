/**
 * GeneralSection — Settings → General (spec Section 23).
 *
 * Controls: startWithWindows, minimizeToTray, theme.
 * Validation: checkboxes boolean, theme select limited to THEME_OPTIONS.
 * No new backend deps — wires via SettingsPage onPatch → set_settings.
 */

import type { Settings, ThemeSetting } from "../../lib/settings";
import { THEME_OPTIONS } from "../../lib/settings";

type Props = {
  settings: Settings;
  onPatch: (patch: Partial<Settings>) => void;
  disabled?: boolean;
};

export function GeneralSection({ settings, onPatch, disabled }: Props) {
  return (
    <section
      aria-labelledby="general-heading"
      className="relative overflow-hidden rounded-xl border border-white/10 bg-white/[0.04] px-5 py-4 backdrop-blur-xl shadow-[0_4px_24px_rgba(0,0,0,0.25),inset_0_1px_0_rgba(255,255,255,0.06)]"
    >
      <div aria-hidden className="pointer-events-none absolute inset-0 rounded-xl bg-gradient-to-b from-white/[0.07] to-transparent" />
      <div className="relative">
        <h3 id="general-heading" className="text-sm font-semibold tracking-tight text-zinc-100">
          General
        </h3>
        <p className="mt-1 text-xs leading-relaxed text-zinc-400">Startup and appearance.</p>

        <div className="mt-4 space-y-4">
          <label className="flex cursor-pointer items-start justify-between gap-4 rounded-lg border border-white/10 bg-white/[0.02] px-4 py-3 transition hover:bg-white/[0.04] has-[input:focus-visible]:outline has-[input:focus-visible]:outline-2 has-[input:focus-visible]:outline-sky-400 has-[input:focus-visible]:outline-offset-2">
            <span>
              <span className="block text-sm font-medium text-zinc-100">Start with Windows</span>
              <span className="mt-0.5 block max-w-sm text-xs leading-relaxed text-zinc-400">
                Launch SefiRAM when Windows starts (writes HKCU run key when enabled).
              </span>
            </span>
            <input
              type="checkbox"
              role="switch"
              aria-checked={settings.startWithWindows}
              aria-label="Start with Windows"
              checked={settings.startWithWindows}
              disabled={disabled}
              onChange={(e) => onPatch({ startWithWindows: e.target.checked })}
              className="mt-0.5 h-5 w-10 shrink-0 appearance-none rounded-full bg-zinc-700 p-0.5 transition-colors checked:bg-sky-500 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-sky-500 disabled:opacity-50"
            />
          </label>

          <label className="flex cursor-pointer items-start justify-between gap-4 rounded-lg border border-white/10 bg-white/[0.02] px-4 py-3 transition hover:bg-white/[0.04] has-[input:focus-visible]:outline has-[input:focus-visible]:outline-2 has-[input:focus-visible]:outline-sky-400 has-[input:focus-visible]:outline-offset-2">
            <span>
              <span className="block text-sm font-medium text-zinc-100">Minimize to tray</span>
              <span className="mt-0.5 block max-w-sm text-xs leading-relaxed text-zinc-400">
                Keep running in the tray when the window is closed.
              </span>
            </span>
            <input
              type="checkbox"
              role="switch"
              aria-checked={settings.minimizeToTray}
              aria-label="Minimize to tray"
              checked={settings.minimizeToTray}
              disabled={disabled}
              onChange={(e) => onPatch({ minimizeToTray: e.target.checked })}
              className="mt-0.5 h-5 w-10 shrink-0 appearance-none rounded-full bg-zinc-700 p-0.5 transition-colors checked:bg-sky-500 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-sky-500 disabled:opacity-50"
            />
          </label>

          <div>
            <label htmlFor="theme-select" className="block text-sm font-medium text-zinc-200">
              Theme
            </label>
            <p className="mt-1 text-xs text-zinc-400">Follow system, or force dark / light.</p>
            <select
              id="theme-select"
              value={settings.theme}
              disabled={disabled}
              onChange={(e) => onPatch({ theme: e.target.value as ThemeSetting })}
              className="mt-2 w-full max-w-xs rounded-lg border border-white/10 bg-white/[0.06] px-3 py-2 text-sm text-zinc-100 backdrop-blur focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-sky-500 disabled:opacity-50"
            >
              {THEME_OPTIONS.map((opt) => (
                <option key={opt} value={opt} className="bg-zinc-900 text-zinc-100">
                  {opt === "system" ? "System" : opt === "dark" ? "Dark" : "Light"}
                </option>
              ))}
            </select>
          </div>
        </div>
      </div>
    </section>
  );
}

export default GeneralSection;
