/**
 * ViewTabs accessibility contract tests (plan P6-T1, spec Section 24 nav).
 *
 * Pinned here (WAI-ARIA tabs pattern):
 * 1. role=tablist with two role=tab children; the active tab owns
 *    aria-selected=true and roving tabindex 0, the inactive one -1.
 * 2. Click activates onSelect; arrow keys move BOTH selection and focus
 *    (automatic activation), Home/End jump to the ends.
 * 3. Tabs declare aria-controls so panels can be associated by id.
 */

import { describe, expect, it, afterEach } from "vitest";
import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { useState } from "react";

import { ViewTabs, type ViewKey } from "./ViewTabs";

afterEach(() => {
  cleanup();
});

/** Controlled harness mirroring how App.tsx consumes the component. */
function Harness() {
  const [view, setView] = useState<ViewKey>("dashboard");
  return <ViewTabs active={view} onSelect={setView} />;
}

describe("tablist semantics", () => {
  it("renders three tabs with Dashboard selected by default and roving tabindex", () => {
    render(<Harness />);
    const list = screen.getByRole("tablist");
    expect(list).toBeDefined();

    const dash = screen.getByRole("tab", { name: "Dashboard" });
    const diag = screen.getByRole("tab", { name: "Diagnostics" });
    const settings = screen.getByRole("tab", { name: "Settings" });
    expect(dash.getAttribute("aria-selected")).toBe("true");
    expect(dash.getAttribute("tabindex")).toBe("0");
    expect(diag.getAttribute("aria-selected")).toBe("false");
    expect(diag.getAttribute("tabindex")).toBe("-1");
    expect(settings.getAttribute("aria-selected")).toBe("false");
    expect(settings.getAttribute("tabindex")).toBe("-1");
  });

  it("tabs declare their panel ids via aria-controls", () => {
    render(<Harness />);
    expect(screen.getByRole("tab", { name: "Dashboard" }).getAttribute("aria-controls")).toBe(
      "panel-dashboard",
    );
    expect(
      screen.getByRole("tab", { name: "Diagnostics" }).getAttribute("aria-controls"),
    ).toBe("panel-diagnostics");
    expect(screen.getByRole("tab", { name: "Settings" }).getAttribute("aria-controls")).toBe(
      "panel-settings",
    );
  });
});

describe("activation", () => {
  it("click selects a view", () => {
    const selected: ViewKey[] = [];
    render(<ViewTabs active="dashboard" onSelect={(k) => selected.push(k)} />);
    fireEvent.click(screen.getByRole("tab", { name: "Diagnostics" }));
    expect(selected).toEqual(["diagnostics"]);
  });

  it("ArrowRight moves selection AND focus to Diagnostics (automatic activation)", () => {
    render(<Harness />);
    const dash = screen.getByRole("tab", { name: "Dashboard" }) as HTMLButtonElement;
    dash.focus();
    fireEvent.keyDown(dash, { key: "ArrowRight" });

    const diag = screen.getByRole("tab", { name: "Diagnostics" });
    expect(diag.getAttribute("aria-selected")).toBe("true");
    expect(document.activeElement).toBe(diag);
  });

  it("ArrowLeft wraps backwards to Settings from Dashboard", () => {
    render(<Harness />);
    const dash = screen.getByRole("tab", { name: "Dashboard" }) as HTMLButtonElement;
    dash.focus();
    fireEvent.keyDown(dash, { key: "ArrowLeft" });
    expect(screen.getByRole("tab", { name: "Settings" }).getAttribute("aria-selected")).toBe(
      "true",
    );
  });

  it("End jumps to the last tab (Settings)", () => {
    render(<Harness />);
    const dash = screen.getByRole("tab", { name: "Dashboard" }) as HTMLButtonElement;
    dash.focus();
    fireEvent.keyDown(dash, { key: "End" });
    expect(screen.getByRole("tab", { name: "Settings" }).getAttribute("aria-selected")).toBe(
      "true",
    );
  });

  it("Home returns to the first tab from anywhere", () => {
    render(<Harness />);
    const dash = screen.getByRole("tab", { name: "Dashboard" }) as HTMLButtonElement;
    fireEvent.keyDown(dash, { key: "End" }); // now on Settings (last)
    const settings = screen.getByRole("tab", { name: "Settings" }) as HTMLButtonElement;
    fireEvent.keyDown(settings, { key: "Home" });
    expect(dash.getAttribute("aria-selected")).toBe("true");
  });
});
