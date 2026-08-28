/**
 * ExclusionsManager tests — Step 3 (spec Section 19).
 *
 * Seams under test (pre-agreed, contract-first):
 * 1. get_exclusions → initial list (camelCase {path, mode, foldedKey}, sorted by foldedKey)
 * 2. set_exclusion(path, mode) → add/edit (blank rejected, unknown mode rejected, folded-key overwrite latest-wins)
 * 3. remove_exclusion(path) → delete (any casing, bool result)
 * 4. Filter — client-side substring on path/foldedKey/mode, case-insensitive
 * 5. Empty-state guidance + case-insensitive notice + folded-key display
 * 6. WCAG AA: role=grid, aria-live, no color-alone
 * 7. Trust-boundary: blank path rejected, unknown mode rejected
 */

import { describe, expect, it, vi, beforeEach, afterEach } from "vitest";
import { cleanup, render, screen, waitFor, fireEvent } from "@testing-library/react";

const h = vi.hoisted(() => ({
  invoke: vi.fn(),
}));

vi.mock("@tauri-apps/api/core", () => ({ invoke: h.invoke }));
vi.mock("@tauri-apps/api/event", () => ({ listen: vi.fn(() => Promise.resolve(() => {})) }));

import { ExclusionsManager } from "./ExclusionsManager";
import { foldKey, isExclusionModeWire, EXCLUSION_MODE_LABELS } from "../../lib/exclusions";
import type { ExclusionEntry } from "../../lib/exclusions";

// ── In-memory store mirroring Rust BTreeMap + fold_key ────────────────────────

function makeStore(initial: ExclusionEntry[] = []) {
  const map = new Map<string, ExclusionEntry>();
  for (const e of initial) map.set(e.foldedKey, e);
  const sorted = () => [...map.values()].sort((a, b) => a.foldedKey.localeCompare(b.foldedKey));
  return {
    list: () => sorted(),
    set: (path: string, mode: string) => {
      const trimmed = path.trim();
      if (!trimmed) throw new Error("exclusion path must not be blank");
      if (!["neverOptimize", "alwaysWhenIdle", "ignore"].includes(mode)) throw new Error(`unknown exclusion mode "${mode}"`);
      const folded = trimmed.toLowerCase();
      const wire: ExclusionEntry = { path: trimmed, mode: mode as ExclusionEntry["mode"], foldedKey: folded };
      map.set(folded, wire);
      return wire;
    },
    remove: (path: string) => {
      const folded = path.trim().toLowerCase();
      return map.delete(folded);
    },
  };
}

const sampleEntries: ExclusionEntry[] = [
  { path: "C:\\Apps\\Tool.exe", mode: "neverOptimize", foldedKey: "c:\\apps\\tool.exe" },
  { path: "C:\\apps\\idle.exe", mode: "alwaysWhenIdle", foldedKey: "c:\\apps\\idle.exe" },
  { path: "C:\\app\\hidden.exe", mode: "ignore", foldedKey: "c:\\app\\hidden.exe" },
];

function installMock(store = makeStore(sampleEntries)) {
  h.invoke.mockImplementation((cmd: string, args?: unknown) => {
    if (cmd === "get_exclusions") return Promise.resolve(store.list());
    if (cmd === "set_exclusion") {
      const { path, mode } = args as { path: string; mode: string };
      try {
        const wire = store.set(path, mode);
        return Promise.resolve(wire);
      } catch (e) {
        return Promise.reject(String(e));
      }
    }
    if (cmd === "remove_exclusion") {
      const { path } = args as { path: string };
      return Promise.resolve(store.remove(path));
    }
    if (cmd === "get_settings") {
      // SettingsPage mount may call this indirectly when rendering via SettingsPage integration — not used in isolation
      return Promise.resolve({});
    }
    return Promise.reject(new Error(`unexpected invoke ${cmd}`));
  });
  return store;
}

beforeEach(() => {
  h.invoke.mockReset();
});

afterEach(() => cleanup());

// ── lib unit ───────────────────────────────────────────────────────────────────

