/**
 * Self-monitoring panel contract tests (plan P6-T2, spec Section 24).
 *
 * Pinned here:
 * 1. Live values render (PID, working set, CPU, uptime) through the shared
 *    formatters; not-yet-known values are em dashes, never zeros.
 * 2. Budget badges vs the SELF_* constants (spec §24 "enforced, not
 *    aspirational"): pass = emerald, fail = AMBER INFORMATIONAL
 *    (`data-state="fail"`), unknown = calm zinc. Strict `<` budgets —
 *    exactly 100 MB / exactly 1% is OVER.
 * 3. Partial data degrades per-metric (working set known + CPU still on its
 *    first tick).
 */

import { afterEach, describe, expect, it } from "vitest";
import { cleanup, render, screen } from "@testing-library/react";

import {
  SelfMonitorPanel,
} from "./SelfMonitorPanel";
import {
  budgetBadgeText,
  cpuBudgetState,
  formatUptime,
  rssBudgetState,
  SELF_CPU_BUDGET_PERCENT,
  SELF_RSS_BUDGET_MB,
} from "../../lib/diagnostics";
import type { SelfMetrics } from "../../lib/types";

const MIB = 1024 ** 2;

function metrics(overrides: Partial<SelfMetrics> = {}): SelfMetrics {
  return {
    pid: 4242,
    workingSetBytes: 64 * MIB,
    cpuPercent: 0.4,
    uptimeSecs: 750,
    ...overrides,
  };
}

afterEach(() => {
  cleanup();
});

describe("budget helpers (SELF_* constants)", () => {
  it("mirror the spec Section 24 budgets verbatim", () => {
    expect(SELF_RSS_BUDGET_MB).toBe(100);
    expect(SELF_CPU_BUDGET_PERCENT).toBe(1.0);
  });

  it("rss: below is pass, at-or-above the strict < budget is fail", () => {
    expect(rssBudgetState(99 * MIB)).toBe("pass");
    // Exactly at the limit counts as over — the spec writes "< 100 MB".
    expect(rssBudgetState(100 * MIB)).toBe("fail");
    expect(rssBudgetState(150 * MIB)).toBe("fail");
  });

  it("rss: null/non-finite is unknown, never a verdict", () => {
    expect(rssBudgetState(null)).toBe("unknown");
    expect(rssBudgetState(Number.NaN)).toBe("unknown");
  });

  it("cpu: below is pass, at-or-above the strict < budget is fail", () => {
    expect(cpuBudgetState(0.9)).toBe("pass");
    expect(cpuBudgetState(1.0)).toBe("fail");
    expect(cpuBudgetState(4.2)).toBe("fail");
    expect(cpuBudgetState(null)).toBe("unknown");
  });

  it("badge wording is informational in both directions", () => {
    expect(budgetBadgeText("pass", "100 MB")).toBe("Within 100 MB budget");
    expect(budgetBadgeText("fail", "100 MB")).toBe("Over the 100 MB budget");
    expect(budgetBadgeText("unknown", "1%")).toBe("No data yet");
  });

  it("uptime formats compactly", () => {
    expect(formatUptime(45)).toBe("45s");
    expect(formatUptime(750)).toBe("12m 30s");
    expect(formatUptime(7_530)).toBe("2h 05m");
    expect(formatUptime(3 * 86_400 + 4 * 3_600)).toBe("3d 04h");
  });
});

describe("SelfMonitorPanel rendering", () => {
  it("renders live PID, working set, CPU and uptime", () => {
    render(<SelfMonitorPanel metrics={metrics()} />);
    expect(screen.getByRole("heading", { name: "SefiRAM Self-Monitor" })).toBeDefined();
    expect(screen.getByTestId("self-pid").textContent).toContain("4242");
    expect(screen.getByTestId("self-working-set").textContent).toContain("64.0 MB");
    expect(screen.getByTestId("self-cpu").textContent).toContain("0.4%");
    expect(screen.getByTestId("self-uptime").textContent).toContain("12m 30s");
  });

  it("shows pass badges when inside both budgets", () => {
    render(<SelfMonitorPanel metrics={metrics()} />);
    expect(screen.getByTestId("rss-budget-badge").dataset.state).toBe("pass");
    expect(screen.getByTestId("cpu-budget-badge").dataset.state).toBe("pass");
    expect(screen.getByTestId("rss-budget-badge").textContent).toContain(
      "Within 100 MB budget",
    );
  });

  it("shows amber informational fail badges over either budget", () => {
    render(
      <SelfMonitorPanel
        metrics={metrics({ workingSetBytes: 150 * MIB, cpuPercent: 1.6 })}
      />,
    );
    const rss = screen.getByTestId("rss-budget-badge");
    const cpu = screen.getByTestId("cpu-budget-badge");
    expect(rss.dataset.state).toBe("fail");
    expect(cpu.dataset.state).toBe("fail");
    expect(rss.textContent).toContain("Over the 100 MB budget");
    expect(cpu.textContent).toContain("Over the 1% budget");
    // Informational, never urgent-red: amber styling carries the verdict.
    expect(rss.className).toContain("amber");
    expect(rss.className).not.toContain("red");
  });

  it("boundary values land exactly ON the budgets count as fail", () => {
    render(
      <SelfMonitorPanel
        metrics={metrics({ workingSetBytes: 100 * MIB, cpuPercent: 1.0 })}
      />,
    );
    expect(screen.getByTestId("rss-budget-badge").dataset.state).toBe("fail");
    expect(screen.getByTestId("cpu-budget-badge").dataset.state).toBe("fail");
  });

  it("null metrics render em dashes with unknown badges, never zeros", () => {
    render(<SelfMonitorPanel metrics={null} />);
    const wsRow = screen.getByTestId("self-working-set");
    expect(wsRow.textContent).toContain("—");
    expect(wsRow.textContent).not.toContain("0");
    expect(screen.getByTestId("cpu-budget-badge").dataset.state).toBe("unknown");
    expect(screen.getByTestId("rss-budget-badge").textContent).toContain(
      "No data yet",
    );
    expect(screen.getByTestId("self-pid").textContent).toContain("—");
  });

  it("partial data degrades per-metric (CPU on its first sampler tick)", () => {
    render(<SelfMonitorPanel metrics={metrics({ cpuPercent: null })} />);
    expect(screen.getByTestId("rss-budget-badge").dataset.state).toBe("pass");
    expect(screen.getByTestId("cpu-budget-badge").dataset.state).toBe("unknown");
    expect(screen.getByTestId("self-cpu").textContent).toContain("—");
  });
});
