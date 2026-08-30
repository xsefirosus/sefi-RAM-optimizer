/**
 * Toast interactive actions — Step 7 (spec Section 22 + design polish).
 *
 * Seams under test (pre-agreed, contract-first):
 * 1. Event seam — ToastCenter subscribes to `notifications://toast` via `listen`, renders acrylic stack
 * 2. ToastItem actions — [Optimize Now] → `optimize_manual`/`optimize_smart` (runManualOptimization), [Ignore] → ignore_notification(kind), [Don't show again] → dont_show_again_notification(kind)
 * 3. Auto-dismiss 6s, cap 5, manual dismiss via ×
 * 4. WCAG AA: role=status aria-live polite, visible focus rings, Fluent acrylic bg-white/[0.06] backdrop-blur-xl
 * 5. Reduced-motion: slide animation collapses (motion-reduce:animate-none)
 * 6. lib/notifications trust-boundary — isNotificationKindWire + payload shape
 */

import { describe, expect, it, vi, beforeEach, afterEach } from "vitest";
import { cleanup, render, screen, fireEvent, act, waitFor } from "@testing-library/react";
import "@testing-library/jest-dom/vitest";

const h = vi.hoisted(() => ({
  invoke: vi.fn(),
  listen: vi.fn(),
  fakeHandlers: [] as Array<(e: { payload: unknown }) => void>,
}));

vi.mock("@tauri-apps/api/core", () => ({ invoke: h.invoke }));
vi.mock("@tauri-apps/api/event", () => ({
  listen: h.listen,
}));

import { ToastCenter } from "./ToastCenter";
import { ToastItem } from "./ToastItem";
import { isNotificationKindWire, TOAST_EVENT } from "../../lib/notifications";

const payloadHigh = {
  kind: "highPressure" as const,
  title: "High Memory Pressure",
  body: "Your system has been under high memory pressure for 45 seconds.\n\nRAM: 15.4 / 16 GB\nAvailable: 620 MB\n\n[Optimize Now]\n[Ignore]",
};
const payloadDone = {
  kind: "optimizationDone" as const,
  title: "Optimization Completed",
  body: "SefiRAM released 128 MB of RAM.",
};

function installListenMock() {
  h.fakeHandlers = [];
  h.listen.mockImplementation((_event: string, cb: (e: { payload: unknown }) => void) => {
    h.fakeHandlers.push(cb);
    return Promise.resolve(() => {});
  });
}

function emit(payload: unknown) {
  for (const cb of h.fakeHandlers) cb({ payload });
}

beforeEach(() => {
  h.invoke.mockReset();
  h.listen.mockReset();
  h.fakeHandlers = [];
  h.invoke.mockImplementation((cmd: string) => {
    if (cmd === "optimize_manual") return Promise.resolve({ kind: "report", report: { optimizedCount: 0, optimized: [], skipped: [], sustainedRecoveredBytes: 0, honestOutcome: "minimal", before: { availableBytes: 0, commitBytes: 0, pressure: "HIGH" }, after: { availableBytes: 0, commitBytes: 0, pressure: "HIGH" } } });
    if (cmd === "ignore_notification") return Promise.resolve();
    if (cmd === "dont_show_again_notification") return Promise.resolve();
    return Promise.resolve(null);
  });
  installListenMock();
});

afterEach(() => {
  cleanup();
  vi.useRealTimers();
  vi.clearAllTimers();
});

// ── lib unit ───────────────────────────────────────────────────────────────────

describe("notifications lib — trust boundary", () => {
  it("isNotificationKindWire validates wire names (no new strings invented)", () => {
    expect(isNotificationKindWire("highPressure")).toBe(true);
    expect(isNotificationKindWire("criticalPressure")).toBe(true);
    expect(isNotificationKindWire("abnormalGrowth")).toBe(true);
    expect(isNotificationKindWire("optimizationDone")).toBe(true);
    expect(isNotificationKindWire("sometimes")).toBe(false);
    expect(isNotificationKindWire("")).toBe(false);
  });

  it("event name is notifications://toast (single source with notify.rs TOAST_EVENT)", () => {
    expect(TOAST_EVENT).toBe("notifications://toast");
  });
});

// ── ToastCenter seams ──────────────────────────────────────────────────────────

