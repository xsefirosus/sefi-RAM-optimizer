/**
 * ExclusionsManager — Settings → Exclusions CRUD (plan Step 3, spec Section 19).
 *
 * Why thin commands and not direct `exclusions.json` access: the durable seam
 * `ExclusionStore` is already managed in `src-tauri/src/lib.rs` as
 * `exclusions.json` with `BTreeMap` + `fold_key = trim()+to_lowercase()` + loud
 * `Corrupt` handling. Re-using `tauri-plugin-store` JSON access from the
 * frontend would duplicate that folding logic, bypass write-through ordering,
 * and require `tauri-plugin-fs` (a new backend dep — banned unless justified).
 * Instead this UI calls three thin Tauri commands wrapping the existing store:
 * `get_exclusions` / `set_exclusion` / `remove_exclusion` (added in
 * `src-tauri/src/commands.rs`). No new crate. Wire names stay
 * `neverOptimize`/`alwaysWhenIdle`/`ignore`; `foldedKey` is surfaced for the
 * case-insensitive display. Gate enforcement stays inside `SafetyManager` —
 * this UI only CRUDs and never gates.
 *
 * Seams under test (pre-agreed, contract-first at API seam):
 * 1. get_exclusions → initial list (camelCase {path, mode, foldedKey}, sorted by foldedKey)
 * 2. set_exclusion(path, mode) → add/edit (blank rejected, unknown mode rejected, folded-key overwrite latest-wins, write-through before return)
 * 3. remove_exclusion(path) → delete (any casing, bool result, no write when absent)
 * 4. Filter — client-side substring on path/foldedKey (case-insensitive) + announcement
 * 5. Empty-state guidance + case-insensitive notice + folded-key display per row
 * 6. WCAG AA: role=grid for list, aria-live on mutation, no color-alone (mode label + description)
 *
 * Minimization ladder: reuse `invoke` (rung 5), native select/input (rung 4),
 * `ExclusionStore::list` ordering (rung 2, no frontend sort to forget beyond
 * re-sort on mutation), single `foldKey` helper (rung 6) mirroring Rust.
 */

import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
  getExclusions,
  setExclusion,
  removeExclusion,
  foldKey,
  EXCLUSION_MODES,
  EXCLUSION_MODE_LABELS,
} from "../../lib/exclusions";
import type { ExclusionEntry, ExclusionModeWire } from "../../lib/exclusions";

export type ExclusionsManagerProps = {
  /** Optional controlled entries for tests — when provided fetch is skipped. */
  initialEntries?: ExclusionEntry[];
};

const MODE_OPTIONS: Array<{ value: ExclusionModeWire; label: string }> = [
  { value: "neverOptimize", label: "Never Optimize" },
  { value: "alwaysWhenIdle", label: "Always When Idle" },
  { value: "ignore", label: "Ignore" },
];

function modeLabel(mode: string): string {
  return EXCLUSION_MODE_LABELS[mode as ExclusionModeWire] ?? mode;
}

