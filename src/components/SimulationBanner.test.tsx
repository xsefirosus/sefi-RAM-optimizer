import { describe, it, expect, vi, beforeEach } from "vitest";
import { render, screen } from "@testing-library/react";
import "@testing-library/jest-dom/vitest";

const h = vi.hoisted(() => ({
  invoke: vi.fn(),
}));

vi.mock("@tauri-apps/api/core", () => ({ invoke: h.invoke }));

import { SimulationBanner } from "./SimulationBanner";

beforeEach(() => {
  h.invoke.mockReset();
  h.invoke.mockImplementation((cmd: string) => {
    if (cmd === "get_simulation_scenarios") return Promise.resolve(["normal_16gb", "critical_8gb"]);
    if (cmd === "get_simulation_mode") return Promise.resolve(false);
    return Promise.resolve(null);
  });
});

describe("SimulationBanner", () => {
  it("renders persistent banner when simulation flag active", () => {
    render(<SimulationBanner enabled={true} />);
    const banner = screen.getByTestId("simulation-banner");
    expect(banner).toBeInTheDocument();
    expect(banner).toHaveTextContent("SIMULATION MODE");
    expect(banner).toHaveTextContent("data is synthetic");
    expect(banner).toHaveAttribute("role", "banner");
    expect(banner).toHaveAttribute("aria-label", expect.stringContaining("Simulation"));
    expect(banner).toHaveAttribute("aria-live", "polite");
    expect(banner).toHaveAttribute("data-testid", "simulation-banner");
  });

  it("renders nothing when simulation flag inactive (release gate)", () => {
    const { container } = render(<SimulationBanner enabled={false} />);
    expect(screen.queryByTestId("simulation-banner")).not.toBeInTheDocument();
    expect(container.firstChild).toBeNull();
  });

  it("banner is visually persistent sticky backdrop-blur amber-400/10 Fluent bar", () => {
    render(<SimulationBanner enabled={true} />);
    const banner = screen.getByTestId("simulation-banner");
    expect(banner.className).toContain("w-full");
    expect(banner.className).toContain("bg-amber-400");
    // Polished: sticky + backdrop-blur + amber-400/10 + amber-300 text (WCAG AA)
    expect(banner.className).toContain("sticky");
    expect(banner.className).toContain("backdrop-blur");
    expect(banner.className).toContain("bg-amber-400/10");
    expect(banner.className).toContain("text-amber-300");
    expect(banner.getAttribute("aria-live")).toBe("polite");
  });

  it("banner never renders when feature absent (enabled false gate)", () => {
    render(<SimulationBanner enabled={false} />);
    expect(screen.queryByTestId("simulation-banner")).not.toBeInTheDocument();
  });
});
