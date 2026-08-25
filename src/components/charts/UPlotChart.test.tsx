/**
 * UPlotChart contract tests (plan P2-T7).
 *
 * uPlot is mocked with a recording fake because jsdom has no canvas 2D
 * context. The fake preserves exactly what these tests own: instance
 * lifecycle (one constructor call, one destroy), imperative updates
 * (setData without re-mounting), and resize plumbing (setSize in place).
 *
 * The stress test measures wall time of 300 sequential data updates through
 * React + the fake. That number is honest about WHAT it measures: wrapper
 * overhead, not canvas rendering. Real-CPU observation stays a manual,
 * on-host verification item and is reported as PENDING there.
 */

import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { render } from "@testing-library/react";
import UplotDefault from "uplot";
import type { AlignedData } from "uplot";

import { buildChartOptions, memoryYRange, UPlotChart } from "./UPlotChart";

interface FakeInstance {
  opts: unknown;
  data: unknown;
  root: HTMLDivElement;
  setDataCount: number;
  setSizeCalls: Array<{ width: number; height: number }>;
  destroyCount: number;
}

interface FakeCtor {
  new (opts: unknown, data?: unknown, targ?: HTMLElement): FakeInstance;
  instances: FakeInstance[];
}

// The fake is defined inside vi.mock so the hoisted factory owns it; the
// class exposes a static registry for assertions.
vi.mock("uplot", () => {
  class FakeUPlot {
    static instances: FakeUPlot[] = [];
    opts: unknown;
    data: unknown;
    root: HTMLDivElement;
    setDataCount = 0;
    setSizeCalls: Array<{ width: number; height: number }> = [];
    destroyCount = 0;
    constructor(opts: unknown, data?: unknown, targ?: HTMLElement) {
      this.opts = opts;
      this.data = data;
      this.root = document.createElement("div");
      this.root.className = "fake-uplot-root";
      if (targ) targ.appendChild(this.root);
      FakeUPlot.instances.push(this);
    }
    setData(data: unknown) {
      this.data = data;
      this.setDataCount += 1;
    }
    setSize(size: { width: number; height: number }) {
      this.setSizeCalls.push(size);
    }
    destroy() {
      this.destroyCount += 1;
      this.root.remove();
    }
  }
  return { default: FakeUPlot };
});

/** The mocked module's default export IS the fake class. */
function fakeCtor(): FakeCtor {
  return UplotDefault as unknown as FakeCtor;
}

beforeEach(() => {
  fakeCtor().instances.length = 0;
});

afterEach(() => {
  document.body.innerHTML = "";
});

function aligned(points: number, seed = 0): AlignedData {
  const xs = Array.from({ length: points }, (_, i) => 1_700_000_040_000 + i * 1000);
  const used = xs.map((_, i) => 8 + ((i + seed) % 5));
  const available = xs.map(() => 6.5);
  const commit = xs.map((_, i) => 12 + ((i + seed) % 3));
  return [xs, used, available, commit];
}

