/**
 * Diagnostics process table contract tests (plan P6-T1, spec Section 24).
 *
 * Pinned here:
 * 1. Pure sort/filter logic - nulls never fabricate zeros, they sink;
 *    filtering matches name substrings case-insensitively or PID digits.
 * 2. Sortable headers expose WAI-ARIA aria-sort state that toggles
 *    ascending -> descending on repeated clicks and moves when another
 *    column is chosen.
 * 3. Filtering narrows rows and reports the narrowed count; an empty
 *    result is a designed empty state, never a blank grid.
 */

import { describe, expect, it, afterEach } from "vitest";
import { cleanup, fireEvent, render, screen } from "@testing-library/react";

import {
  DiagnosticsProcessTable,
  filterRows,
  sortRows,
  type SortDirection,
  type SortKey,
} from "./DiagnosticsProcessTable";
import type { ProcessSnapshot } from "../../lib/types";

afterEach(() => {
  cleanup();
});

function proc(pid: number, overrides: Partial<ProcessSnapshot> = {}): ProcessSnapshot {
  return {
    pid,
    name: `proc-${pid}`,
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
    ...overrides,
  };
}

describe("filterRows", () => {
  const rows = [
    proc(1, { name: "chrome.exe" }),
    proc(42, { name: "Code.exe" }),
    proc(4210, { name: "svchost.exe" }),
  ];

  it("empty query keeps every row", () => {
    expect(filterRows(rows, "")).toHaveLength(3);
    expect(filterRows(rows, "   ")).toHaveLength(3);
  });

  it("matches name substrings case-insensitively", () => {
    const out = filterRows(rows, "CHROME");
    expect(out.map((r) => r.pid)).toEqual([1]);
  });

  it("matches PID digit substrings", () => {
    const out = filterRows(rows, "42");
    // pid 42 and pid 4210 both contain the digits; name hits excluded.
    expect(out.map((r) => r.pid).sort((a, b) => a - b)).toEqual([42, 4210]);
  });

  it("returns empty for a no-match query without throwing", () => {
    expect(filterRows(rows, "zzz-nope")).toEqual([]);
  });
});

describe("sortRows", () => {
  const rows = [
    proc(1, { name: "beta.exe", workingSetBytes: 300, cpuPercent: 5 }),
    proc(2, { name: "alpha.exe", workingSetBytes: 100, cpuPercent: null }),
    proc(3, { name: "gamma.exe", workingSetBytes: 200, cpuPercent: 1 }),
  ];

  function sortedPids(key: SortKey, dir: SortDirection, input = rows): number[] {
    return sortRows(input, key, dir).map((r) => r.pid);
  }

  it("numeric ascending puts smaller values first and sinks nulls last", () => {
    const withNull = [...rows, proc(4, { workingSetBytes: null })];
    expect(sortedPids("workingSetBytes", "ascending", withNull)).toEqual([2, 3, 1, 4]);
  });

  it("numeric descending flips values but still sinks nulls", () => {
    const withNull = [...rows, proc(4, { workingSetBytes: null })];
    expect(sortedPids("workingSetBytes", "descending", withNull)).toEqual([1, 3, 2, 4]);
  });

  it("name sorting uses locale order and sinks missing names last in both directions", () => {
    const named = [
      proc(1, { name: "beta.exe" }),
      proc(2, { name: "alpha.exe" }),
      proc(3, { name: "" }),
    ];
    expect(sortedPids("name", "ascending", named)).toEqual([2, 1, 3]);
    expect(sortedPids("name", "descending", named)).toEqual([1, 2, 3]);
  });

  it("cpu percent sorts numerically with nulls sunk", () => {
    expect(sortedPids("cpuPercent", "descending")).toEqual([1, 3, 2]);
    expect(sortedPids("cpuPercent", "ascending")).toEqual([3, 1, 2]);
  });

  it("pid sorts numerically", () => {
    expect(sortedPids("pid", "descending")).toEqual([3, 2, 1]);
  });

  it("never mutates the input array", () => {
    const before = rows.map((r) => r.pid);
    sortRows(rows, "pid", "ascending");
    expect(rows.map((r) => r.pid)).toEqual(before);
  });
});

describe("sortable + filterable table UI", () => {
  function renderTable() {
    const rows = [
      proc(11, { name: "chrome.exe", workingSetBytes: 500 * 1024 * 1024 }),
      proc(22, { name: "explorer.exe", workingSetBytes: 120 * 1024 * 1024 }),
      proc(33, { name: "node.exe", workingSetBytes: 900 * 1024 * 1024 }),
    ];
    render(<DiagnosticsProcessTable processes={rows} />);
  }

  it("renders sortable column header buttons", () => {
    renderTable();
    for (const label of ["Name", "PID", "Working Set"]) {
      const header = screen.getByRole("columnheader", { name: new RegExp(label) });
      expect(header.querySelector("button")).not.toBeNull();
    }
  });

  it("aria-sort appears on the active column and toggles ascending -> descending", () => {
    renderTable();
    const nameBtn = screen.getByRole("button", { name: "Sort by Name" });
    const nameHeader = nameBtn.closest("th");
    expect(nameHeader?.getAttribute("aria-sort")).toBeNull();

    fireEvent.click(nameBtn);
    expect(nameHeader?.getAttribute("aria-sort")).toBe("ascending");

    fireEvent.click(nameBtn);
    expect(nameHeader?.getAttribute("aria-sort")).toBe("descending");
  });

  it("moving to another column moves aria-sort with it", () => {
    renderTable();
    const nameBtn = screen.getByRole("button", { name: "Sort by Name" });
    const pidBtn = screen.getByRole("button", { name: "Sort by PID" });
    fireEvent.click(nameBtn);
    expect(nameBtn.closest("th")?.getAttribute("aria-sort")).toBe("ascending");

    fireEvent.click(pidBtn);
    expect(pidBtn.closest("th")?.getAttribute("aria-sort")).toBe("ascending");
    expect(nameBtn.closest("th")?.getAttribute("aria-sort")).toBeNull();
  });

  it("filter narrows the visible rows to matching processes", () => {
    renderTable();
    fireEvent.change(screen.getByRole("searchbox"), { target: { value: "node" } });
    expect(screen.getByRole("gridcell", { name: "node.exe" })).toBeDefined();
    expect(screen.queryByRole("gridcell", { name: "chrome.exe" })).toBeNull();
    // Count line reflects the narrowed set.
    expect(screen.getByTestId("process-count").textContent).toContain("1 of 3");
  });

  it("filter by pid digits narrows to that process", () => {
    renderTable();
    fireEvent.change(screen.getByRole("searchbox"), { target: { value: "22" } });
    expect(screen.getByRole("gridcell", { name: "explorer.exe" })).toBeDefined();
    expect(screen.queryByRole("gridcell", { name: "node.exe" })).toBeNull();
  });

  it("no-match filter renders an explicit empty state, not a blank table", () => {
    renderTable();
    fireEvent.change(screen.getByRole("searchbox"), { target: { value: "zzz-nope" } });
    expect(screen.getByTestId("process-filter-empty").textContent).toContain("zzz-nope");
  });

  it("null process list renders the waiting row", () => {
    render(<DiagnosticsProcessTable processes={null} />);
    expect(screen.getByText(/Waiting for process data/)).toBeDefined();
  });
});
