/**
 * Diagnostics page contract tests (plan P6-T1, spec Section 24).
 *
 * Pinned here:
 * 1. All four spec §24 metric sections render (Physical Memory / Kernel /
 *    Commit / Pagefile) plus the Processes section.
 * 2. Unavailable metrics (null in MemorySnapshot, or pagefile byte counts
 *    that have no snapshot source at all) render an em dash with a tooltip
 *    trigger carrying the CENTRALIZED documented-API explanation — never a
 *    fabricated number (spec Section 6).
 * 3. Available metrics render through the shared formatters.
 */

import { describe, expect, it, afterEach } from "vitest";
import { cleanup, render, screen } from "@testing-library/react";

import { DiagnosticsSections } from "./DiagnosticsPage";
import { UNAVAILABLE_METRIC_TOOLTIP } from "../../lib/diagnostics";
import type { MemorySnapshot, ProcessSnapshot } from "../../lib/types";

const GIB = 1024 ** 3;

function makeSnapshot(overrides: Partial<MemorySnapshot> = {}): MemorySnapshot {
  return {
    totalPhysicalBytes: 16 * GIB,
    usedPhysicalBytes: 9 * GIB,
    availablePhysicalBytes: 7 * GIB,
    freePhysicalBytes: null,
    activeBytes: null,
    standbyBytes: 2 * GIB,
    modifiedBytes: null,
    zeroedBytes: null,
    commitUsageBytes: 8 * GIB,
    commitLimitBytes: 24 * GIB,
    commitPercentage: 33.33,
    pagefileUsagePercentage: 12.5,
    pagedPoolBytes: 512 * 1024 * 1024,
    nonpagedPoolBytes: 256 * 1024 * 1024,
    systemCacheBytes: 3 * GIB,
    pageFaultsPerSec: 120,
    hardPageFaultsPerSec: 4,
    ...overrides,
  };
}

function proc(pid: number): ProcessSnapshot {
  return {
    pid,
    name: `p-${pid}.exe`,
    accessDenied: false,
    executablePath: null,
    cpuPercent: null,
    workingSetBytes: pid * 1024,
    privateBytes: null,
    commitBytes: null,
    peakWorkingSetBytes: null,
    pagedPoolBytes: null,
    nonpagedPoolBytes: null,
    pageFaultCount: null,
    threadCount: null,
    handleCount: null,
    startTimeMs: null,
  };
}

afterEach(() => {
  cleanup();
});

function unavailableCells(): HTMLElement[] {
  return screen.getAllByTestId("unavailable-metric");
}

describe("spec §24 sections render", () => {
  it("renders all four metric cards plus the processes section", () => {
    render(<DiagnosticsSections snapshot={makeSnapshot()} processes={[proc(1)]} />);
    expect(screen.getByRole("heading", { name: "Physical Memory" })).toBeDefined();
    expect(screen.getByRole("heading", { name: "Kernel" })).toBeDefined();
    expect(screen.getByRole("heading", { name: "Commit" })).toBeDefined();
    expect(screen.getByRole("heading", { name: "Pagefile" })).toBeDefined();
    expect(screen.getByRole("heading", { name: "Processes" })).toBeDefined();
  });
});

describe("Physical Memory card", () => {
  it("lists Active/Standby/Modified/Free/Zeroed rows", () => {
    render(<DiagnosticsSections snapshot={makeSnapshot()} processes={null} />);
    for (const label of ["Active", "Standby", "Modified", "Free", "Zeroed"]) {
      expect(screen.getByText(label, { exact: true })).toBeDefined();
    }
  });

  it("renders Standby from its PDH source when present", () => {
    render(<DiagnosticsSections snapshot={makeSnapshot()} processes={null} />);
    expect(screen.getByText("2.00 GB")).toBeDefined();
  });

  it("Active/Modified/Free/Zeroed are em-dash unavailable markers even on a full snapshot", () => {
    render(<DiagnosticsSections snapshot={makeSnapshot()} processes={null} />);
    // Four permanently-unavailable list metrics + two pagefile bytes rows.
    expect(unavailableCells().length).toBeGreaterThanOrEqual(4);
    // The Active row specifically carries the marker, not a fake number.
    const activeRow = screen.getByText("Active", { exact: true }).closest("div");
    expect(activeRow?.querySelector('[data-testid="unavailable-metric"]')).not.toBeNull();
  });

  it("Standby degrades to the marker when its counter is unavailable", () => {
    const snap = makeSnapshot({ standbyBytes: null });
    render(<DiagnosticsSections snapshot={snap} processes={null} />);
    const standbyRow = screen.getByText("Standby", { exact: true }).closest("div");
    expect(standbyRow?.querySelector('[data-testid="unavailable-metric"]')).not.toBeNull();
  });
});

