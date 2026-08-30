/**
 * OptimizeResult contract tests (plan P3-T6, spec Sections 13 and 17).
 *
 * Pinned here:
 * 1. The Section 17 layout renders the fixture report's real numbers.
 * 2. The skipped-processes disclosure toggles via a native button whose
 *    aria-expanded state flips (keyboard operability comes free from the
 *    UA button semantics; RangeSelector.test.tsx precedent of pinning the
 *    MECHANISM rather than re-enacting browser internals).
 * 3. REVERTED rows are neutral, SUSTAINED rows headline recovered bytes,
 *    and a minimal-improvement report renders as SUCCESS with the spec
 *    sentence — with no retry prompt anywhere in the DOM.
 */

import { describe, expect, it } from "vitest";
import { fireEvent, render } from "@testing-library/react";

import { OptimizeResult } from "./OptimizeResult";
import type { OptimizationReportDto } from "../../lib/optimize";

const GIB = 1024 ** 3;
const MIB = 1024 ** 2;

/** Fixture shaped exactly like the Rust wire format (camelCase). */
function fixtureReport(): OptimizationReportDto {
  return {
    before: {
      availableBytes: 1.2 * GIB,
      commitBytes: 17.1 * GIB,
      pressure: "HIGH",
    },
    after: {
      availableBytes: 4.1 * GIB,
      commitBytes: 16.9 * GIB,
      pressure: "MODERATE",
    },
    optimizedCount: 4,
    optimized: [
      {
        pid: 4200,
        name: "slack.exe",
        executablePath: "C:\\apps\\slack.exe",
        outcome: "SUSTAINED",
        recoveredBytes: 340 * MIB,
        timeline: { pre: 800 * MIB, t0: 500 * MIB, t10: 460 * MIB, t30: 460 * MIB },
      },
      {
        pid: 2420,
        name: "chrome.exe",
        executablePath: "C:\\apps\\chrome.exe",
        outcome: "REVERTED",
        recoveredBytes: 0,
        timeline: { pre: 700 * MIB, t0: 90 * MIB, t10: 650 * MIB, t30: 690 * MIB },
      },
    ],
    skipped: [
      {
        pid: 6400,
        name: "svchost.exe",
        reason: "PROTECTED",
        detail: "Protected Windows component",
      },
      {
        pid: 7200,
        name: "photoshop.exe",
        reason: "FOREGROUND",
        detail: "It is the foreground application",
      },
      {
        pid: 5120,
        name: "slack.exe",
        reason: "COOLDOWN",
        detail: "Optimized recently — cooling down",
      },
    ],
    sustainedRecoveredBytes: 340 * MIB,
    honestOutcome: "success",
  };
}

describe("OptimizeResult", () => {
  it("renders the fixture report numbers per spec Section 17", () => {
    const { getByTestId, getByText } = render(
      <OptimizeResult report={fixtureReport()} />,
    );

    expect(getByTestId("optimized-count").textContent).toBe("4");
    expect(getByTestId("skipped-count").textContent).toBe("3");

    // Before → after readings from the fixture.
    expect(getByText("1.20 GB")).toBeTruthy();
    expect(getByText("4.10 GB")).toBeTruthy();
    expect(getByText("HIGH")).toBeTruthy();
    expect(getByText("MODERATE")).toBeTruthy();

    // Sustained recovery headlines the kept delta.
    expect(getByText("340.0 MB sustained")).toBeTruthy();
  });

  it("toggles the skip list with aria-expanded and reveals reasons", () => {
    const { getByTestId } = render(
      <OptimizeResult report={fixtureReport()} />,
    );

    const toggle = getByTestId("skip-toggle");
    expect(toggle.getAttribute("aria-expanded")).toBe("false");
    expect(toggle.getAttribute("aria-controls")).toBe(
      getByTestId("skip-list").id,
    );
    // Reasons collapsed while the disclosure is closed (hidden attribute)…
    expect(getByTestId("skip-list").hasAttribute("hidden")).toBe(true);

    fireEvent.click(toggle);
    expect(toggle.getAttribute("aria-expanded")).toBe("true");
    // …and every skip reason visible once expanded.
    expect(getByTestId("skip-list").hasAttribute("hidden")).toBe(false);
    expect(getByTestId("skip-list").textContent).toContain(
      "Protected Windows component",
    );
    expect(getByTestId("skip-list").textContent).toContain("FOREGROUND");
    expect(getByTestId("skip-list").textContent).toContain("COOLDOWN");

    fireEvent.click(toggle);
    expect(toggle.getAttribute("aria-expanded")).toBe("false");
  });

  it("styles reverted neutral, sustained positive — never failure", () => {
    const { getByText } = render(<OptimizeResult report={fixtureReport()} />);

    const reverted = getByText("Reverted within 30 s");
    expect(reverted.className).toContain("text-zinc-300");
    expect(reverted.className.toLowerCase()).toContain("border-white/10");

    const sustained = getByText("Sustained 340.0 MB");
    expect(sustained.className).toContain("text-sky-300");
  });

  it("renders minimal improvement as success with no retry prompt", () => {
    const report = fixtureReport();
    const minimalReport: OptimizationReportDto = {
      ...report,
      optimizedCount: 1,
      optimized: [
        {
          ...report.optimized[0]!,
          outcome: "SUSTAINED",
          recoveredBytes: 12 * MIB,
        },
      ],
      sustainedRecoveredBytes: 12 * MIB,
      honestOutcome: "minimal",
    };
    const { getByTestId, container } = render(
      <OptimizeResult report={minimalReport} />,
    );

    const banner = getByTestId("minimal-banner");
    expect(banner.textContent).toBe(
      "Windows is already managing memory efficiently. Optimization produced minimal improvement.",
    );
    // Success family styling (emerald), not red/failure.
    expect(banner.className).toContain("text-emerald-300");
    expect(banner.className).toContain("bg-emerald-500/10");

    // No retry prompt anywhere on the screen.
    const text = container.textContent?.toLowerCase() ?? "";
    expect(text).not.toContain("retry");
    expect(text).not.toContain("try again");
  });
});
