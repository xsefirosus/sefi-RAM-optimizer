import "./App.css";
import { useEffect, useState } from "react";
import { PressureLiveRegion } from "./components/a11y/PressureLiveRegion";
import { Dashboard } from "./components/dashboard/Dashboard";
import { DiagnosticsPage } from "./components/diagnostics/DiagnosticsPage";
import { PANEL_IDS, ViewTabs, type ViewKey } from "./components/nav/ViewTabs";
import { SimulationBanner } from "./components/SimulationBanner";
import { SimulationToggle } from "./components/settings/SimulationToggle";
import { getSimulationMode } from "./lib/simulation";

function App() {
  // View state only (P6-T1): pure navigation, no polling, no subscriptions.
  // Each view subscribes through its own existing event-stream hooks and is
  // unmounted while inactive so hidden views cost nothing (spec §24 budget).
  const [view, setView] = useState<ViewKey>("dashboard");
  const [simulationEnabled, setSimulationEnabled] = useState(false);

  useEffect(() => {
    let cancelled = false;
    getSimulationMode()
      .then((flag) => {
        if (!cancelled) setSimulationEnabled(flag);
      })
      .catch(() => {
        if (!cancelled) setSimulationEnabled(false);
      });
    return () => {
      cancelled = true;
    };
  }, []);

  return (
    <div className="min-h-screen bg-[#0f0f10] text-zinc-100 selection:bg-sky-500/30">
      {/* P6-T6 simulation banner: persistent, visually unmistakable, feature-gated.
          When the `simulation` Cargo feature is absent the backend never reports
          true, so this never renders in release builds — synthetic data unreachable. */}
      <SimulationBanner enabled={simulationEnabled} />
      {/* Skip link — first focusable element for keyboard users (WCAG 2.4.1) */}
      <a
        href="#main-content"
        className="sr-only focus:not-sr-only focus:fixed focus:left-4 focus:top-4 focus:z-[100] focus:rounded-lg focus:bg-sky-500 focus:px-4 focus:py-2 focus:text-sm focus:font-semibold focus:text-white focus:outline-none focus:ring-2 focus:ring-white"
      >
        Skip to main content
      </a>
      {/* mica backdrop */}
      <div
        aria-hidden
        className="pointer-events-none fixed inset-0 bg-[radial-gradient(1200px_500px_at_20%_-10%,rgba(96,165,250,0.08),transparent),radial-gradient(900px_400px_at_90%_0%,rgba(167,139,250,0.06),transparent)]"
      />
      <div className="pointer-events-none fixed inset-0 bg-gradient-to-b from-white/[0.04] via-transparent to-transparent" aria-hidden />

      <header className="sticky top-0 z-10 border-b border-white/10 bg-[#18181b]/70 backdrop-blur-xl supports-[backdrop-filter]:bg-[#18181b]/55">
        <div className="mx-auto flex max-w-6xl items-center gap-3 px-6 py-3.5">
          <div className="flex h-8 w-8 items-center justify-center rounded-lg bg-sky-500 text-[13px] font-bold tracking-tight text-white shadow-[0_2px_10px_rgba(14,165,233,0.35)]">
            S
          </div>
          <div>
            <h1 className="text-sm font-semibold tracking-tight">SefiRAM Optimizer</h1>
            <p className="text-xs text-zinc-400">Live memory • Fluent</p>
          </div>
          <div className="ml-6">
            <ViewTabs active={view} onSelect={setView} />
          </div>
          <div className="ml-auto flex items-center gap-2">
            <span className="inline-flex items-center gap-1.5 rounded-full border border-emerald-500/20 bg-emerald-500/10 px-2.5 py-1 text-xs font-medium text-emerald-300">
              <span className="h-1.5 w-1.5 rounded-full bg-emerald-400 shadow-[0_0_8px_rgba(52,211,153,0.6)]" aria-hidden />
              Live
            </span>
          </div>
        </div>
      </header>

      {/* Global live region for memory pressure changes — always mounted so
           announcements happen from either tab (spec 28 aria-live polite) */}
      <PressureLiveRegion />
      <main id="main-content" className="relative mx-auto max-w-6xl px-6 py-6" tabIndex={-1}>
        {view === "dashboard" ? (
          <div
            id={PANEL_IDS.dashboard}
            role="tabpanel"
            aria-labelledby="tab-dashboard"
            tabIndex={0}
          >
            <Dashboard />
          </div>
        ) : view === "diagnostics" ? (
          <div
            id={PANEL_IDS.diagnostics}
            role="tabpanel"
            aria-labelledby="tab-diagnostics"
            tabIndex={0}
          >
            <DiagnosticsPage />
          </div>
        ) : (
          <div
            id={PANEL_IDS.settings}
            role="tabpanel"
            aria-labelledby="tab-settings"
            tabIndex={0}
            className="space-y-6"
          >
            <div>
              <h2 className="text-lg font-semibold tracking-tight">Settings</h2>
              <p className="mt-1 text-xs text-zinc-400">
                General, monitoring, smart optimization, notifications, and advanced options.
              </p>
            </div>
            <section aria-labelledby="advanced-heading" className="space-y-3">
              <h3 id="advanced-heading" className="text-sm font-semibold text-zinc-200">
                Advanced
              </h3>
              <SimulationToggle
                controlledEnabled={simulationEnabled}
                onEnabledChange={setSimulationEnabled}
              />
            </section>
          </div>
        )}
        <p className="mt-6 text-center text-xs text-zinc-400">
          Values update via Tauri event stream — no polling. Unavailable metrics show —.
        </p>
      </main>
    </div>
  );
}

export default App;