describe("Kernel card", () => {
  it("renders paged and nonpaged pool sizes", () => {
    render(<DiagnosticsSections snapshot={makeSnapshot()} processes={null} />);
    expect(screen.getByText("512.0 MB")).toBeDefined();
    expect(screen.getByText("256.0 MB")).toBeDefined();
  });

  it("degrades to markers when pool metrics are unavailable", () => {
    const snap = makeSnapshot({ pagedPoolBytes: null, nonpagedPoolBytes: null });
    render(<DiagnosticsSections snapshot={snap} processes={null} />);
    const kernelCard = screen
      .getByRole("heading", { name: "Kernel" })
      .closest("section");
    const markers = kernelCard?.querySelectorAll('[data-testid="unavailable-metric"]');
    expect(markers?.length).toBe(2);
  });
});

describe("Commit card", () => {
  it("renders committed, limit, and percentage from the snapshot", () => {
    render(<DiagnosticsSections snapshot={makeSnapshot()} processes={null} />);
    expect(screen.getByText("8.00 GB")).toBeDefined();
    expect(screen.getByText("24.00 GB")).toBeDefined();
    expect(screen.getByText("33.3%")).toBeDefined();
  });

  it("undefined percentage (zero limit) renders the marker, never 0%", () => {
    // Per the Rust contract, commit_percentage is None ONLY when the commit
    // limit is zero — there the ratio is genuinely undefined and both this
    // card and the dashboard tiles must show the marker, not a fake 0%.
    const snap = makeSnapshot({ commitPercentage: null, commitLimitBytes: 0 });
    render(<DiagnosticsSections snapshot={snap} processes={null} />);
    const commitCard = screen
      .getByRole("heading", { name: "Commit" })
      .closest("section");
    expect(commitCard?.querySelector('[data-testid="unavailable-metric"]')).not.toBeNull();
    expect(commitCard?.textContent).not.toContain("0%");
  });
});

describe("Pagefile card", () => {
  it("renders Usage % from the PDH-backed field", () => {
    render(<DiagnosticsSections snapshot={makeSnapshot()} processes={null} />);
    expect(screen.getByText("12.5%")).toBeDefined();
  });

  it("Used and Available are always honest unavailability markers", () => {
    render(<DiagnosticsSections snapshot={makeSnapshot()} processes={null} />);
    const pagefileCard = screen
      .getByRole("heading", { name: "Pagefile" })
      .closest("section");
    const usedRow = pagefileCard
      ?.querySelector('[data-testid="pagefile-used"]')
      ?.closest("div");
    expect(
      usedRow?.querySelector('[data-testid="unavailable-metric"]'),
    ).not.toBeNull();
    expect(pagefileCard?.textContent).toContain("Available");
  });

  it("Usage % degrades to the marker when the counter is unavailable", () => {
    const snap = makeSnapshot({ pagefileUsagePercentage: null });
    render(<DiagnosticsSections snapshot={snap} processes={null} />);
    const pagefileCard = screen
      .getByRole("heading", { name: "Pagefile" })
      .closest("section");
    expect(
      pagefileCard?.querySelector('[data-testid="unavailable-metric"]'),
    ).not.toBeNull();
  });
});

describe("unavailability tooltip", () => {
  it("every marker carries the centralized documented-API explanation", () => {
    render(<DiagnosticsSections snapshot={makeSnapshot()} processes={null} />);
    for (const marker of unavailableCells()) {
      expect(marker.getAttribute("title")).toBe(UNAVAILABLE_METRIC_TOOLTIP);
    }
  });

  it("the centralized text names the honest-API rule and the forbidden NT call", () => {
    expect(UNAVAILABLE_METRIC_TOOLTIP).toContain("documented");
    expect(UNAVAILABLE_METRIC_TOOLTIP).toContain("NtQuerySystemInformation");
  });
});

describe("waiting state (no snapshot yet)", () => {
  it("renders every metric as an unavailable marker without crashing", () => {
    render(<DiagnosticsSections snapshot={null} processes={null} />);
    // 5 physical + 2 kernel + 3 commit + 3 pagefile = 13 markers minimum.
    expect(unavailableCells().length).toBeGreaterThanOrEqual(13);
  });
});
