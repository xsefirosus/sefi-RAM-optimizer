/**
 * SettingsPage tests — Step 2 (spec Section 23).
 *
 * Seams under test (pre-agreed, contract-first):
 * 1. get_settings → initial snapshot (camelCase Settings wire)
 * 2. set_settings(incoming) → clamped echo persisted via mock
 * 3. Section controls map to set_settings with correct tier snaps / clamps
 * 4. Loading / error / placeholder honesty and WCAG roles
 */

import { describe, expect, it, vi, beforeEach, afterEach } from "vitest";
import { cleanup, render, screen, waitFor, fireEvent } from "@testing-library/react";

const h = vi.hoisted(() => ({
  invoke: vi.fn(),
}));

vi.mock("@tauri-apps/api/core", () => ({ invoke: h.invoke }));
vi.mock("@tauri-apps/api/event", () => ({ listen: vi.fn(() => Promise.resolve(() => {})) }));

import { SettingsPage } from "./SettingsPage";
import { GeneralSection } from "./GeneralSection";
import { MonitoringSection } from "./MonitoringSection";
import { SmartOptimizationSection } from "./SmartOptimizationSection";
import { NotificationsSection } from "./NotificationsSection";
import { AdvancedSection } from "./AdvancedSection";
import { snapToNearest, clampRange, MEMORY_INTERVALS_MS, PROCESS_INTERVALS_MS } from "../../lib/settings";
import type { Settings } from "../../lib/settings";

function defaultSettings(): Settings {
  return {
    startWithWindows: false,
    minimizeToTray: true,
    theme: "system",
    memoryPollIntervalMs: 1000,
    processPollIntervalMs: 3000,
    historyRetentionSecs: 86400,
    smartEnabled: false,
    minIdleDurationSecs: 30,
    minMemoryThresholdMb: 50,
    cooldownSecs: 600,
    notifyHighPressure: true,
    notifyCriticalPressure: true,
    notifyAbnormalGrowth: true,
    notifyOptimizationDone: true,
    simulationMode: false,
  };
}

beforeEach(() => {
  h.invoke.mockReset();
  // Default mock: get_settings resolves, set_settings echoes incoming, simulation stubs, exclusions stubs
  h.invoke.mockImplementation((cmd: string, args?: unknown) => {
    if (cmd === "get_settings") return Promise.resolve(defaultSettings());
    if (cmd === "set_settings") {
      const incoming = (args as { incoming: Settings }).incoming;
      return Promise.resolve(incoming);
    }
    if (cmd === "get_simulation_mode") return Promise.resolve(false);
    if (cmd === "set_simulation_mode") return Promise.resolve((args as { enabled: boolean }).enabled);
    if (cmd === "get_simulation_scenarios") return Promise.resolve(["normal_16gb", "critical_8gb"]);
    if (cmd === "get_exclusions") return Promise.resolve([]);
    if (cmd === "set_exclusion") {
      const { path, mode } = args as { path: string; mode: string };
      return Promise.resolve({ path: path.trim(), mode, foldedKey: path.trim().toLowerCase() });
    }
    if (cmd === "remove_exclusion") return Promise.resolve(true);
    return Promise.reject(new Error(`unexpected invoke ${cmd}`));
  });
});

afterEach(() => cleanup());

