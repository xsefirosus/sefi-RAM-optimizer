/**
 * HistoryExport contract tests (plan P1.1 Step 5).
 *
 * Covers:
 * - pure serializers (CSV header/rows, GB conversion, ISO column)
 * - JSON pretty-printed wire
 * - filename shape sefiram-history-<range>s-<iso>.csv/.json
 * - component: buttons disabled when empty, aria-busy while serializing,
 *   Blob+URL.createObjectURL+anchor download, honest empty-state, WCAG AA
 *   group label + focus rings, Fluent dark disabled opacity.
 */

import { describe, expect, it, vi, beforeEach, afterEach } from "vitest";
import { render, fireEvent, screen, act } from "@testing-library/react";

import {
  HistoryExport,
  historyToCsv,
  historyToJson,
  historyFilename,
  HISTORY_CSV_HEADER,
} from "./HistoryExport";
import type { HistoryPointDto } from "../../lib/history";

const GIB = 1024 ** 3;

function point(tsMs: number, usedGb: number, availGb: number, commitGb: number): HistoryPointDto {
  return {
    tsMs,
    usedBytes: usedGb * GIB,
    availableBytes: availGb * GIB,
    commitBytes: commitGb * GIB,
  };
}

describe("historyFilename", () => {
  it("matches sefiram-history-<range>s-<iso>.csv shape", () => {
    const d = new Date("2026-08-29T12:34:56.789Z");
    const name = historyFilename(300, d, "csv");
    expect(name).toBe("sefiram-history-300s-2026-08-29T12-34-56.789Z.csv");
  });

  it("produces .json sibling with same range", () => {
    const d = new Date("2026-08-29T00:00:00.000Z");
    const name = historyFilename(3600, d, "json");
    expect(name).toBe("sefiram-history-3600s-2026-08-29T00-00-00.000Z.json");
  });

  it("encodes every HISTORY_RANGES range", () => {
    const d = new Date("2026-01-01T00:00:00.000Z");
    for (const secs of [300, 1800, 3600, 21600, 86400] as const) {
      expect(historyFilename(secs, d, "csv")).toContain(`${secs}s-`);
    }
  });
});

describe("historyToCsv", () => {
  it("emits header ts_ms,iso,used_gb,available_gb,commit_gb", () => {
    const csv = historyToCsv([]);
    expect(csv.split("\n")[0]).toBe(HISTORY_CSV_HEADER);
    expect(HISTORY_CSV_HEADER).toBe("ts_ms,iso,used_gb,available_gb,commit_gb");
  });

  it("serializes rows with ms, iso, and GB to 6 decimals", () => {
    const ts = Date.UTC(2026, 7, 29, 12, 0, 0);
    const pts = [point(ts, 8, 6.5, 12.25)];
    const csv = historyToCsv(pts);
    const lines = csv.split("\n");
    expect(lines).toHaveLength(2);
    const cols = lines[1]!.split(",");
    expect(cols[0]).toBe(String(ts));
    expect(cols[1]).toBe(new Date(ts).toISOString());
    expect(cols[2]).toBe((8).toFixed(6));
    expect(cols[3]).toBe((6.5).toFixed(6));
    expect(cols[4]).toBe((12.25).toFixed(6));
  });

  it("handles multiple points oldest→newest", () => {
    const base = Date.UTC(2026, 0, 1);
    const pts = [point(base, 1, 2, 3), point(base + 1000, 4, 5, 6)];
    const lines = historyToCsv(pts).split("\n");
    expect(lines).toHaveLength(3);
    expect(lines[1]!.startsWith(String(base))).toBe(true);
    expect(lines[2]!.startsWith(String(base + 1000))).toBe(true);
  });
});

describe("historyToJson", () => {
  it("is pretty-printed JSON wire with rangeSecs and points", () => {
    const pts = [point(1_700_000_000_000, 10, 5, 12)];
    const json = historyToJson(pts, 300);
    const parsed = JSON.parse(json);
    expect(parsed.rangeSecs).toBe(300);
    expect(parsed.points).toHaveLength(1);
    expect(parsed.points[0].tsMs).toBe(1_700_000_000_000);
    // pretty-printed: contains newline + 2-space indent
    expect(json).toContain('\n  "rangeSecs"');
  });
});

