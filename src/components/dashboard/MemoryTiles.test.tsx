import { describe, expect, it } from "vitest";
import { render } from "@testing-library/react";
import { MemoryTiles } from "./MemoryTiles";
import type { MemorySnapshot } from "../../lib/types";

function snap(over: Partial<MemorySnapshot> = {}): MemorySnapshot {
  return {
    totalPhysicalBytes: 16 * 1024 ** 3,
    usedPhysicalBytes: 10 * 1024 ** 3,
    availablePhysicalBytes: 6 * 1024 ** 3,
    freePhysicalBytes: null,
    activeBytes: null,
    standbyBytes: null,
    modifiedBytes: null,
    zeroedBytes: null,
    commitUsageBytes: 12 * 1024 ** 3,
    commitLimitBytes: 20 * 1024 ** 3,
    commitPercentage: 60,
    pagefileUsagePercentage: null,
    pagedPoolBytes: null,
    nonpagedPoolBytes: null,
    systemCacheBytes: null,
    pageFaultsPerSec: null,
    hardPageFaultsPerSec: null,
    ...over,
  };
}

describe("MemoryTiles", () => {
  it("renders GB and % with em dash for none", () => {
    const { container, getByText } = render(<MemoryTiles snapshot={snap()} />);
    expect(getByText("16.00 GB")).toBeTruthy();
    expect(getByText("10.00 GB")).toBeTruthy();
    expect(getByText("6.00 GB")).toBeTruthy();
    // commit shows usage / limit
    expect(container.textContent).toContain("60.0%");
  });

  it("renders em dash when null snapshot", () => {
    const { container } = render(<MemoryTiles snapshot={null} />);
    expect(container.textContent).toContain("—");
  });

  it("falls back to derived commit percent when null", () => {
    const { container } = render(<MemoryTiles snapshot={snap({ commitPercentage: null })} />);
    // 12/20 = 60%
    expect(container.textContent).toContain("60.0%");
  });

  it("shows em dash when commit limit zero", () => {
    const { container } = render(
      <MemoryTiles snapshot={snap({ commitUsageBytes: 0, commitLimitBytes: 0, commitPercentage: null })} />,
    );
    expect(container.textContent).toContain("—");
  });
});
