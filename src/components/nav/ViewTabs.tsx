/**
 * Accessible Dashboard/Diagnostics switch (plan P6-T1, spec Section 24).
 *
 * WAI-ARIA tabs pattern with automatic activation: roving tabindex across
 * the two tabs, ArrowLeft/ArrowRight cycle (wrapping), Home/End jump, and
 * selection follows focus so one keystroke both navigates and switches.
 * Panels are rendered by the shell (App.tsx) under the ids declared in
 * aria-controls here.
 *
 * This is pure navigation state — it starts NO subscriptions and NO
 * polling of any kind; views own their existing event-stream hooks.
 */

import { useRef } from "react";

export type ViewKey = "dashboard" | "diagnostics" | "settings";

const TABS: readonly { key: ViewKey; label: string }[] = [
  { key: "dashboard", label: "Dashboard" },
  { key: "diagnostics", label: "Diagnostics" },
  { key: "settings", label: "Settings" },
] as const;

/** DOM ids of the panels App renders for each view. */
export const PANEL_IDS: Record<ViewKey, string> = {
  dashboard: "panel-dashboard",
  diagnostics: "panel-diagnostics",
  settings: "panel-settings",
} as const;

type Props = {
  active: ViewKey;
  onSelect: (key: ViewKey) => void;
};

export function ViewTabs({ active, onSelect }: Props) {
  const refs = useRef<Partial<Record<ViewKey, HTMLButtonElement | null>>>({});

  function move(from: ViewKey, delta: number | "start" | "end") {
    const keys = TABS.map((t) => t.key);
    const idx = keys.indexOf(from);
    const next =
      delta === "start"
        ? 0
        : delta === "end"
          ? keys.length - 1
          : (idx + delta + keys.length) % keys.length;
    const key = keys[next];
    if (!key) return;
    onSelect(key);
    refs.current[key]?.focus();
  }

  function onKeyDown(event: React.KeyboardEvent, key: ViewKey) {
    switch (event.key) {
      case "ArrowRight":
        event.preventDefault();
        move(key, +1);
        break;
      case "ArrowLeft":
        event.preventDefault();
        move(key, -1);
        break;
      case "Home":
        event.preventDefault();
        move(key, "start");
        break;
      case "End":
        event.preventDefault();
        move(key, "end");
        break;
    }
  }

  return (
    <div
      role="tablist"
      aria-label="Main views"
      className="inline-flex items-center gap-1 rounded-lg border border-white/10 bg-white/[0.06] p-1"
    >
      {TABS.map(({ key, label }) => {
        const selected = key === active;
        return (
          <button
            key={key}
            ref={(el) => {
              refs.current[key] = el;
            }}
            type="button"
            role="tab"
            id={`tab-${key}`}
            aria-selected={selected}
            aria-controls={PANEL_IDS[key]}
            tabIndex={selected ? 0 : -1}
            onClick={() => onSelect(key)}
            onKeyDown={(e) => onKeyDown(e, key)}
            data-testid={`tab-${key}`}
            className={
              selected
                ? "rounded-md bg-sky-500 px-3 py-1 text-xs font-semibold text-zinc-950 shadow-[0_2px_10px_rgba(14,165,233,0.35)] transition focus-visible:outline focus-visible:outline-2 focus-visible:outline-sky-300"
                : "rounded-md px-3 py-1 text-xs font-medium text-zinc-300 transition hover:bg-white/5 focus-visible:outline focus-visible:outline-2 focus-visible:outline-sky-300"
            }
          >
            {label}
          </button>
        );
      })}
    </div>
  );
}
