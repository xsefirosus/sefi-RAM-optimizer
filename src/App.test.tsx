import { describe, expect, it, vi } from "vitest";
import App from "./App";

// Importing App pulls in the chart stack, whose real uPlot module touches
// window.matchMedia at evaluation time — unavailable under jsdom. This
// smoke suite only asserts the App module loads, so stub uPlot (same
// strategy as UPlotChart.test.tsx).
vi.mock("uplot", () => ({ default: class FakeUPlotStub {} }));

describe("scaffold smoke test", () => {
  it("loads the App component module", () => {
    expect(typeof App).toBe("function");
  });
});
