import { describe, expect, it } from "vitest";
import { render, screen } from "@testing-library/react";
import { ProcessTable, topTen } from "./ProcessTable";
import type { ProcessSnapshot } from "../../lib/types";

function makePid(pid: number, ws: number | null, name = `proc-${pid}`): ProcessSnapshot {
  return {
    pid,
    name,
    accessDenied: false,
    executablePath: null,
    cpuPercent: null,
    workingSetBytes: ws,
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

describe("topTen sorting", () => {
  it("sorts desc by working set and takes 10, null as 0", () => {
    const list = Array.from({ length: 12 }, (_, i) => makePid(i + 1, (i + 1) * 10 * 1024 * 1024));
    // add a null entry that should sink
    list.push(makePid(99, null));
    const top = topTen(list);
    expect(top).toHaveLength(10);
    expect(top[0]!.pid).toBe(12);
    expect(top[9]!.pid).toBe(3);
  });

  it("returns empty for null", () => {
    expect(topTen(null)).toEqual([]);
    expect(topTen([])).toEqual([]);
  });

  it("stable with ties uses original order after sort stable not required but descending", () => {
    const a = makePid(1, 100);
    const b = makePid(2, 200);
    const c = makePid(3, 150);
    const top = topTen([a, b, c]);
    expect(top.map((p) => p.pid)).toEqual([2, 3, 1]);
  });
});

describe("requires-elevation affordance (P5-T5, spec §18/§25)", () => {
  it("access_denied rows render the inline lock chip with the explanatory tooltip", () => {
    const denied = { ...makePid(4, null, "MsMpEng"), accessDenied: true };
    render(<ProcessTable processes={[denied]} />);
    const chip = screen.getByTestId("requires-elevation");
    expect(chip.textContent).toContain("Requires elevation");
    // Spec §18: unavailable because of permissions — never zero. The chip
    // tooltip explains WHY and points at the elevated-restart route.
    expect(chip.getAttribute("title")).toContain("unelevated");
    expect(chip.getAttribute("title")).toContain("elevated");
  });

  it("normal rows never render the affordance", () => {
    render(<ProcessTable processes={[makePid(1, 100)]} />);
    expect(screen.queryByTestId("requires-elevation")).toBeNull();
  });

  it("denied metrics still render as — next to the chip, never zero", () => {
    const denied = { ...makePid(7, null, "System"), accessDenied: true };
    render(<ProcessTable processes={[denied]} />);
    // Two dash cells for working set + private bytes.
    expect(screen.getAllByText("—").length).toBeGreaterThanOrEqual(2);
  });
});
