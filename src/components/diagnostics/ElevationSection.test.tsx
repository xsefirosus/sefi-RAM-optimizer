/**
 * ElevationSection contract tests (plan P5-T5, spec Section 25 model).
 *
 * Pinned here:
 * 1. The confirm dialog lists EXACTLY what elevation enables (full metrics
 *    for other users' processes, SYSTEM services detail) and what does NOT
 *    change (never kills, never purges standby, same SafetyManager gate).
 * 2. Cancel is the DEFAULT button — it owns focus when the dialog opens,
 *    so Enter/Escape both mean "no" until the user deliberately chooses.
 * 3. The structured outcomes map to honest status lines: declinedByUser is
 *    a calm value (no urgency styling), launched announces the handover,
 *    failed surfaces the backend reason via role="alert".
 *
 * The UAC prompt itself lives on Windows' secure desktop and cannot be
 * automated — that step stays PENDING-manual by design.
 */

import { describe, expect, it, vi, beforeEach, afterEach } from "vitest";
import { cleanup, fireEvent, render, screen } from "@testing-library/react";

import { ElevationSection } from "./ElevationSection";
import type { ElevationResult } from "../../lib/elevation";

const requestElevation = vi.hoisted(() => vi.fn<() => Promise<ElevationResult>>());
const getElevationStatus = vi.hoisted(() => vi.fn<() => Promise<boolean>>());

// Mock only the IPC wrappers; the dialog copy stays REAL so these tests pin
// the exact shipped wording rather than a test-local paraphrase.
vi.mock("../../lib/elevation", async (importOriginal) => {
  const actual = await importOriginal<typeof import("../../lib/elevation")>();
  return {
    ...actual,
    requestElevation,
    getElevationStatus,
  };
});

beforeEach(() => {
  requestElevation.mockReset();
  getElevationStatus.mockReset().mockResolvedValue(false);
});

afterEach(() => cleanup());

async function openDialog() {
  render(<ElevationSection />);
  fireEvent.click(screen.getByTestId("restart-elevated-button"));
  return screen.findByTestId("elevation-dialog");
}

describe("elevation explain-dialog content", () => {
  it("lists exactly what elevation enables and what never changes", async () => {
    await openDialog();

    for (const needle of [
      "other users",
      "SYSTEM services",
      "never kills",
      "standby list",
      "SafetyManager gate",
      "User Account Control",
    ]) {
      expect(document.body.textContent).toContain(needle);
    }
    const enables = screen.getByTestId("elevation-enables-list");
    expect(enables.querySelectorAll("li")).toHaveLength(2);
    const unchanged = screen.getByTestId("elevation-unchanged-list");
    expect(unchanged.querySelectorAll("li")).toHaveLength(3);
  });

  it("Cancel is the default: focused on open, closes without calling the backend", async () => {
    const dialog = await openDialog();
    const cancel = screen.getByTestId("elevation-cancel-button");
    // Default-button mechanism pinned per RangeSelector.test precedent:
    // autoFocus ownership of focus, not a re-enactment of browser internals.
    expect(document.activeElement).toBe(cancel);
    expect(dialog).toBeDefined();

    fireEvent.click(cancel);
    expect(screen.queryByTestId("elevation-dialog")).toBeNull();
    expect(requestElevation).not.toHaveBeenCalled();
  });
});

describe("structured outcome mapping", () => {
  it("declinedByUser renders a calm status line and no urgency", async () => {
    requestElevation.mockResolvedValue({ status: "declinedByUser" });
    await openDialog();
    fireEvent.click(screen.getByTestId("elevation-confirm-button"));
    const note = await screen.findByTestId("elevation-declined-note");
    expect(note.getAttribute("role")).toBe("status");
    expect(note.textContent).toContain("declined");
    // Never styled as an alert/error when the user simply said no.
    expect(note.className).not.toContain("red");
    expect(screen.queryByRole("alert")).toBeNull();
  });

  it("launched announces the handover; failed surfaces the reason as an alert", async () => {
    requestElevation.mockResolvedValueOnce({ status: "launched" });
    await openDialog();
    fireEvent.click(screen.getByTestId("elevation-confirm-button"));
    const launched = await screen.findByTestId("elevation-launched-note");
    expect(launched.textContent).toContain("elevated instance");

    cleanup(); // second scenario gets a fresh mount
    requestElevation.mockResolvedValueOnce({
      status: "failed",
      reason: "Win32 error 5",
    });
    await openDialog();
    fireEvent.click(screen.getByTestId("elevation-confirm-button"));
    const failed = await screen.findByTestId("elevation-failed-note");
    expect(failed.getAttribute("role")).toBe("alert");
    expect(failed.textContent).toContain("Win32 error 5");
  });

  it("an already-elevated session says so instead of offering a pointless UAC round-trip", async () => {
    getElevationStatus.mockResolvedValue(true);
    render(<ElevationSection />);
    const note = await screen.findByTestId("elevated-now-note");
    expect(note.textContent).toContain("Already running elevated");
  });
});
