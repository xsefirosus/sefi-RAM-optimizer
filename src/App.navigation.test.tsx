/**
 * App-shell navigation integration (plan P6-T1).
 *
 * Proves the full tab seam through the real <App/> export: the accessible
 * tablist switches between the Dashboard panel and the Diagnostics panel,
 * panels carry role=tabpanel with the ids the tabs declare, and only ONE
 * view is mounted at a time (the inactive view runs zero subscriptions —
 * no hidden-view polling cost). Tauri IPC and uPlot are stubbed; this test
 * pins navigation, not streaming.
 */

import { describe, expect, it, vi, beforeEach, afterEach } from "vitest";
import { cleanup, fireEvent, render, screen } from "@testing-library/react";

vi.mock("uplot", () => ({
  default: class FakeUPlotStub {
    setData() {}
    setSize() {}
    destroy() {}
  },
}));

// No Tauri runtime under jsdom: listen resolves to a noop unlisten, invoke
// rejects so every consumer takes its documented catch path.
vi.mock("@tauri-apps/api/event", () => ({
  listen: vi.fn(() => Promise.resolve(() => {})),
}));
vi.mock("@tauri-apps/api/core", () => ({
  invoke: vi.fn(() => Promise.reject(new Error("no ipc in tests"))),
}));

import App from "./App";

beforeEach(() => {
  vi.clearAllMocks();
});

afterEach(() => {
  cleanup();
});

describe("Dashboard/Diagnostics tab switch", () => {
  it("renders the tablist with Dashboard active inside its panel", () => {
    render(<App />);
    expect(screen.getByRole("tablist", { name: "Main views" })).toBeDefined();
    expect(screen.getByRole("tab", { name: "Dashboard" }).getAttribute("aria-selected")).toBe(
      "true",
    );
    const panel = document.getElementById("panel-dashboard");
    expect(panel?.getAttribute("role")).toBe("tabpanel");
    expect(screen.getByTestId("optimize-button")).toBeDefined();
  });

  it("switching to Diagnostics unmounts Dashboard and mounts the diagnostics panel", () => {
    render(<App />);
    fireEvent.click(screen.getByTestId("tab-diagnostics"));

    const diagPanel = document.getElementById("panel-diagnostics");
    expect(diagPanel?.getAttribute("role")).toBe("tabpanel");
    // Spec §24 sections are present…
    expect(screen.getByRole("heading", { name: "Physical Memory" })).toBeDefined();
    expect(screen.getByRole("heading", { name: "Pagefile" })).toBeDefined();
    // …and exactly one view owns the screen.
    expect(screen.queryByTestId("optimize-button")).toBeNull();
    expect(screen.getByRole("tab", { name: "Diagnostics" }).getAttribute("aria-selected")).toBe(
      "true",
    );
  });

  it("unavailable metrics on first paint show em-dash markers, not zeros", () => {
    render(<App />);
    fireEvent.click(screen.getByTestId("tab-diagnostics"));
    // No snapshot has arrived (listen is stubbed) — every metric must be
    // an honest unavailable marker; none may read as a fabricated value.
    const markers = screen.getAllByTestId("unavailable-metric");
    expect(markers.length).toBeGreaterThanOrEqual(13);
  });

  it("switching back restores the Dashboard view", () => {
    render(<App />);
    fireEvent.click(screen.getByTestId("tab-diagnostics"));
    fireEvent.click(screen.getByTestId("tab-dashboard"));
    expect(screen.getByTestId("optimize-button")).toBeDefined();
    expect(document.getElementById("panel-diagnostics")).toBeNull();
  });
});