describe("ToastCenter — event seam + acrylic stack", () => {
  it("subscribes to notifications://toast on mount and renders region aria-live polite", async () => {
    render(<ToastCenter />);
    await act(async () => { await Promise.resolve(); });
    expect(h.listen).toHaveBeenCalledWith(TOAST_EVENT, expect.any(Function));
    // no toasts yet → no region
    expect(screen.queryByTestId("toast-center")).not.toBeInTheDocument();
    // emit one → region appears polite
    await act(async () => { emit(payloadHigh); });
    await waitFor(() => expect(screen.getByTestId("toast-center")).toBeDefined());
    const region = screen.getByTestId("toast-center");
    expect(region.getAttribute("role")).toBe("region");
    expect(region.getAttribute("aria-live")).toBe("polite");
    expect(region.getAttribute("aria-label")).toBe("Notifications");
  });

  it("renders Fluent acrylic item with role=status aria-live polite and slide animation", async () => {
    render(<ToastCenter />);
    await act(async () => { await Promise.resolve(); });
    await act(async () => { emit(payloadHigh); });
    await waitFor(() => expect(screen.getAllByTestId(/toast-item-/).length).toBe(1));
    const item = screen.getByTestId(/toast-item-/);
    expect(item.getAttribute("role")).toBe("status");
    expect(item.getAttribute("aria-live")).toBe("polite");
    expect(item.getAttribute("aria-atomic")).toBe("true");
    // Fluent acrylic recipe
    expect(item.className).toContain("bg-white/[0.06]");
    expect(item.className).toContain("backdrop-blur-xl");
    expect(item.className).toContain("border-white/10");
    // reduced-motion disables slide
    expect(item.className).toContain("motion-reduce:animate-none");
    expect(item.textContent).toContain("High Memory Pressure");
    expect(item.textContent).toContain("Available: 620 MB");
  });

  it("auto-dismisses after 6s (and manual × dismiss)", async () => {
    vi.useFakeTimers();
    render(<ToastCenter />);
    await act(async () => {
      await Promise.resolve();
    });
    await act(async () => {
      emit(payloadHigh);
    });
    expect(screen.getAllByTestId(/toast-item-/).length).toBe(1);
    const id = screen.getAllByTestId(/toast-item-/)[0]!.getAttribute("data-testid")!.replace("toast-item-", "");
    // before 6s still visible
    await act(async () => {
      vi.advanceTimersByTime(5999);
    });
    expect(screen.getAllByTestId(/toast-item-/).length).toBe(1);
    // at 6s gone
    await act(async () => {
      vi.advanceTimersByTime(1);
    });
    expect(screen.queryByTestId(`toast-item-${id}`)).toBeNull();

    // manual dismiss via ×
    await act(async () => {
      emit(payloadHigh);
    });
    expect(screen.getAllByTestId(/toast-item-/).length).toBe(1);
    const id2 = screen.getAllByTestId(/toast-item-/)[0]!.getAttribute("data-testid")!.replace("toast-item-", "");
    const dismissBtn = screen.getByTestId(`toast-dismiss-${id2}`);
    expect(dismissBtn.getAttribute("aria-label")).toBe("Dismiss notification");
    fireEvent.click(dismissBtn);
    expect(screen.queryByTestId(`toast-item-${id2}`)).toBeNull();
    vi.useRealTimers();
  });

  it("caps at 5 visible toasts", async () => {
    render(<ToastCenter />);
    await act(async () => { await Promise.resolve(); });
    for (let i = 0; i < 7; i++) {
      await act(async () => { emit({ ...payloadHigh, title: `Title ${i}` }); });
    }
    await waitFor(() => expect(screen.getAllByTestId(/toast-item-/).length).toBe(5));
  });
});

// ── ToastItem actions ──────────────────────────────────────────────────────────