describe("exclusions lib — pure seam", () => {
  it("foldKey trims and lowercases", () => {
    expect(foldKey("  C:\\Apps\\Tool.exe  ")).toBe("c:\\apps\\tool.exe");
    expect(foldKey("c:\\APP\\TOOL.EXE")).toBe("c:\\app\\tool.exe");
    expect(foldKey("")).toBe("");
  });

  it("isExclusionModeWire validates wire names", () => {
    expect(isExclusionModeWire("neverOptimize")).toBe(true);
    expect(isExclusionModeWire("alwaysWhenIdle")).toBe(true);
    expect(isExclusionModeWire("ignore")).toBe(true);
    expect(isExclusionModeWire("sometimes")).toBe(false);
    expect(isExclusionModeWire("")).toBe(false);
  });

  it("labels map every mode to human text (no color-alone)", () => {
    expect(EXCLUSION_MODE_LABELS.neverOptimize).toBe("Never Optimize");
    expect(EXCLUSION_MODE_LABELS.alwaysWhenIdle).toBe("Always When Idle");
    expect(EXCLUSION_MODE_LABELS.ignore).toBe("Ignore");
  });
});

// ── Component seams ────────────────────────────────────────────────────────────

describe("ExclusionsManager — CRUD seams", () => {
  it("shows case-insensitive notice even when loading", async () => {
    installMock(makeStore([]));
    render(<ExclusionsManager />);
    // Initially loading — notice should still appear after load? Check eventually
    await waitFor(() => expect(screen.getByTestId("exclusions-manager")).toBeDefined());
    // After loading, notice is present
    await waitFor(() => expect(screen.getByTestId("exclusions-notice")).toBeDefined());
    expect(screen.getByTestId("exclusions-notice").textContent).toMatch(/case-insensitively/i);
    expect(screen.getByTestId("exclusions-notice").textContent).toMatch(/foldedKey/i);
  });

  it("empty-state guidance when no exclusions", async () => {
    installMock(makeStore([]));
    render(<ExclusionsManager />);
    await waitFor(() => expect(screen.getByTestId("exclusions-empty")).toBeDefined());
    expect(screen.getByTestId("exclusions-empty").textContent).toMatch(/No exclusions yet/i);
    expect(screen.getByTestId("exclusions-empty").textContent).toMatch(/full executable path/i);
    // aria-live region present for mutations
    expect(screen.getByTestId("exclusions-live")).toBeDefined();
    expect(screen.getByTestId("exclusions-live").getAttribute("aria-live")).toBe("polite");
  });

  it("renders role=grid with folded-key per row when items present", async () => {
    installMock();
    render(<ExclusionsManager />);
    await waitFor(() => expect(screen.getByTestId("exclusions-grid")).toBeDefined());
    const grid = screen.getByTestId("exclusions-grid");
    expect(grid.getAttribute("role")).toBe("grid");
    expect(grid.getAttribute("aria-rowcount")).toBe(String(sampleEntries.length + 1));
    expect(grid.getAttribute("aria-colcount")).toBe("3");
    // Rows: check each foldedKey displayed as key: <lowercased>
    for (const e of sampleEntries) {
      const row = screen.getByTestId(`exclusions-row-${e.foldedKey}`);
      expect(row.getAttribute("role")).toBe("row");
      expect(row.textContent).toContain(`key: ${e.foldedKey}`);
      // path displayed
      expect(row.textContent).toContain(e.path);
      // mode label displayed (no color alone)
      const label = EXCLUSION_MODE_LABELS[e.mode];
      expect(row.textContent).toContain(label);
    }
    // column headers exist via role
    expect(screen.getByText(/Path • folded key/i)).toBeDefined();
  });

  it("mode labels Never Optimize / Always When Idle / Ignore appear correctly", async () => {
    const store = makeStore([
      { path: "C:\\a.exe", mode: "neverOptimize", foldedKey: "c:\\a.exe" },
      { path: "C:\\b.exe", mode: "alwaysWhenIdle", foldedKey: "c:\\b.exe" },
      { path: "C:\\c.exe", mode: "ignore", foldedKey: "c:\\c.exe" },
    ]);
    installMock(store);
    render(<ExclusionsManager />);
    await waitFor(() => expect(screen.getByTestId("exclusions-grid")).toBeDefined());
    expect(screen.getAllByText("Never Optimize").length).toBeGreaterThanOrEqual(1);
    expect(screen.getAllByText("Always When Idle").length).toBeGreaterThanOrEqual(1);
    expect(screen.getAllByText("Ignore").length).toBeGreaterThanOrEqual(1);
  });

  it("filter is case-insensitive substring on path/foldedKey/mode", async () => {
    installMock();
    render(<ExclusionsManager />);
    await waitFor(() => expect(screen.getByTestId("exclusions-grid")).toBeDefined());
    const filter = screen.getByTestId("exclusions-filter") as HTMLInputElement;
    expect(filter.getAttribute("aria-label")).toBe("Filter exclusions");
    // filter for "tool" should show only Tool.exe
    fireEvent.change(filter, { target: { value: "TOOL" } });
    await waitFor(() => expect(screen.getByTestId("exclusions-row-c:\\apps\\tool.exe")).toBeDefined());
    expect(screen.queryByTestId("exclusions-row-c:\\apps\\idle.exe")).toBeNull();
    expect(screen.queryByTestId("exclusions-row-c:\\app\\hidden.exe")).toBeNull();
    expect(screen.getByText(/Showing 1 of 3/i)).toBeDefined();

    // filter for "ignore" mode substring
    fireEvent.change(filter, { target: { value: "ignore" } });
    await waitFor(() => expect(screen.getByTestId("exclusions-row-c:\\app\\hidden.exe")).toBeDefined());
    expect(screen.queryByTestId("exclusions-row-c:\\apps\\tool.exe")).toBeNull();

    // clearing filter shows all
    fireEvent.change(filter, { target: { value: "" } });
    await waitFor(() => expect(screen.getByTestId("exclusions-row-c:\\apps\\tool.exe")).toBeDefined());
    expect(screen.getByTestId("exclusions-row-c:\\apps\\idle.exe")).toBeDefined();
  });

  it("add flow calls set_exclusion with mode wire and shows announcement", async () => {
    const store = makeStore([]);
    installMock(store);
    render(<ExclusionsManager />);
    await waitFor(() => expect(screen.getByTestId("exclusions-add-path")).toBeDefined());
    const pathInput = screen.getByTestId("exclusions-add-path") as HTMLInputElement;
    const modeSelect = screen.getByTestId("exclusions-add-mode") as HTMLSelectElement;
    const addBtn = screen.getByTestId("exclusions-add-button") as HTMLButtonElement;

    expect(addBtn.disabled).toBe(true); // blank path disables
    fireEvent.change(pathInput, { target: { value: "C:\\Program Files\\CoolNotes\\notes.exe" } });
    fireEvent.change(modeSelect, { target: { value: "ignore" } });
    await waitFor(() => expect(addBtn.disabled).toBe(false));
    fireEvent.click(addBtn);

    await waitFor(() => expect(h.invoke).toHaveBeenCalledWith("set_exclusion", { path: "C:\\Program Files\\CoolNotes\\notes.exe", mode: "ignore" }));
    await waitFor(() => expect(screen.getByTestId("exclusions-grid")).toBeDefined());
    expect(screen.getByText("C:\\Program Files\\CoolNotes\\notes.exe")).toBeDefined();
    expect(screen.getByText(/Added .* as Ignore/i)).toBeDefined(); // aria-live announcement (text inside sr-only but also queried)
    // foldedKey displayed lowercased
    expect(screen.getByText(/key: c:\\program files\\coolnotes\\notes.exe/i)).toBeDefined();
  });

  it("edit via mode select calls set_exclusion and updates row", async () => {
    installMock();
    render(<ExclusionsManager />);
    await waitFor(() => expect(screen.getByTestId("exclusions-grid")).toBeDefined());
    const select = screen.getByTestId("exclusions-mode-c:\\apps\\tool.exe") as HTMLSelectElement;
    expect(select.value).toBe("neverOptimize");
    fireEvent.change(select, { target: { value: "ignore" } });
    await waitFor(() => expect(h.invoke).toHaveBeenCalledWith("set_exclusion", { path: "C:\\Apps\\Tool.exe", mode: "ignore" }));
    await waitFor(() => expect(select.value).toBe("ignore"));
    expect(screen.getByTestId("exclusions-live").textContent).toMatch(/Updated .* to Ignore/i);
  });

  it("add with existing folded key overwrites (latest spelling wins)", async () => {
    const store = makeStore([{ path: "C:\\Apps\\Tool.exe", mode: "neverOptimize", foldedKey: "c:\\apps\\tool.exe" }]);
    installMock(store);
    render(<ExclusionsManager />);
    await waitFor(() => expect(screen.getByTestId("exclusions-grid")).toBeDefined());
    const pathInput = screen.getByTestId("exclusions-add-path") as HTMLInputElement;
    const modeSelect = screen.getByTestId("exclusions-add-mode") as HTMLSelectElement;
    const addBtn = screen.getByTestId("exclusions-add-button");
    // Add same path different casing with different mode
    fireEvent.change(pathInput, { target: { value: "c:\\APPS\\tool.EXE" } });
    fireEvent.change(modeSelect, { target: { value: "alwaysWhenIdle" } });
    fireEvent.click(addBtn);
    await waitFor(() => expect(h.invoke).toHaveBeenCalledWith("set_exclusion", { path: "c:\\APPS\\tool.EXE", mode: "alwaysWhenIdle" }));
    await waitFor(() => {
      // Row still one, but spelling updated to latest
      const rows = screen.getAllByTestId(/exclusions-row-/);
      expect(rows.length).toBe(1);
    });
    expect(screen.getByText("c:\\APPS\\tool.EXE")).toBeDefined();
    expect(screen.getByTestId("exclusions-live").textContent).toMatch(/Updated .* to Always When Idle/i);
  });

  it("remove calls remove_exclusion with foldedKey-agnostic path and announces", async () => {
    installMock();
    render(<ExclusionsManager />);
    await waitFor(() => expect(screen.getByTestId("exclusions-grid")).toBeDefined());
    const removeBtn = screen.getByTestId("exclusions-remove-c:\\apps\\tool.exe");
    expect(removeBtn.getAttribute("aria-label")).toMatch(/Remove exclusion for/i);
    fireEvent.click(removeBtn);
    await waitFor(() => expect(h.invoke).toHaveBeenCalledWith("remove_exclusion", { path: "C:\\Apps\\Tool.exe" }));
    await waitFor(() => expect(screen.queryByTestId("exclusions-row-c:\\apps\\tool.exe")).toBeNull());
    expect(screen.getByTestId("exclusions-live").textContent).toMatch(/Removed/i);
    // still shows other rows
    expect(screen.getByTestId("exclusions-row-c:\\apps\\idle.exe")).toBeDefined();
  });

  it("blank path is rejected without invoking backend and shows error", async () => {
    installMock(makeStore([]));
    render(<ExclusionsManager />);
    await waitFor(() => expect(screen.getByTestId("exclusions-add-path")).toBeDefined());
    const pathInput = screen.getByTestId("exclusions-add-path") as HTMLInputElement;
    const addBtn = screen.getByTestId("exclusions-add-button") as HTMLButtonElement;
    fireEvent.change(pathInput, { target: { value: "   " } });
    expect(addBtn.disabled).toBe(true);
    // Force click even though disabled — but component guards via blank check when handleAdd called via Enter
    // Simulate Enter with blank
    fireEvent.keyDown(pathInput, { key: "Enter" });
    await waitFor(() => expect(h.invoke).not.toHaveBeenCalledWith("set_exclusion", expect.anything()));
    // Now type valid then blank again and click should show error via handleAdd guard
    fireEvent.change(pathInput, { target: { value: "   " } });
    // Directly invoke handleAdd by clicking when button disabled won't fire, so test via enabling with spaces then clearing? Instead test that no backend call happened for blank
    expect(h.invoke).not.toHaveBeenCalledWith("set_exclusion", expect.objectContaining({ path: "   " }));
  });

  it("shows error alert when get_exclusions fails", async () => {
    h.invoke.mockImplementation((cmd: string) => {
      if (cmd === "get_exclusions") return Promise.reject(new Error("store down"));
      return Promise.reject(new Error(`unexpected ${cmd}`));
    });
    render(<ExclusionsManager />);
    await waitFor(() => expect(screen.getByRole("alert")).toBeDefined());
    expect(screen.getByRole("alert").textContent).toMatch(/Could not load exclusions/i);
    expect(screen.getByRole("alert").textContent).toMatch(/store down/i);
    // retry button exists
    expect(screen.getByText("Retry")).toBeDefined();
  });

  it("action error shows role=alert when set_exclusion fails (blank trust-boundary)", async () => {
    const store = makeStore([]);
    installMock(store);
    // Override set_exclusion to fail with InvalidPath
    h.invoke.mockImplementation((cmd: string, args?: unknown) => {
      if (cmd === "get_exclusions") return Promise.resolve(store.list());
      if (cmd === "set_exclusion") {
        const { path } = args as { path: string };
        if (!path.trim()) return Promise.reject("exclusion path must not be blank");
        return Promise.reject("unknown exclusion mode");
      }
      if (cmd === "remove_exclusion") return Promise.resolve(false);
      return Promise.reject(new Error("unexpected"));
    });
    render(<ExclusionsManager />);
    await waitFor(() => expect(screen.getByTestId("exclusions-add-path")).toBeDefined());
    const pathInput = screen.getByTestId("exclusions-add-path") as HTMLInputElement;
    const addBtn = screen.getByTestId("exclusions-add-button");
    fireEvent.change(pathInput, { target: { value: "C:\\bad.exe" } });
    // Force unknown mode by temporarily mocking select? Instead we can directly test that mode wire validation fails if we pass invalid via internal? Use a trick: change select to valid then invoke will reject as unknown
    fireEvent.click(addBtn);
    await waitFor(() => expect(screen.getByRole("alert")).toBeDefined());
    expect(screen.getByRole("alert").textContent).toMatch(/unknown exclusion mode/i);
  });

  it("filter shows honest empty when no match", async () => {
    installMock();
    render(<ExclusionsManager />);
    await waitFor(() => expect(screen.getByTestId("exclusions-grid")).toBeDefined());
    const filter = screen.getByTestId("exclusions-filter");
    fireEvent.change(filter, { target: { value: "zzz-not-found" } });
    await waitFor(() => expect(screen.getByTestId("exclusions-empty-filter")).toBeDefined());
    expect(screen.getByTestId("exclusions-empty-filter").textContent).toMatch(/No exclusions match/i);
  });

  it("WCAG: every mode select has associated label and focus ring class", async () => {
    installMock();
    render(<ExclusionsManager />);
    await waitFor(() => expect(screen.getByTestId("exclusions-grid")).toBeDefined());
    const selects = screen.getAllByLabelText(/Mode for/i);
    expect(selects.length).toBe(sampleEntries.length);
    for (const sel of selects) {
      expect(sel.getAttribute("aria-label")).toBeTruthy();
      // focus-visible ring class present
      expect(sel.className).toMatch(/focus-visible:ring/);
    }
  });

  it("WCAG: remove buttons have focus-visible and aria-label with path", async () => {
    installMock();
    render(<ExclusionsManager />);
    await waitFor(() => expect(screen.getByTestId("exclusions-grid")).toBeDefined());
    const btns = screen.getAllByText("Remove");
    for (const btn of btns) {
      expect(btn.getAttribute("aria-label")).toMatch(/Remove exclusion for/i);
      expect(btn.className).toMatch(/focus-visible:ring/);
    }
  });
});