describe("UPlotChart", () => {
  it("creates exactly ONE uPlot instance and updates imperatively via setData", () => {
    const Ctor = fakeCtor();
    const view = render(<UPlotChart data={aligned(10)} ariaLabel="chart" />);

    expect(Ctor.instances).toHaveLength(1);
    const inst = Ctor.instances[0]!;
    expect(inst.setDataCount).toBe(0); // initial data went through the constructor

    view.rerender(<UPlotChart data={aligned(11)} />);
    view.rerender(<UPlotChart data={aligned(12)} />);

    expect(Ctor.instances).toHaveLength(1); // still the same instance
    expect(inst.destroyCount).toBe(0);
    expect(inst.setDataCount).toBe(2); // two live samples → two setData calls

    // Options object identity never changes after mount (built once).
    const optsBefore = inst.opts;
    view.rerender(<UPlotChart data={aligned(13)} />);
    expect(inst.opts).toBe(optsBefore);
    expect(Ctor.instances).toHaveLength(1);
  });

  it("keeps container child count stable across many updates (no re-mount)", () => {
    const Ctor = fakeCtor();
    const view = render(<UPlotChart data={aligned(10)} />);
    const host = view.container.querySelector(
      '[data-testid="uplot-chart-host"]',
    ) as HTMLElement;
    const before = host.childElementCount;

    for (let i = 0; i < 20; i++) {
      view.rerender(<UPlotChart data={aligned(11 + i, i)} />);
    }

    expect(host.childElementCount).toBe(before);
    expect(before).toBeGreaterThanOrEqual(1); // the plot root lives inside
    expect(Ctor.instances).toHaveLength(1);
  });

  it("destroys the plot exactly once on unmount", () => {
    const Ctor = fakeCtor();
    const view = render(<UPlotChart data={aligned(5)} />);
    const host = view.container.querySelector(
      '[data-testid="uplot-chart-host"]',
    ) as HTMLElement;
    const inst = Ctor.instances[0]!;

    view.unmount();

    expect(inst.destroyCount).toBe(1);
    expect(host.childElementCount).toBe(0);
  });

  it("resizes in place via ResizeObserver instead of rebuilding", () => {
    class ROStub {
      static latest: ROStub | null = null;
      cb: ResizeObserverCallback;
      constructor(cb: ResizeObserverCallback) {
        this.cb = cb;
        ROStub.latest = this;
      }
      observe() {}
      unobserve() {}
      disconnect() {}
    }
    (globalThis as { ResizeObserver?: unknown }).ResizeObserver = ROStub;

    try {
      const Ctor = fakeCtor();
      const view = render(<UPlotChart data={aligned(5)} height={200} />);
      const stub = ROStub.latest!;
      expect(stub).toBeTruthy();

      stub.cb(
        [{ contentRect: { width: 640, height: 200 } }] as unknown as ResizeObserverEntry[],
        stub as unknown as ResizeObserver,
      );

      const inst = Ctor.instances[0]!;
      expect(Ctor.instances).toHaveLength(1);
      expect(inst.setSizeCalls).toEqual([{ width: 640, height: 200 }]);
      view.unmount();
    } finally {
      delete (globalThis as { ResizeObserver?: unknown }).ResizeObserver;
    }
  });

  it("applies 300 sequential sample updates to a single instance (wall time logged honestly)", () => {
    const Ctor = fakeCtor();
    const view = render(<UPlotChart data={aligned(10)} />);

    const start = performance.now();
    for (let i = 0; i < 300; i++) {
      view.rerender(<UPlotChart data={aligned(11 + i, i)} />);
    }
    const elapsedMs = performance.now() - start;

    console.info(
      `[P2-T7 stress] 300 rerenders -> ${elapsedMs.toFixed(1)} ms total ` +
        `(${(elapsedMs / 300).toFixed(3)} ms/update) through React + mocked uPlot. ` +
        "Measures wrapper overhead only; canvas rendering NOT included.",
    );

    const inst = Ctor.instances[0]!;
    expect(Ctor.instances).toHaveLength(1);
    expect(inst.destroyCount).toBe(0);
    expect(inst.setDataCount).toBe(300);
  });

  it("renders a legend slot BEFORE the plot host and relocates the uPlot legend there via opts.legend.mount", () => {
    const Ctor = fakeCtor();
    const view = render(<UPlotChart data={aligned(5)} />);

    const slot = view.container.querySelector(
      '[data-testid="uplot-legend-slot"]',
    ) as HTMLElement;
    const host = view.container.querySelector(
      '[data-testid="uplot-chart-host"]',
    ) as HTMLElement;
    expect(slot).toBeTruthy();
    expect(host).toBeTruthy();
    // Structural non-overlap guarantee: the legend row lives above the plot
    // box in document order, so it can never paint over plot internals.
    expect(
      slot.compareDocumentPosition(host) & Node.DOCUMENT_POSITION_FOLLOWING,
    ).toBeTruthy();

    // uPlot calls legend.mount(self, legendTable) exactly once at construction;
    // our implementation must move that node into the slot, out of the plot root.
    const inst = Ctor.instances[0]! as unknown as {
      opts: {
        legend: {
          show: boolean;
          mount: (self: unknown, el: HTMLElement) => void;
        };
      };
    };
    expect(inst.opts.legend.show).toBe(true);
    expect(typeof inst.opts.legend.mount).toBe("function");

    const table = document.createElement("table");
    table.className = "u-legend";
    inst.opts.legend.mount(null, table);
    expect(slot.contains(table)).toBe(true);
    expect(host.contains(table)).toBe(false);
  });

  it("reserves the full chart box: host carries an explicit pixel height and options pass height through", () => {
    const Ctor = fakeCtor();
    const view = render(<UPlotChart data={aligned(5)} height={180} />);
    const host = view.container.querySelector(
      '[data-testid="uplot-chart-host"]',
    ) as HTMLElement;

    // Explicit box height keeps everything below the chart (caption) in normal
    // flow AFTER the reserved area; uPlot draws its bottom axis gutter inside.
    expect(host.style.height).toBe("180px");

    const inst = Ctor.instances[0]! as unknown as { opts: { height: number } };
    expect(inst.opts.height).toBe(180);
  });
});

describe("memoryYRange (commit-aware nice-step scale)", () => {
  it.each([
    [30, 30], // commit on 16 GB machine w/ pagefile → step 10 GB
    [11.3, 15], // used-only scenario → step 5 GB
    [5.4, 6], // step 2 GB
    [1.2, 1.5], // rough step 0.3 → next nice 0.5
    [0.05, 0.06],
  ])("ceil(%s GB) lands on a nice tick at %s with zero baseline", (max, top) => {
    const [min, rangeTop] = memoryYRange(null, 0, max);
    expect(min).toBe(0); // honest zero-based memory scale
    expect(rangeTop).toBe(top);
    // tightness: one step down would clip the data
    expect(rangeTop).toBeGreaterThanOrEqual(max);
  });

  it("degrades empty/non-finite data to a minimal valid range instead of NaN", () => {
    expect(memoryYRange(null, Number.NaN, Number.NaN)).toEqual([0, 1]);
    expect(memoryYRange(null, null as unknown as number, null as unknown as number)).toEqual([0, 1]);
  });

  it("is wired into buildChartOptions as the y-scale range function", () => {
    expect(typeof memoryYRange).toBe("function");
    const opts = buildChartOptions(600, 220);
    expect(opts.scales?.y?.range).toBe(memoryYRange);
  });
});
