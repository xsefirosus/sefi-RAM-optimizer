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

import { UPlotChart } from "./UPlotChart";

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
    const host = view.container.firstElementChild as HTMLElement;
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
    const host = view.container.firstElementChild as HTMLElement;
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
});
