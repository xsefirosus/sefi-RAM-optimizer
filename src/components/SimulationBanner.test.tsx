import { describe, it, expect } from "vitest";
import { render, screen } from "@testing-library/react";
import "@testing-library/jest-dom/vitest";
import { SimulationBanner } from "./SimulationBanner";

describe("SimulationBanner", () => {
  it("renders persistent banner when simulation flag active", () => {
    render(<SimulationBanner enabled={true} />);
    const banner = screen.getByTestId("simulation-banner");
    expect(banner).toBeInTheDocument();
    expect(banner).toHaveTextContent("SIMULATION MODE");
    expect(banner).toHaveTextContent("data is synthetic");
    expect(banner).toHaveAttribute("role", "banner");
    // Accessibility: aria-label on banner
    expect(banner).toHaveAttribute("aria-label", expect.stringContaining("Simulation"));
  });

  it("renders nothing when simulation flag inactive (release gate)", () => {
    const { container } = render(<SimulationBanner enabled={false} />);
    expect(screen.queryByTestId("simulation-banner")).not.toBeInTheDocument();
    // Nothing rendered at all
    expect(container.firstChild).toBeNull();
  });

  it("banner is visually persistent top bar styling", () => {
    render(<SimulationBanner enabled={true} />);
    const banner = screen.getByTestId("simulation-banner");
    // Persistent top bar classes: full width, centered, high contrast
    expect(banner.className).toContain("w-full");
    expect(banner.className).toContain("bg-amber-400");
    expect(banner.className).toContain("text-black");
  });
});
