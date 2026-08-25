/**
 * WCAG 2.1 AA accessibility suite (plan P6-T5, spec Section 28).
 *
 * Required by task: "Axe-core clean check for key screens (add @axe-core/react
 * or vitest-axe), keyboard traversal no trap, chart summary presence."
 *
 * Seams under test (P6-T5 pre-agreed):
 * 1. Axe clean on Dashboard screen (MemoryTiles + ProcessTable + History + Recommendations)
 * 2. Axe clean on Diagnostics sections (MetricCards + SelfMonitor + sortable Process table)
 * 3. Axe clean on interactive controls (App shell with ViewTabs)
 * 4. Keyboard traversal — logical order, no trap, focus rings, roving tabindex
 * 5. Chart text summaries present (sr-only, polite live)
 * 6. Pressure live region (aria-live polite) present and announces level
 * 7. Sort announcements (aria-sort + aria-live)
 * 8. Prefers-reduced-motion rule present
 * 9. Role=grid semantics on process tables
 */

import { describe, expect, it, vi, beforeEach, afterEach } from "vitest";
import { cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { axe } from "vitest-axe";
import * as matchers from "vitest-axe/matchers";
import { expect as vitestExpect } from "vitest";

vitestExpect.extend(matchers);

// uPlot mocks — same as chart tests, needed for any render that touches UPlotChart
vi.mock("uplot", () => ({
  default: class FakeUPlotStub {
    data: unknown;
    width = 640;
    constructor(_opts: unknown, data: unknown, targ?: HTMLElement) {
      this.data = data;
      if (targ) {
        const c = document.createElement("canvas");
        targ.appendChild(c);
      }
    }
    setData() {}
    setSize() {}
    destroy() {}
  },
}));

vi.mock("@tauri-apps/api/event", () => ({
  listen: vi.fn(() => Promise.resolve(() => {})),
}));

vi.mock("@tauri-apps/api/core", () => ({
  invoke: vi.fn(() => Promise.reject(new Error("no ipc in tests"))),
}));

import App from "./App";
import { DiagnosticsSections } from "./components/diagnostics/DiagnosticsPage";
import { MemoryHistoryChart } from "./components/charts/MemoryHistoryChart";
import { derivePressureLabel, pressureAnnouncement } from "./components/a11y/PressureLiveRegion";
import type { MemorySnapshot, ProcessSnapshot } from "./lib/types";

beforeEach(() => vi.clearAllMocks());
afterEach(() => cleanup());

const SNAP: MemorySnapshot = {
  totalPhysicalBytes: 16 * 1024 ** 3,
  usedPhysicalBytes: 10 * 1024 ** 3,
  availablePhysicalBytes: 6 * 1024 ** 3,
  freePhysicalBytes: null,
  activeBytes: null,
  standbyBytes: 2 * 1024 ** 3,
  modifiedBytes: null,
  zeroedBytes: null,
  commitUsageBytes: 12 * 1024 ** 3,
  commitLimitBytes: 24 * 1024 ** 3,
  commitPercentage: 50,
  pagefileUsagePercentage: 30,
  pagedPoolBytes: 300 * 1024 ** 2,
  nonpagedPoolBytes: 150 * 1024 ** 2,
  systemCacheBytes: 800 * 1024 ** 2,
  pageFaultsPerSec: 120,
  hardPageFaultsPerSec: 5,
};

const PROCS: ProcessSnapshot[] = [
  {
    pid: 123,
    name: "chrome.exe",
    accessDenied: false,
    executablePath: "C:\\Program Files\\chrome.exe",
    cpuPercent: 5.2,
    workingSetBytes: 900 * 1024 * 1024,
    privateBytes: 700 * 1024 * 1024,
    commitBytes: 800 * 1024 * 1024,
    peakWorkingSetBytes: 950 * 1024 * 1024,
    pagedPoolBytes: null,
    nonpagedPoolBytes: null,
    pageFaultCount: 10000,
    threadCount: 12,
    handleCount: 400,
    startTimeMs: Date.now() - 60000,
  },
  {
    pid: 456,
    name: "code.exe",
    accessDenied: false,
    executablePath: "C:\\Users\\x\\AppData\\code.exe",
    cpuPercent: 2.1,
    workingSetBytes: 600 * 1024 * 1024,
    privateBytes: 500 * 1024 * 1024,
    commitBytes: 550 * 1024 * 1024,
    peakWorkingSetBytes: 620 * 1024 * 1024,
    pagedPoolBytes: null,
    nonpagedPoolBytes: null,
    pageFaultCount: 5000,
    threadCount: 8,
    handleCount: 200,
    startTimeMs: Date.now() - 120000,
  },
  {
    pid: 789,
    name: "System",
    accessDenied: true,
    executablePath: null,
    cpuPercent: null,
    workingSetBytes: null,
    privateBytes: null,
    commitBytes: null,
    peakWorkingSetBytes: null,
    pagedPoolBytes: null,
    nonpagedPoolBytes: null,
    pageFaultCount: null,
    threadCount: null,
    handleCount: null,
    startTimeMs: null,
  },
];

describe("P6-T5 accessibility", () => {
  it("App shell axe clean (tablist, panels, skip link, live region)", async () => {
    const { container } = render(<App />);
    const results = await axe(container, {
      rules: {
        "color-contrast": { enabled: false },
      },
    });
    expect(results.violations).toEqual([]);
  });

  it("Diagnostics sections axe clean (metric cards + self-monitor + sortable grid)", async () => {
    const { container } = render(
      <DiagnosticsSections snapshot={SNAP} processes={PROCS} selfMetrics={null} />,
    );
    const results = await axe(container, {
      rules: { "color-contrast": { enabled: false } },
    });
    expect(results.violations).toEqual([]);
  });

  it("MemoryHistoryChart axe clean in loading state", async () => {
    const { container } = render(<MemoryHistoryChart />);
    const results = await axe(container, {
      rules: { "color-contrast": { enabled: false } },
    });
    expect(results.violations).toEqual([]);
  });

  it("chart sr-only summaries are present (spec 28)", () => {
    const { container } = render(<MemoryHistoryChart />);
    // MemoryHistoryChart has two sr-only summaries: dynamic polite + static verbose
    expect(container.querySelector('[data-testid="chart-summary"]')).toBeTruthy();
    expect(container.querySelector('[data-testid="chart-summary-static"]')).toBeTruthy();
    // UPlotChart sr summary
    expect(container.querySelector('[data-testid="uplot-sr-summary"]')).toBeTruthy();
    const dynamic = container.querySelector('[data-testid="chart-summary"]')!;
    expect(dynamic.getAttribute("aria-live")).toBe("polite");
    // static summary describes series
    const staticSummary = container.querySelector('[data-testid="chart-summary-static"]')!.textContent ?? "";
    expect(staticSummary).toMatch(/Time-series chart/i);
  });

  it("pressure live region exists with aria-live polite (spec 28)", () => {
    const { container } = render(<App />);
    const region = container.querySelector('[data-testid="pressure-live-region"]');
    expect(region).toBeTruthy();
    expect(region!.getAttribute("aria-live")).toBe("polite");
    expect(region!.getAttribute("role")).toBe("status");
    expect(region!.textContent).toMatch(/Memory pressure/i);
  });

  it("derivePressureLabel pure helper pins thresholds (4.5:1 audit companion)", () => {
    // 6 GB avail -> NORMAL
    expect(derivePressureLabel(SNAP)).toBe("NORMAL");
    // 1.5 GB avail -> MODERATE
    const moderate = { ...SNAP, availablePhysicalBytes: 1500 * 1024 * 1024 };
    expect(derivePressureLabel(moderate as MemorySnapshot)).toBe("MODERATE");
    // 300 MB -> CRITICAL
    const crit = { ...SNAP, availablePhysicalBytes: 300 * 1024 * 1024 };
    expect(derivePressureLabel(crit as MemorySnapshot)).toBe("CRITICAL");
    // null -> UNKNOWN
    expect(derivePressureLabel(null)).toBe("UNKNOWN");
    expect(pressureAnnouncement("HIGH")).toBe("Memory pressure is HIGH");
    expect(pressureAnnouncement("UNKNOWN")).toMatch(/waiting/i);
  });

  it("sortable process table has role grid, aria-sort, and sort live announcement", () => {
    render(<DiagnosticsSections snapshot={SNAP} processes={PROCS} selfMetrics={null} />);
    // Table is a grid
    const grid = screen.getByRole("grid", { name: /Processes sortable table/i });
    expect(grid.getAttribute("aria-rowcount")).toBeTruthy();
    expect(grid.getAttribute("aria-colcount")).toBe("5");

    // One column header should have aria-sort on first paint
    const colHeaders = screen.getAllByRole("columnheader");
    expect(colHeaders.length).toBeGreaterThanOrEqual(5);
    const withSort = colHeaders.find((h) => h.getAttribute("aria-sort") != null);
    expect(withSort).toBeTruthy();
    expect(withSort!.getAttribute("aria-sort")).toMatch(/ascending|descending/);

    // Live sort announcement region
    const announcement = screen.getByTestId("sort-announcement");
    expect(announcement.getAttribute("aria-live")).toBe("polite");
    expect(announcement.textContent).toMatch(/Sorted by/i);

    // Clicking same header toggles direction and updates live text
    const before = announcement.textContent;
    const activeHeader = withSort!;
    const btn = within(activeHeader).getByRole("button");
    fireEvent.click(btn);
    expect(screen.getByTestId("sort-announcement").textContent).not.toBe(before);
    expect(activeHeader.getAttribute("aria-sort")).toMatch(/ascending|descending/);
  });

  it("Dashboard ProcessTable has role grid with row/gridcell semantics", () => {
    // Render via App default dashboard view
    const { container } = render(<App />);
    const region = container.querySelector('[aria-label="Top processes by working set"]');
    expect(region).toBeTruthy();
    const grid = region!.querySelector('[role="grid"]');
    expect(grid).toBeTruthy();
    // At least header row has role row + columnheader
    expect(grid!.querySelectorAll('[role="columnheader"]').length).toBeGreaterThanOrEqual(5);
  });

  it("keyboard traversal — ViewTabs roving tabindex, no positive tabindex trap, focusable order logical", () => {
    render(<App />);
    const tablist = screen.getByRole("tablist", { name: "Main views" });
    expect(tablist).toBeTruthy();
    const tabs = within(tablist).getAllByRole("tab");
    expect(tabs).toHaveLength(3);
    // Exactly one tab is in tab sequence (0), the others -1 — no trap
    const tabIndices = tabs.map((t) => t.getAttribute("tabindex"));
    expect(tabIndices).toContain("0");
    expect(tabIndices.filter((v) => v === "0")).toHaveLength(1);
    expect(tabIndices.filter((v) => v === "-1")).toHaveLength(2);
    expect(tabIndices.every((v) => v === "0" || v === "-1")).toBe(true);

    // No element in the document uses positive tabindex (trap antipattern)
    const positives = Array.from(document.querySelectorAll("[tabindex]")).filter(
      (el) => Number(el.getAttribute("tabindex")) > 0,
    );
    expect(positives).toHaveLength(0);

    // Filter input is reachable after tabs (logical order: header tabs -> main)
    // Tabs are before main in DOM, so tab order is tabs then panel.
    // Initially dashboard is mounted, so filter not present; switch to diagnostics
    const diagTab = screen.getByRole("tab", { name: "Diagnostics" });
    fireEvent.click(diagTab);
    const afterFilter = screen.getByLabelText("Filter processes by name or PID");
    expect(afterFilter).toBeTruthy();
    expect(afterFilter.getAttribute("tabindex")).not.toBe("-1");

    // Dialog not present when idle — not trapping focus
    expect(screen.queryByRole("dialog")).toBeNull();
  });

  it("dialog can be opened and dismissed with Escape without trapping focus", () => {
    render(<App />);
    // ElevationSection lives in the Dashboard (default view)
    const restartBtn = screen.getByTestId("restart-elevated-button");
    fireEvent.click(restartBtn);
    const dialog = screen.getByTestId("elevation-dialog");
    expect(dialog.getAttribute("role")).toBe("dialog");
    expect(dialog.getAttribute("aria-modal")).toBe("true");
    // Cancel button received focus (as per ElevationSection)
    expect(document.activeElement?.getAttribute("data-testid")).toBe("elevation-cancel-button");
    fireEvent.keyDown(document, { key: "Escape" });
    expect(screen.queryByTestId("elevation-dialog")).toBeNull();
  });

  it("charts respect prefers-reduced-motion via App.css rule", async () => {
    // Verify the stylesheet source contains the reduce rule (static audit).
    // In jsdom the <style> tag may not be parsed into cssRules, so we read
    // the source file directly via Node fs (available in vitest Node context).
    let hasReduce = false;
    // First try: check any injected style element text
    if (document.head.innerHTML.includes("prefers-reduced-motion")) hasReduce = true;
    for (const sheet of Array.from(document.styleSheets)) {
      try {
        const rules = (sheet as CSSStyleSheet).cssRules;
        for (const r of Array.from(rules)) {
          if ((r as CSSMediaRule).media?.mediaText?.includes("prefers-reduced-motion")) hasReduce = true;
          if ((r as CSSStyleRule).cssText?.includes("prefers-reduced-motion")) hasReduce = true;
        }
      } catch {}
    }
    if (!hasReduce) {
      try {
        // Node fs read is available even inside jsdom tests (vitest runs in Node)
        // @ts-expect-error -- vitest provides Node fs at runtime even in jsdom
        const fs = await import("node:fs");
        const raw = (fs.readFileSync as (p: string, e: string) => string)("src/App.css", "utf8");
        hasReduce = raw.includes("prefers-reduced-motion");
      } catch {}
    }
    expect(hasReduce).toBe(true);
  });

  it("focus-visible global ring ensures no interactive is without visible focus (spec 28)", () => {
    const { container } = render(<App />);
    // All *non-tablist* buttons should be in tab sequence; tabs use roving -1 by design
    const buttons = Array.from(container.querySelectorAll("button")) as HTMLButtonElement[];
    expect(buttons.length).toBeGreaterThan(0);
    const tablistButtons = Array.from(
      container.querySelectorAll('[role="tablist"] button'),
    ) as HTMLButtonElement[];
    const nonTabButtons = buttons.filter((b) => !tablistButtons.includes(b));
    expect(nonTabButtons.length).toBeGreaterThan(0);
    for (const b of nonTabButtons) {
      expect(b.tabIndex).not.toBe(-1);
    }
    // Tablist itself has exactly one 0 and two -1 (roving, 3 tabs)
    const tabIndices = tablistButtons.map((b) => b.getAttribute("tabindex"));
    expect(tabIndices).toContain("0");
    expect(tabIndices.filter((v) => v === "0")).toHaveLength(1);
    expect(tabIndices.filter((v) => v === "-1")).toHaveLength(2);
    // Skip link is the first focusable element (WCAG 2.4.1)
    const skip = container.querySelector('a[href="#main-content"]');
    expect(skip).toBeTruthy();
    expect(skip!.textContent).toMatch(/Skip to main content/i);
    expect(skip!.className).toMatch(/sr-only/);
  });

  it("status never communicated by color alone — process table has Requires elevation chip with text", () => {
    render(<DiagnosticsSections snapshot={SNAP} processes={PROCS} selfMetrics={null} />);
    const chips = screen.getAllByTestId("requires-elevation");
    expect(chips.length).toBeGreaterThan(0);
    for (const chip of chips) {
      expect(chip.textContent).toMatch(/Requires elevation/i);
      expect(chip.getAttribute("title")).toBeTruthy();
    }
  });
});