describe("SettingsPage — seams", () => {
  it("shows loading then renders all five sections", async () => {
    render(<SettingsPage />);
    expect(screen.getByText(/Loading preferences/i)).toBeDefined();
    await waitFor(() => expect(screen.getByRole("heading", { name: "General" })).toBeDefined());
    expect(screen.getByRole("heading", { name: "Monitoring" })).toBeDefined();
    expect(screen.getByRole("heading", { name: "Smart Optimization" })).toBeDefined();
    expect(screen.getByRole("heading", { name: "Notifications" })).toBeDefined();
    expect(screen.getByRole("heading", { name: "Advanced" })).toBeDefined();
  });

  it("General toggles call set_settings with the flipped boolean", async () => {
    render(<SettingsPage />);
    await waitFor(() => expect(screen.getByLabelText("Start with Windows")).toBeDefined());
    const toggle = screen.getByLabelText("Start with Windows") as HTMLInputElement;
    expect(toggle.checked).toBe(false);
    fireEvent.click(toggle);
    await waitFor(() => expect(h.invoke).toHaveBeenCalledWith("set_settings", expect.objectContaining({ incoming: expect.objectContaining({ startWithWindows: true }) })));
  });

  it("General theme select calls set_settings with chosen theme", async () => {
    render(<SettingsPage />);
    await waitFor(() => expect(screen.getByLabelText("Theme")).toBeDefined());
    const select = screen.getByLabelText("Theme") as HTMLSelectElement;
    fireEvent.change(select, { target: { value: "dark" } });
    await waitFor(() => expect(h.invoke).toHaveBeenCalledWith("set_settings", expect.objectContaining({ incoming: expect.objectContaining({ theme: "dark" }) })));
  });

  it("Monitoring memory interval select snaps to allowed tier", async () => {
    render(<SettingsPage />);
    await waitFor(() => expect(screen.getByLabelText("Memory poll interval")).toBeDefined());
    const sel = screen.getByLabelText("Memory poll interval") as HTMLSelectElement;
    expect(sel.value).toBe("1000");
    fireEvent.change(sel, { target: { value: "500" } });
    await waitFor(() => expect(h.invoke).toHaveBeenCalledWith("set_settings", expect.objectContaining({ incoming: expect.objectContaining({ memoryPollIntervalMs: 500 }) })));
  });

  it("Monitoring process interval select snaps to allowed tier", async () => {
    render(<SettingsPage />);
    await waitFor(() => expect(screen.getByLabelText("Process poll interval")).toBeDefined());
    const sel = screen.getByLabelText("Process poll interval") as HTMLSelectElement;
    fireEvent.change(sel, { target: { value: "5000" } });
    await waitFor(() => expect(h.invoke).toHaveBeenCalledWith("set_settings", expect.objectContaining({ incoming: expect.objectContaining({ processPollIntervalMs: 5000 }) })));
  });

  it("Monitoring history retention select updates retention", async () => {
    render(<SettingsPage />);
    await waitFor(() => expect(screen.getByLabelText("History retention")).toBeDefined());
    const sel = screen.getByLabelText("History retention") as HTMLSelectElement;
    fireEvent.change(sel, { target: { value: "3600" } });
    await waitFor(() => expect(h.invoke).toHaveBeenCalledWith("set_settings", expect.objectContaining({ incoming: expect.objectContaining({ historyRetentionSecs: 3600 }) })));
  });

  it("Smart Optimization enable toggle calls set_settings", async () => {
    render(<SettingsPage />);
    await waitFor(() => expect(screen.getByLabelText("Enable Smart Optimization")).toBeDefined());
    const t = screen.getByLabelText("Enable Smart Optimization") as HTMLInputElement;
    expect(t.checked).toBe(false);
    fireEvent.click(t);
    await waitFor(() => expect(h.invoke).toHaveBeenCalledWith("set_settings", expect.objectContaining({ incoming: expect.objectContaining({ smartEnabled: true }) })));
  });

  it("Smart minIdle numeric input updates minIdleDurationSecs", async () => {
    render(<SettingsPage />);
    await waitFor(() => expect(screen.getByLabelText("Min idle (secs)")).toBeDefined());
    const inp = screen.getByLabelText("Min idle (secs)") as HTMLInputElement;
    fireEvent.change(inp, { target: { value: "120" } });
    await waitFor(() => expect(h.invoke).toHaveBeenCalledWith("set_settings", expect.objectContaining({ incoming: expect.objectContaining({ minIdleDurationSecs: 120 }) })));
  });

  it("Notifications high pressure toggle calls set_settings", async () => {
    render(<SettingsPage />);
    await waitFor(() => expect(screen.getByLabelText("High pressure")).toBeDefined());
    const t = screen.getByLabelText("High pressure") as HTMLInputElement;
    expect(t.checked).toBe(true);
    fireEvent.click(t);
    await waitFor(() => expect(h.invoke).toHaveBeenCalledWith("set_settings", expect.objectContaining({ incoming: expect.objectContaining({ notifyHighPressure: false }) })));
  });

  it("Advanced placeholder renders export diagnostics button disabled", async () => {
    render(<SettingsPage />);
    await waitFor(() => expect(screen.getByRole("heading", { name: "Advanced" })).toBeDefined());
    const btn = screen.getByTestId("export-diagnostics-button");
    expect(btn).toBeDefined();
    expect(btn.hasAttribute("disabled")).toBe(true);
    expect(btn.textContent).toMatch(/Export diagnostics/i);
  });

  it("shows error alert when get_settings fails", async () => {
    h.invoke.mockImplementation((cmd: string) => {
      if (cmd === "get_settings") return Promise.reject(new Error("ipc down"));
      return Promise.resolve(defaultSettings());
    });
    render(<SettingsPage />);
    await waitFor(() => expect(screen.getByRole("alert")).toBeDefined());
    expect(screen.getByRole("alert").textContent).toMatch(/Could not load settings/i);
  });

  it("sections have accessible headings and inputs have labels", async () => {
    render(<SettingsPage />);
    await waitFor(() => expect(screen.getByRole("heading", { name: "General" })).toBeDefined());
    // Every switch has an accessible label
    const switches = screen.getAllByRole("switch");
    expect(switches.length).toBeGreaterThanOrEqual(6);
    for (const s of switches) {
      const label = s.getAttribute("aria-label") ?? s.getAttribute("aria-labelledby") ?? s.textContent;
      expect(label).toBeTruthy();
    }
  });
});

