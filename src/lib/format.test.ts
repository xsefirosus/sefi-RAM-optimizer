import { describe, expect, it } from "vitest";
import { DASH, formatBytes, formatCpu, formatGb, formatPercent, ratioPercent } from "./format";

describe("format helpers", () => {
  it("formatGb uses em dash for null", () => {
    expect(formatGb(null)).toBe(DASH);
    expect(formatGb(undefined)).toBe(DASH);
  });

  it("formatGb renders GB with 2 decimals", () => {
    expect(formatGb(8 * 1024 ** 3)).toBe("8.00 GB");
  });

  it("formatBytes adapts units and uses dash for null", () => {
    expect(formatBytes(null)).toBe(DASH);
    expect(formatBytes(512)).toBe("512 B");
    expect(formatBytes(1536)).toBe("1.5 KB");
    expect(formatBytes(100 * 1024 ** 2)).toBe("100.0 MB");
    expect(formatBytes(2 * 1024 ** 3)).toBe("2.00 GB");
  });

  it("formatPercent uses dash for null/NaN and one decimal otherwise", () => {
    expect(formatPercent(null)).toBe(DASH);
    expect(formatPercent(Number.NaN)).toBe(DASH);
    expect(formatPercent(41.666)).toBe("41.7%");
  });

  it("formatCpu uses dash for null", () => {
    expect(formatCpu(null)).toBe(DASH);
    expect(formatCpu(12.345)).toBe("12.3%");
  });

  it("ratioPercent returns null on zero total or null inputs", () => {
    expect(ratioPercent(5, 0)).toBeNull();
    expect(ratioPercent(null, 100)).toBeNull();
    expect(ratioPercent(50, 100)).toBe(50);
  });
});