export function ExclusionsManager({ initialEntries }: ExclusionsManagerProps) {
  const [entries, setEntries] = useState<ExclusionEntry[] | null>(initialEntries ?? null);
  const [loading, setLoading] = useState(initialEntries == null);
  const [error, setError] = useState<string | null>(null);
  const [saving, setSaving] = useState(false);
  const [actionError, setActionError] = useState<string | null>(null);
  const [announcement, setAnnouncement] = useState("");
  const [filter, setFilter] = useState("");
  const [addPath, setAddPath] = useState("");
  const [addMode, setAddMode] = useState<ExclusionModeWire>("neverOptimize");
  const addPathRef = useRef<HTMLInputElement>(null);

  const fetchEntries = useCallback(async () => {
    setLoading(true);
    setError(null);
    try {
      const list = await getExclusions();
      setEntries(list);
    } catch (err: unknown) {
      setError(String(err));
    } finally {
      setLoading(false);
    }
  }, []);

  useEffect(() => {
    if (initialEntries != null) return;
    let cancelled = false;
    (async () => {
      setLoading(true);
      setError(null);
      try {
        const list = await getExclusions();
        if (!cancelled) setEntries(list);
      } catch (err: unknown) {
        if (!cancelled) setError(String(err));
      } finally {
        if (!cancelled) setLoading(false);
      }
    })();
    return () => {
      cancelled = true;
    };
  }, [initialEntries]);

  const filtered = useMemo(() => {
    if (!entries) return [];
    const q = filter.trim().toLowerCase();
    if (!q) return entries;
    return entries.filter(
      (e) => e.path.toLowerCase().includes(q) || e.foldedKey.toLowerCase().includes(q) || e.mode.toLowerCase().includes(q),
    );
  }, [entries, filter]);

  const handleAdd = useCallback(async () => {
    const trimmed = addPath.trim();
    if (!trimmed) {
      setActionError("Path must not be blank — enter a full executable path.");
      return;
    }
    setSaving(true);
    setActionError(null);
    try {
      const wire = await setExclusion(trimmed, addMode);
      setEntries((prev) => {
        if (!prev) return [wire];
        const key = wire.foldedKey;
        const next = [...prev];
        const idx = next.findIndex((e) => e.foldedKey === key);
        if (idx >= 0) next[idx] = wire;
        else next.push(wire);
        next.sort((a, b) => a.foldedKey.localeCompare(b.foldedKey));
        return next;
      });
      const existed = entries?.some((e) => e.foldedKey === wire.foldedKey) ?? false;
      setAnnouncement(existed ? `Updated ${wire.path} to ${modeLabel(wire.mode)}` : `Added ${wire.path} as ${modeLabel(wire.mode)}`);
      setAddPath("");
      // keep mode selection, focus back to path for rapid adds
      setTimeout(() => addPathRef.current?.focus(), 0);
    } catch (err: unknown) {
      setActionError(String(err));
    } finally {
      setSaving(false);
    }
  }, [addPath, addMode, entries]);

  const handleModeChange = useCallback(async (path: string, newMode: ExclusionModeWire) => {
    setSaving(true);
    setActionError(null);
    try {
      const wire = await setExclusion(path, newMode);
      setEntries((prev) => {
        if (!prev) return [wire];
        const next = prev.map((e) => (e.foldedKey === wire.foldedKey ? wire : e));
        // Keep sorted by foldedKey even if spelling changed case but key same
        next.sort((a, b) => a.foldedKey.localeCompare(b.foldedKey));
        return next;
      });
      setAnnouncement(`Updated ${wire.path} to ${modeLabel(wire.mode)}`);
    } catch (err: unknown) {
      setActionError(String(err));
    } finally {
      setSaving(false);
    }
  }, []);

  const handleRemove = useCallback(async (path: string) => {
    setSaving(true);
    setActionError(null);
    try {
      const removed = await removeExclusion(path);
      if (removed) {
        const key = foldKey(path);
        setEntries((prev) => (prev ? prev.filter((e) => e.foldedKey !== key) : prev));
        setAnnouncement(`Removed ${path}`);
      } else {
        setAnnouncement(`No exclusion found for ${path}`);
      }
    } catch (err: unknown) {
      setActionError(String(err));
    } finally {
      setSaving(false);
    }
  }, []);

  const blankAdd = addPath.trim().length === 0;

  if (loading) {
    return (
      <section
        aria-labelledby="exclusions-heading"
        aria-busy="true"
        data-testid="exclusions-manager"
        className="relative overflow-hidden rounded-xl border border-white/10 bg-white/[0.04] px-5 py-4 backdrop-blur-xl shadow-[0_4px_24px_rgba(0,0,0,0.25),inset_0_1px_0_rgba(255,255,255,0.06)]"
      >
        <div aria-hidden className="pointer-events-none absolute inset-0 rounded-xl bg-gradient-to-b from-white/[0.07] to-transparent" />
        <div className="relative">
          <h3 id="exclusions-heading" className="text-sm font-semibold tracking-tight text-zinc-100">
            Exclusions
          </h3>
          <p className="mt-1 text-xs text-zinc-400">Loading exclusions…</p>
          <div className="mt-4 animate-pulse space-y-2">
            <div className="h-10 rounded-lg bg-white/[0.04]" />
            <div className="h-10 rounded-lg bg-white/[0.04]" />
          </div>
        </div>
      </section>
    );
  }

  if (error) {
    return (
      <section
        aria-labelledby="exclusions-heading"
        data-testid="exclusions-manager"
        className="relative overflow-hidden rounded-xl border border-white/10 bg-white/[0.04] px-5 py-4 backdrop-blur-xl shadow-[0_4px_24px_rgba(0,0,0,0.25),inset_0_1px_0_rgba(255,255,255,0.06)]"
      >
        <div aria-hidden className="pointer-events-none absolute inset-0 rounded-xl bg-gradient-to-b from-white/[0.07] to-transparent" />
        <div className="relative">
          <h3 id="exclusions-heading" className="text-sm font-semibold tracking-tight text-zinc-100">
            Exclusions
          </h3>
          <div role="alert" className="mt-3 rounded-lg border border-red-500/20 bg-red-500/10 px-4 py-3 text-sm text-red-300">
            Could not load exclusions: {error}
          </div>
          <button
            type="button"
            onClick={fetchEntries}
            className="mt-3 rounded-lg bg-sky-500 px-4 py-2 text-sm font-semibold text-white focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-sky-300 disabled:opacity-50"
          >
            Retry
          </button>
        </div>
      </section>
    );
  }

  return (
    <section
      aria-labelledby="exclusions-heading"
      data-testid="exclusions-manager"
      className="relative overflow-hidden rounded-xl border border-white/10 bg-white/[0.04] px-5 py-4 backdrop-blur-xl shadow-[0_4px_24px_rgba(0,0,0,0.25),inset_0_1px_0_rgba(255,255,255,0.06)]"
    >
      <div aria-hidden className="pointer-events-none absolute inset-0 rounded-xl bg-gradient-to-b from-white/[0.07] to-transparent" />
      <div className="relative">
        <h3 id="exclusions-heading" className="text-sm font-semibold tracking-tight text-zinc-100">
          Exclusions
        </h3>
        <p className="mt-1 max-w-xl text-xs leading-relaxed text-zinc-400">
          Control which processes are never optimized. Managed by full executable path — enforcement lives in the
          SafetyManager gate (spec Section 19); this UI only edits the list.
        </p>

        {/* Case-insensitive notice (required) */}
        <p
          data-testid="exclusions-notice"
          className="mt-3 rounded-lg border border-sky-500/20 bg-sky-500/10 px-3 py-2 text-xs leading-relaxed text-sky-200"
        >
          <span aria-hidden>ⓘ </span>
          Paths are matched <strong>case-insensitively</strong> — <code className="rounded bg-white/10 px-1 py-0.5">C:\App\Tool.exe</code> and{" "}
          <code className="rounded bg-white/10 px-1 py-0.5">c:\app\tool.exe</code> are the same exclusion. Stored lookup
          key is <code className="rounded bg-white/10 px-1 py-0.5">foldedKey</code> (trimmed + lowercased). Latest spelling wins for
          display.
        </p>

        {/* Add / Edit form */}
        <div className="mt-4 rounded-lg border border-white/10 bg-white/[0.02] p-4">
          <h4 className="text-xs font-semibold uppercase tracking-[0.14em] text-zinc-300">Add or update</h4>
          <p className="mt-1 text-xs text-zinc-500">
            Enter a full executable path and choose a mode. Adding the same path with different casing overwrites the
            existing row.
          </p>
          <div className="mt-3 flex flex-col gap-3 sm:flex-row sm:items-end">
            <div className="flex-1">
              <label htmlFor="exclusions-add-path" className="block text-xs font-medium text-zinc-200">
                Executable path
              </label>
              <input
                id="exclusions-add-path"
                ref={addPathRef}
                data-testid="exclusions-add-path"
                type="text"
                value={addPath}
                onChange={(e) => setAddPath(e.target.value)}
                placeholder="C:\Program Files\MyApp\app.exe"
                aria-label="Executable path"
                disabled={saving}
                onKeyDown={(e) => {
                  if (e.key === "Enter" && !blankAdd && !saving) {
                    e.preventDefault();
                    void handleAdd();
                  }
                }}
                className="mt-1 w-full rounded-lg border border-white/10 bg-white/[0.06] px-3 py-2 text-sm text-zinc-100 placeholder:text-zinc-500 backdrop-blur focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-sky-500 disabled:opacity-50"
              />
              <p className="mt-1 text-[11px] text-zinc-500">Trimmed before save; blank paths are rejected at the trust boundary.</p>
            </div>
            <div className="sm:w-48">
              <label htmlFor="exclusions-add-mode" className="block text-xs font-medium text-zinc-200">
                Mode
              </label>
              <select
                id="exclusions-add-mode"
                data-testid="exclusions-add-mode"
                value={addMode}
                onChange={(e) => setAddMode(e.target.value as ExclusionModeWire)}
                disabled={saving}
                aria-label="Exclusion mode"
                className="mt-1 w-full rounded-lg border border-white/10 bg-white/[0.06] px-3 py-2 text-sm text-zinc-100 backdrop-blur focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-sky-500 disabled:opacity-50"
              >
                {MODE_OPTIONS.map((opt) => (
                  <option key={opt.value} value={opt.value} className="bg-zinc-900 text-zinc-100">
                    {opt.label}
                  </option>
                ))}
              </select>
            </div>
            <button
              type="button"
              data-testid="exclusions-add-button"
              onClick={() => void handleAdd()}
              disabled={saving || blankAdd}
              aria-label={blankAdd ? "Add exclusion (enter a path first)" : `Add exclusion as ${modeLabel(addMode)}`}
              className="inline-flex h-9 items-center justify-center rounded-lg bg-sky-500 px-4 text-sm font-semibold text-white shadow-[0_2px_10px_rgba(14,165,233,0.25)] transition hover:bg-sky-400 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-sky-300 disabled:cursor-not-allowed disabled:opacity-50 sm:shrink-0"
            >
              {saving ? "Saving…" : "Add / Update"}
            </button>
          </div>
          <p className="mt-2 text-xs text-zinc-500">
            Modes: <span className="text-zinc-300">Never Optimize</span> blocks trimming everywhere;{" "}
            <span className="text-zinc-300">Always When Idle</span> allows trimming only while idle;{" "}
            <span className="text-zinc-300">Ignore</span> hides from lists but still blocks.
          </p>
        </div>

        {/* Filter */}
        <div className="mt-4 flex flex-col gap-2 sm:flex-row sm:items-center sm:justify-between">
          <label htmlFor="exclusions-filter" className="block flex-1 text-xs font-medium text-zinc-200">
            <span className="sr-only">Filter exclusions</span>
            <input
              id="exclusions-filter"
              data-testid="exclusions-filter"
              type="search"
              value={filter}
              onChange={(e) => setFilter(e.target.value)}
              placeholder="Filter by path or mode…"
              aria-label="Filter exclusions"
              className="w-full rounded-lg border border-white/10 bg-white/[0.06] px-3 py-2 text-sm text-zinc-100 placeholder:text-zinc-500 backdrop-blur focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-sky-500 sm:max-w-xs"
            />
          </label>
          <p className="text-xs tabular-nums text-zinc-400" aria-live="polite">
            {entries && entries.length > 0 ? (
              filter.trim() ? (
                <>
                  Showing {filtered.length} of {entries.length}
                </>
              ) : (
                <>{entries.length} exclusion{entries.length === 1 ? "" : "s"}</>
              )
            ) : (
              <>0 exclusions</>
            )}
          </p>
        </div>

        {actionError ? (
          <div role="alert" className="mt-3 rounded-lg border border-red-500/20 bg-red-500/10 px-3 py-2 text-sm text-red-300">
            {actionError}
          </div>
        ) : null}

        {/* aria-live announcement for mutations */}
        <div aria-live="polite" aria-atomic="false" className="sr-only" data-testid="exclusions-live">
          {announcement}
        </div>

        {/* Empty states */}
        {!entries || entries.length === 0 ? (
          <div
            data-testid="exclusions-empty"
            className="mt-4 rounded-lg border border-white/10 bg-white/[0.02] px-4 py-8 text-center"
          >
            <p className="text-sm font-medium text-zinc-200">No exclusions yet</p>
            <p className="mx-auto mt-2 max-w-md text-xs leading-relaxed text-zinc-400">
              Add a full executable path above (e.g. <code className="rounded bg-white/10 px-1">C:\Program Files\CoolApp\app.exe</code>) and
              choose how it should be handled. <em>Never Optimize</em> and <em>Ignore</em> both block trimming — they differ only in list
              visibility. <em>Always When Idle</em> never blocks at the gate; idleness is decided by the ranking layer.
            </p>
            <p className="mt-3 text-xs text-zinc-500">Exclusions are stored path-keyed and enforced inside SafetyManager — this UI never gates.</p>
          </div>
        ) : filtered.length === 0 ? (
          <div className="mt-4 rounded-lg border border-white/10 bg-white/[0.02] px-4 py-6 text-center text-sm text-zinc-400" data-testid="exclusions-empty-filter">
            No exclusions match “{filter}”.
          </div>
        ) : (
          <div
            role="grid"
            aria-label="Exclusions"
            aria-rowcount={filtered.length + 1}
            aria-colcount={3}
            data-testid="exclusions-grid"
            className="mt-4 overflow-hidden rounded-lg border border-white/10 bg-white/[0.02]"
          >
            {/* Header row */}
            <div role="row" className="grid grid-cols-[1fr_160px_96px] gap-2 border-b border-white/10 bg-white/[0.03] px-3 py-2 text-[11px] font-semibold uppercase tracking-[0.14em] text-zinc-400">
              <div role="columnheader">Path • folded key</div>
              <div role="columnheader">Mode</div>
              <div role="columnheader" className="text-right">Action</div>
            </div>

            {/* Rows */}
            {filtered.map((entry) => (
              <div
                key={entry.foldedKey}
                role="row"
                data-testid={`exclusions-row-${entry.foldedKey}`}
                data-folded-key={entry.foldedKey}
                className="grid grid-cols-[1fr_160px_96px] items-center gap-2 border-b border-white/[0.04] px-3 py-3 last:border-0 hover:bg-white/[0.03]"
              >
                <div role="gridcell" className="min-w-0">
                  <div className="truncate text-sm font-medium text-zinc-100" title={entry.path}>
                    {entry.path}
                  </div>
                  <div className="mt-0.5 truncate font-mono text-[11px] text-zinc-500" title={entry.foldedKey}>
                    key: {entry.foldedKey}
                  </div>
                </div>
                <div role="gridcell">
                  <label className="sr-only" htmlFor={`exclusions-mode-${entry.foldedKey}`}>
                    Mode for {entry.path}
                  </label>
                  <select
                    id={`exclusions-mode-${entry.foldedKey}`}
                    value={entry.mode}
                    onChange={(e) => void handleModeChange(entry.path, e.target.value as ExclusionModeWire)}
                    disabled={saving}
                    aria-label={`Mode for ${entry.path}`}
                    data-testid={`exclusions-mode-${entry.foldedKey}`}
                    className="w-full rounded-lg border border-white/10 bg-white/[0.06] px-2 py-1.5 text-xs text-zinc-100 backdrop-blur focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-sky-500 disabled:opacity-50"
                  >
                    {EXCLUSION_MODES.map((m) => (
                      <option key={m} value={m} className="bg-zinc-900 text-zinc-100">
                        {modeLabel(m)}
                      </option>
                    ))}
                  </select>
                  <div className="mt-1 text-[11px] text-zinc-500">{modeLabel(entry.mode)}</div>
                </div>
                <div role="gridcell" className="text-right">
                  <button
                    type="button"
                    onClick={() => void handleRemove(entry.path)}
                    disabled={saving}
                    aria-label={`Remove exclusion for ${entry.path}`}
                    data-testid={`exclusions-remove-${entry.foldedKey}`}
                    className="inline-flex rounded-lg border border-white/10 bg-white/[0.06] px-3 py-1.5 text-xs font-medium text-zinc-200 transition hover:bg-white/10 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-sky-500 disabled:opacity-50"
                  >
                    Remove
                  </button>
                </div>
              </div>
            ))}
          </div>
        )}

        <p className="mt-3 text-center text-xs text-zinc-500">Gate enforcement stays in SafetyManager — the list only controls visibility and blocking modes.</p>
      </div>
    </section>
  );
}

export default ExclusionsManager;