describe("Section units — shallow", () => {
  it("GeneralSection renders three controls with correct aria", () => {
    const settings = defaultSettings();
    const onPatch = vi.fn();
    render(<GeneralSection settings={settings} onPatch={onPatch} />);
    expect(screen.getByLabelText("Start with Windows")).toBeDefined();
    expect(screen.getByLabelText("Minimize to tray")).toBeDefined();
    expect(screen.getByLabelText("Theme")).toBeDefined();
  });

  it("MonitoringSection renders three selects", () => {
    const settings = defaultSettings();
    render(<MonitoringSection settings={settings} onPatch={vi.fn()} />);
    expect(screen.getByLabelText("Memory poll interval")).toBeDefined();
    expect(screen.getByLabelText("Process poll interval")).toBeDefined();
    expect(screen.getByLabelText("History retention")).toBeDefined();
  });

  it("SmartOptimizationSection renders idle/memory/cooldown inputs", () => {
    const settings = defaultSettings();
    render(<SmartOptimizationSection settings={settings} onPatch={vi.fn()} />);
    expect(screen.getByLabelText("Min idle (secs)")).toBeDefined();
    expect(screen.getByLabelText("Min memory (MB)")).toBeDefined();
    expect(screen.getByLabelText("Cooldown (secs)")).toBeDefined();
  });

  it("NotificationsSection renders four toggles", () => {
    const settings = defaultSettings();
    render(<NotificationsSection settings={settings} onPatch={vi.fn()} />);
    expect(screen.getByLabelText("High pressure")).toBeDefined();
    expect(screen.getByLabelText("Critical pressure")).toBeDefined();
    expect(screen.getByLabelText("Abnormal growth")).toBeDefined();
    expect(screen.getByLabelText("Optimization completed")).toBeDefined();
  });

  it("AdvancedSection renders placeholder heading and disabled button", () => {
    render(<AdvancedSection />);
    expect(screen.getByRole("heading", { name: "Advanced" })).toBeDefined();
    expect(screen.getByTestId("export-diagnostics-button")).toBeDefined();
    expect((screen.getByTestId("export-diagnostics-button") as HTMLButtonElement).disabled).toBe(true);
  });
});

describe("settings lib — pure seam", () => {
  it("snapToNearest picks nearest tier, ties go down", () => {
    expect(snapToNearest(750, MEMORY_INTERVALS_MS)).toBe(500);
    expect(snapToNearest(4000, PROCESS_INTERVALS_MS)).toBe(3000);
    expect(snapToNearest(700, MEMORY_INTERVALS_MS)).toBe(500);
    expect(snapToNearest(9000, PROCESS_INTERVALS_MS)).toBe(10000);
    expect(snapToNearest(500, MEMORY_INTERVALS_MS)).toBe(500);
  });

  it("clampRange inclusive", () => {
    expect(clampRange(10, 300, 86400)).toBe(300);
    expect(clampRange(999999, 0, 600)).toBe(600);
    expect(clampRange(50, 1, 1024)).toBe(50);
  });
});
