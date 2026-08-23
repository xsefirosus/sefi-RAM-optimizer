/**
 * useHistoryRange tests (plan P2-T7): fetch on mount/range-change, live
 * append from the memory://snapshot stream, stale-response discard, and
 * honest error/loading states. Tauri `invoke`/`listen` are mocked at the
 * module boundary — no Tauri runtime needed.
 */

import { beforeEach, describe, expect, it, vi } from "vitest";
import { renderHook, waitFor, act } from "@testing-library/react";

import type { MemorySnapshot } from "../lib/types";
import type { HistoryRangeResponse, HistoryRangeSecs } from "../lib/history";
import { useHistoryRange } from "./useHistoryRange";

const h = vi.hoisted(() => ({
  invoke: vi.fn(),
  listenHandlers: [] as Array<(event: { payload: MemorySnapshot }) => void>,
}));

vi.mock("@tauri-apps/api/core", () => ({ invoke: h.invoke }));

vi.mock("@tauri-apps/api/event", () => ({
  listen: (_name: string, cb: (event: { payload: MemorySnapshot }) => void) => {
    h.listenHandlers.push(cb);
    return Promise.resolve(() => {
      const index = h.listenHandlers.indexOf(cb);
      if (index >= 0) h.listenHandlers.splice(index, 1);
    });
  },
}));

function snap(): MemorySnapshot {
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
  };
}

function response(points: HistoryRangeResponse["points"]): HistoryRangeResponse {
  return { rangeSecs: 300, points };
}

function point(tsMs: number) {
  return { tsMs, usedBytes: 8, availableBytes: 6, commitBytes: 12 };
}

beforeEach(() => {
  h.invoke.mockReset();
  h.listenHandlers.length = 0;
});

describe("useHistoryRange", () => {
  it("fetches the window once on mount and exposes its points", async () => {
    const now = Date.now();
    h.invoke.mockResolvedValueOnce(response([point(now - 2000), point(now - 1000)]));

    const { result } = renderHook(() => useHistoryRange(300));

    expect(result.current.loading).toBe(true);
    await waitFor(() => expect(result.current.loading).toBe(false));

    expect(h.invoke).toHaveBeenCalledWith("history_range", { rangeSecs: 300 });
    expect(result.current.error).toBeNull();
    expect(result.current.points).not.toBeNull();
    expect(result.current.points!).toHaveLength(2);
  });

  it("refetches when the range changes and paints the new window", async () => {
    h.invoke
      .mockResolvedValueOnce(response([point(Date.now() - 1000)]))
      .mockResolvedValueOnce({
        rangeSecs: 3600,
        points: [point(Date.now() - 500), point(Date.now() - 400)],
      });

    const { result, rerender } = renderHook(({ range }) => useHistoryRange(range), {
      initialProps: { range: 300 as HistoryRangeSecs },
    });
    await waitFor(() => expect(result.current.loading).toBe(false));
    expect(result.current.points!).toHaveLength(1);

    rerender({ range: 3600 as const });
    await waitFor(() =>
      expect(h.invoke).toHaveBeenLastCalledWith("history_range", { rangeSecs: 3600 }),
    );
    await waitFor(() => expect(result.current.points!).toHaveLength(2));
  });

  it("appends live samples from memory://snapshot between fetches", async () => {
    const now = Date.now();
    h.invoke.mockResolvedValueOnce(
      response([point(now - 2000), point(now - 1000)]),
    );

    const { result } = renderHook(() => useHistoryRange(300));
    await waitFor(() => expect(result.current.loading).toBe(false));
    expect(result.current.points!).toHaveLength(2);

    // The sampler emits a snapshot; the hook stamps it with wall-clock ms.
    act(() => {
      for (const handler of [...h.listenHandlers]) handler({ payload: snap() });
    });

    await waitFor(() => expect(result.current.points!).toHaveLength(3));
    const points = result.current.points!;
    expect(points[points.length - 1]!.tsMs).toBeGreaterThanOrEqual(now);
    expect(points[points.length - 1]!.usedBytes / 1024 ** 3).toBeCloseTo(10, 5);
  });

  it("discards a stale response that resolves after a range switch", async () => {
    let resolveSlow!: (value: HistoryRangeResponse) => void;
    h.invoke.mockImplementationOnce(
      () => new Promise<HistoryRangeResponse>((resolve) => { resolveSlow = resolve; }),
    );
    h.invoke.mockResolvedValueOnce(
      response([point(Date.now()), point(Date.now() + 1)]),
    );

    const { result, rerender } = renderHook(({ range }) => useHistoryRange(range), {
      initialProps: { range: 300 as HistoryRangeSecs },
    });

    rerender({ range: 3600 as const });
    await waitFor(() => expect(result.current.loading).toBe(false));
    expect(result.current.points!).toHaveLength(2);

    // The slow 300 s answer finally lands — it must NOT overwrite the
    // already-painted 3600 s window.
    resolveSlow(response([point(Date.now() - 9999)]));
    await waitFor(() => expect(h.invoke).toHaveBeenCalledTimes(2));
    expect(result.current.points!).toHaveLength(2);
  });

  it("surfaces fetch errors and stops loading", async () => {
    h.invoke.mockRejectedValueOnce(new Error("boom"));

    const { result } = renderHook(() => useHistoryRange(300));
    await waitFor(() => expect(result.current.error).toBe("boom"));
    expect(result.current.loading).toBe(false);
    expect(result.current.points).toBeNull();
  });
});