describe("ToastItem — real actions wired (no placeholders)", () => {
  it("Optimize Now calls runManualOptimization (invoke optimize_manual) and dismisses", async () => {
    render(<ToastCenter />);
    await act(async () => { await Promise.resolve(); });
    await act(async () => { emit(payloadHigh); });
    await waitFor(() => expect(screen.getAllByTestId(/toast-item-/).length).toBe(1));
    const id = screen.getAllByTestId(/toast-item-/)[0]!.getAttribute("data-testid")!.replace("toast-item-", "");
    const btn = screen.getByTestId(`toast-optimize-${id}`);
    expect(btn.textContent).toBe("Optimize Now");
    expect(btn.className).toContain("focus-visible:ring");
    await act(async () => { fireEvent.click(btn); });
    await waitFor(() => expect(h.invoke).toHaveBeenCalledWith("optimize_manual", expect.any(Object)));
    // dismissed after optimize
    await waitFor(() => expect(screen.queryByTestId(`toast-item-${id}`)).toBeNull());
  });

  it("Ignore calls ignore_notification(kind) with wire name and dismisses", async () => {
    render(<ToastCenter />);
    await act(async () => { await Promise.resolve(); });
    await act(async () => { emit(payloadHigh); });
    await waitFor(() => expect(screen.getAllByTestId(/toast-item-/).length).toBe(1));
    const id = screen.getAllByTestId(/toast-item-/)[0]!.getAttribute("data-testid")!.replace("toast-item-", "");
    const btn = screen.getByTestId(`toast-ignore-${id}`);
    expect(btn.className).toContain("focus-visible:ring");
    await act(async () => { fireEvent.click(btn); });
    await waitFor(() => expect(h.invoke).toHaveBeenCalledWith("ignore_notification", { kind: "highPressure" }));
    await waitFor(() => expect(screen.queryByTestId(`toast-item-${id}`)).toBeNull());
  });

  it("Don't show again calls dont_show_again_notification(kind) and persists", async () => {
    render(<ToastCenter />);
    await act(async () => { await Promise.resolve(); });
    await act(async () => { emit(payloadHigh); });
    await waitFor(() => expect(screen.getAllByTestId(/toast-item-/).length).toBe(1));
    const id = screen.getAllByTestId(/toast-item-/)[0]!.getAttribute("data-testid")!.replace("toast-item-", "");
    const btn = screen.getByTestId(`toast-dont-${id}`);
    expect(btn.textContent).toBe("Don't show again");
    expect(btn.className).toContain("focus-visible:ring");
    await act(async () => { fireEvent.click(btn); });
    await waitFor(() => expect(h.invoke).toHaveBeenCalledWith("dont_show_again_notification", { kind: "highPressure" }));
    await waitFor(() => expect(screen.queryByTestId(`toast-item-${id}`)).toBeNull());
  });

  it("optimizationDone toast hides Optimize Now (receipt not actionable) but keeps Ignore / Don't show again", async () => {
    // Direct ToastItem render for receipt
    const item = render(<ToastItem toast={{ ...payloadDone, id: "r1" }} onDismiss={() => {}} />);
    expect(screen.queryByTestId("toast-optimize-r1")).toBeNull();
    expect(screen.getByTestId("toast-ignore-r1")).toBeDefined();
    expect(screen.getByTestId("toast-dont-r1")).toBeDefined();
    item.unmount();
  });

  it("shows error alert when action rejects (honest, no silent drop)", async () => {
    h.invoke.mockImplementation((cmd: string) => {
      if (cmd === "ignore_notification") return Promise.reject("store down");
      return Promise.resolve();
    });
    render(<ToastCenter />);
    await act(async () => { await Promise.resolve(); });
    await act(async () => { emit(payloadHigh); });
    await waitFor(() => expect(screen.getAllByTestId(/toast-item-/).length).toBe(1));
    const id = screen.getAllByTestId(/toast-item-/)[0]!.getAttribute("data-testid")!.replace("toast-item-", "");
    await act(async () => { fireEvent.click(screen.getByTestId(`toast-ignore-${id}`)); });
    await waitFor(() => expect(screen.getByRole("alert")).toBeDefined());
    expect(screen.getByRole("alert").textContent).toMatch(/store down/i);
  });

  it("WCAG: dismiss and actions expose focus-visible rings (visible focus contract)", async () => {
    render(<ToastCenter />);
    await act(async () => { await Promise.resolve(); });
    await act(async () => { emit(payloadHigh); });
    await waitFor(() => expect(screen.getAllByTestId(/toast-item-/).length).toBe(1));
    const id = screen.getAllByTestId(/toast-item-/)[0]!.getAttribute("data-testid")!.replace("toast-item-", "");
    for (const tid of [`toast-dismiss-${id}`, `toast-optimize-${id}`, `toast-ignore-${id}`, `toast-dont-${id}`]) {
      const el = screen.getByTestId(tid);
      expect(el.className).toContain("focus-visible:ring");
    }
  });
});