describe("HistoryExport component", () => {
  let createObjectURLSpy: ReturnType<typeof vi.spyOn>;
  let clickSpy: ReturnType<typeof vi.spyOn>;

  beforeEach(() => {
    vi.useFakeTimers({ shouldAdvanceTime: true });
    createObjectURLSpy = vi.spyOn(URL, "createObjectURL").mockReturnValue("blob:fake-url");
    vi.spyOn(URL, "revokeObjectURL").mockImplementation(() => {});
    // Capture anchor click — keep DOM append behavior real so testing-library render stays intact
    clickSpy = vi.spyOn(HTMLAnchorElement.prototype, "click").mockImplementation(function (this: HTMLAnchorElement) {
      // jsdom click mock — no-op, we assert spy called
    });
  });

  afterEach(() => {
    vi.restoreAllMocks();
    vi.useRealTimers();
    document.body.innerHTML = "";
  });

  it("renders CSV + JSON buttons inside Export history group", () => {
    const pts = [point(Date.now(), 8, 4, 10)];
    render(<HistoryExport points={pts} rangeSecs={300} />);
    expect(screen.getByRole("group", { name: "Export history" })).toBeTruthy();
    expect(screen.getByTestId("history-export-csv")).toBeTruthy();
    expect(screen.getByTestId("history-export-json")).toBeTruthy();
    expect(screen.getByLabelText("Export history as CSV")).toBeTruthy();
    expect(screen.getByLabelText("Export history as JSON")).toBeTruthy();
  });

  it("disables both buttons when points empty and shows honest empty-state", () => {
    render(<HistoryExport points={[]} rangeSecs={300} />);
    const csvBtn = screen.getByTestId("history-export-csv") as HTMLButtonElement;
    const jsonBtn = screen.getByTestId("history-export-json") as HTMLButtonElement;
    expect(csvBtn.disabled).toBe(true);
    expect(jsonBtn.disabled).toBe(true);
    expect(csvBtn.title).toMatch(/No samples/);
    // sr-only honest empty-state
    expect(document.body.textContent).toMatch(/nothing to export/);
  });

  it("disables when points is null", () => {
    render(<HistoryExport points={null} rangeSecs={300} />);
    expect((screen.getByTestId("history-export-csv") as HTMLButtonElement).disabled).toBe(true);
  });

  it("enables buttons when points non-empty", () => {
    const pts = [point(Date.now(), 8, 4, 10)];
    render(<HistoryExport points={pts} rangeSecs={300} />);
    expect((screen.getByTestId("history-export-csv") as HTMLButtonElement).disabled).toBe(false);
    expect((screen.getByTestId("history-export-json") as HTMLButtonElement).disabled).toBe(false);
  });

  it("sets aria-busy while serializing CSV and triggers Blob download with correct filename", async () => {
    const pts = [point(1_700_000_000_000, 8, 4, 10)];
    render(<HistoryExport points={pts} rangeSecs={1800} />);

    const csvBtn = screen.getByTestId("history-export-csv");
    // Spy on Blob construction via createObjectURL arg? Check Blob was created by inspecting createObjectURL call's Blob type via original
    // We assert createObjectURL called and anchor download contains range + .csv
    let capturedAnchor: HTMLAnchorElement | null = null;
    const origCreate = document.createElement.bind(document);
    vi.spyOn(document, "createElement").mockImplementation(((tag: string) => {
      const el = origCreate(tag as never) as unknown as HTMLAnchorElement;
      if (tag === "a") capturedAnchor = el;
      return el as unknown as HTMLElement;
    }) as never);

    fireEvent.click(csvBtn);

    // Immediately after click, the clicked button should be aria-busy
    expect(csvBtn.getAttribute("aria-busy")).toBe("true");
    // group also aria-busy
    expect(screen.getByRole("group", { name: "Export history" }).getAttribute("aria-busy")).toBe("true");

    expect(createObjectURLSpy).toHaveBeenCalledTimes(1);
    const blobArg = (createObjectURLSpy.mock.calls[0]![0] as Blob);
    expect(blobArg).toBeInstanceOf(Blob);
    expect(blobArg.type).toBe("text/csv;charset=utf-8");
    // Anchor download filename shape
    expect(capturedAnchor).toBeTruthy();
    expect(capturedAnchor!.download).toMatch(/^sefiram-history-1800s-.*\.csv$/);
    expect(capturedAnchor!.download).toContain("1800s-");

    // Blob size non-empty and header check via pure serializer (avoids jsdom Blob.text gaps)
    expect(blobArg.size).toBeGreaterThan(0);
    expect(historyToCsv(pts).split("\n")[0]).toBe(HISTORY_CSV_HEADER);

    // After timeout, aria-busy resets
    act(() => {
      vi.advanceTimersByTime(200);
    });
    expect(csvBtn.getAttribute("aria-busy")).toBe("false");

    expect(clickSpy).toHaveBeenCalled();
  });

  it("triggers JSON download with application/json mime and pretty-printed wire", async () => {
    const pts = [point(1_700_000_000_000, 8, 4, 10), point(1_700_000_001_000, 9, 3, 11)];
    render(<HistoryExport points={pts} rangeSecs={300} />);

    let capturedAnchor: HTMLAnchorElement | null = null;
    const origCreate = document.createElement.bind(document);
    vi.spyOn(document, "createElement").mockImplementation(((tag: string) => {
      const el = origCreate(tag as never) as unknown as HTMLAnchorElement;
      if (tag === "a") capturedAnchor = el;
      return el as unknown as HTMLElement;
    }) as never);

    const jsonBtn = screen.getByTestId("history-export-json");
    fireEvent.click(jsonBtn);

    expect(jsonBtn.getAttribute("aria-busy")).toBe("true");
    expect(createObjectURLSpy).toHaveBeenCalledTimes(1);
    const blob = createObjectURLSpy.mock.calls[0]![0] as Blob;
    expect(blob.type).toBe("application/json;charset=utf-8");
    expect(capturedAnchor!.download).toMatch(/^sefiram-history-300s-.*\.json$/);

    expect(blob.size).toBeGreaterThan(0);
    const jsonText = historyToJson(pts, 300);
    const parsed = JSON.parse(jsonText);
    expect(parsed.rangeSecs).toBe(300);
    expect(parsed.points).toHaveLength(2);
    expect(jsonText).toContain('\n  "rangeSecs"');

    act(() => {
      vi.advanceTimersByTime(200);
    });
    expect(jsonBtn.getAttribute("aria-busy")).toBe("false");
  });

  it("has WCAG AA visible focus rings and Fluent dark disabled state", () => {
    const pts = [point(Date.now(), 8, 4, 10)];
    const { container } = render(<HistoryExport points={pts} rangeSecs={300} />);
    const csvBtn = container.querySelector('[data-testid="history-export-csv"]') as HTMLElement;
    expect(csvBtn.className).toContain("focus-visible:outline");
    expect(csvBtn.className).toContain("disabled:opacity-50");
    expect(csvBtn.className).toContain("border-white/10");
    expect(csvBtn.className).toContain("bg-white/");
  });
});
