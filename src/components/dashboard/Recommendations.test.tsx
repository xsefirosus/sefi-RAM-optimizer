import { describe, it, expect } from "vitest";
import { render, screen } from "@testing-library/react";
import "@testing-library/jest-dom/vitest";
import { Recommendations, type HealthSummary } from "./Recommendations";

function healthGood(): HealthSummary {
  return {
    score: 92,
    category: "Excellent",
    label: "Excellent",
    factors: [
      { kind: "MemoryPressure", weight: 0.25, contribution: 0, detail: { level: "NORMAL" } },
      { kind: "AvailableMemory", weight: 0.2, contribution: 0, detail: { availableMb: 6000 } },
      { kind: "CommitPressure", weight: 0.15, contribution: 0, detail: { ratio: 0.4 } },
      { kind: "PagingActivity", weight: 0.15, contribution: 0, detail: { pagesInPerSec: 2 } },
      { kind: "SustainedPressure", weight: 0.1, contribution: 0, detail: { fraction: 0 } },
      { kind: "KernelPool", weight: 0.1, contribution: 0, detail: { ratio: 0.01 } },
      { kind: "AbnormalGrowth", weight: 0.05, contribution: 0, detail: { detected: false } },
    ],
  };
}

function healthHighPressure(): HealthSummary {
  return {
    score: 41,
    category: "Needs Attention",
    label: "Needs Attention",
    factors: [
      { kind: "MemoryPressure", weight: 0.25, contribution: 18.75, detail: { level: "HIGH" } },
      { kind: "AvailableMemory", weight: 0.2, contribution: 12.5, detail: { availableMb: 1024 } },
      { kind: "CommitPressure", weight: 0.15, contribution: 10, detail: { ratio: 0.78 } },
      { kind: "PagingActivity", weight: 0.15, contribution: 6, detail: { pagesInPerSec: 84 } },
      { kind: "SustainedPressure", weight: 0.1, contribution: 4, detail: { fraction: 0.4 } },
      { kind: "KernelPool", weight: 0.1, contribution: 4, detail: { ratio: 0.05 } },
      { kind: "AbnormalGrowth", weight: 0.05, contribution: 0, detail: { detected: false } },
    ],
  };
}

describe("Recommendations", () => {
  it("good health shows plain Good with no urgent styles", () => {
    render(<Recommendations health={healthGood()} />);
    const banner = screen.getByTestId("recommendations-good");
    expect(banner.textContent).toContain("Memory health is Good");
    expect(banner.textContent).toContain("no action needed");
    // No urgent red styling
    expect(banner.className).not.toMatch(/bg-red|text-red|border-red/);
    expect(banner.className).not.toMatch(/bg-amber|text-amber/);
    // Should not show Smart Optimize chip
    expect(screen.queryByTestId("recommendation-smart-optimize")).toBeNull();
    expect(screen.queryByTestId("recommendation-growth")).toBeNull();
  });

  it("high pressure suggests Smart Optimize", () => {
    render(<Recommendations health={healthHighPressure()} />);
    expect(screen.getByTestId("recommendations")).toBeInTheDocument();
    const chip = screen.getByTestId("recommendation-smart-optimize");
    expect(chip.textContent).toContain("Smart Optimize");
    // Medium severity should use amber, not red
    expect(chip.className).toMatch(/amber/);
    expect(chip.className).not.toMatch(/bg-red|text-red/);
  });

  it("growth flagged shows growth suggestion with pinned wording", () => {
    render(<Recommendations health={healthGood()} growthFlagged={true} />);
    const chip = screen.getByTestId("recommendation-growth");
    expect(chip.textContent).toContain("Potential abnormal memory growth detected");
    expect(chip.textContent).not.toContain("confirmed");
    expect(chip.textContent?.toLowerCase()).not.toContain("confirmed leak");
    // When growth flagged, good health banner should NOT appear
    expect(screen.queryByTestId("recommendations-good")).toBeNull();
  });

  it("low available suggests closing background apps", () => {
    const health = healthHighPressure();
    // Already low available (1024 <= 2048) so should show close suggestion
    render(<Recommendations health={health} />);
    expect(screen.getByTestId("recommendation-close-background")).toBeInTheDocument();
  });

  it("growth entries array triggers growth chip", () => {
    render(
      <Recommendations
        health={healthGood()}
        growthEntries={[{ pid: 123, name: "leaky.exe", slopeMbPerMin: 5, r2: 0.95, peakBytes: 0, reason: "PotentialGrowth" }]}
      />,
    );
    expect(screen.getByTestId("recommendation-growth")).toBeInTheDocument();
  });
});
