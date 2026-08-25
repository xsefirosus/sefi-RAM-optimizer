/**
 * Full sortable/filterable process table for the Diagnostics page
 * (plan P6-T1, spec Section 24 "Processes: Sortable, filterable table").
 *
 * Differs from the dashboard ProcessTable (top-ten only, fixed ordering):
 * this one shows EVERY enumerated row, lets the user pick any column and
 * direction, and narrows by free-text query. Sorting/filtering are pure
 * functions so the logic is unit-testable without a DOM.
 *
 * Honesty rule inherited from the dashboard table: missing metrics render
 * as em dash via the shared formatters — never zero, never interpolated.
 */

import { useMemo, useState } from "react";
import type { ProcessSnapshot } from "../../lib/types";
import { RequiresElevationChip } from "../dashboard/ProcessTable";
import { formatBytes, formatCpu } from "../../lib/format";

/** Columns exposed to sorting (the five spec §18 dashboard columns). */
export type SortKey =
  | "name"
  | "pid"
  | "workingSetBytes"
  | "privateBytes"
  | "cpuPercent";

/** WAI-ARIA aria-sort vocabulary, used directly as the direction type. */
export type SortDirection = "ascending" | "descending";

type ColumnSpec = { key: SortKey; label: string };

const COLUMNS: readonly ColumnSpec[] = [
  { key: "name", label: "Name" },
  { key: "pid", label: "PID" },
  { key: "workingSetBytes", label: "Working Set" },
  { key: "privateBytes", label: "Private Bytes" },
  { key: "cpuPercent", label: "CPU%" },
] as const;

type CellValue = string | number | null;

function cellOf(row: ProcessSnapshot, key: SortKey): CellValue {
  switch (key) {
    case "name":
      return row.name || null;
    case "pid":
      return row.pid;
    case "workingSetBytes":
      return row.workingSetBytes;
    case "privateBytes":
      return row.privateBytes;
    case "cpuPercent":
      return row.cpuPercent;
  }
}

/**
 * Sort a copy of `rows` by `key`. Missing values (null metric or empty
 * name) always sink LAST regardless of direction — absence of evidence is
 * never treated as zero in either end of the ranking.
 */
export function sortRows(
  rows: ProcessSnapshot[],
  key: SortKey,
  dir: SortDirection,
): ProcessSnapshot[] {
  const sign = dir === "ascending" ? 1 : -1;
  return [...rows].sort((a, b) => {
    const av = cellOf(a, key);
    const bv = cellOf(b, key);
    const aMissing = av == null || av === "";
    const bMissing = bv == null || bv === "";
    if (aMissing && bMissing) return 0;
    if (aMissing) return 1;
    if (bMissing) return -1;
    if (typeof av === "string" && typeof bv === "string") {
      return sign * av.localeCompare(bv);
    }
    return sign * ((av as number) - (bv as number));
  });
}

/**
 * Free-text filter: case-insensitive substring match on the process name,
 * or a digit-substring match on the PID ("42" finds pid 42 and 4210).
 */
export function filterRows(
  rows: ProcessSnapshot[],
  query: string,
): ProcessSnapshot[] {
  const q = query.trim().toLowerCase();
  if (!q) return rows;
  return rows.filter(
    (r) => r.name.toLowerCase().includes(q) || String(r.pid).includes(q),
  );
}

type Props = {
  processes: ProcessSnapshot[] | null;
};

export function DiagnosticsProcessTable({ processes }: Props) {
  const [sortKey, setSortKey] = useState<SortKey>("workingSetBytes");
  const [dir, setDir] = useState<SortDirection>("descending");
  const [query, setQuery] = useState("");

  const rows = useMemo(() => {
    if (!processes) return [];
    return sortRows(filterRows(processes, query), sortKey, dir);
  }, [processes, sortKey, dir, query]);

  const total = processes?.length ?? 0;
  const shown = rows.length;

  function onSort(key: SortKey) {
    if (key === sortKey) {
      setDir(dir === "ascending" ? "descending" : "ascending");
    } else {
      setSortKey(key);
      setDir("ascending");
    }
  }

  // Live sort announcement string for SR (aria-live polite per spec 28)
  const sortAnnouncement = `Sorted by ${COLUMNS.find((c) => c.key === sortKey)?.label ?? sortKey} ${dir === "ascending" ? "ascending" : "descending"}`;

  return (
    <section
      className="overflow-hidden rounded-xl border border-white/10 bg-white/[0.04] backdrop-blur-xl shadow-[0_8px_32px_rgba(0,0,0,0.35),inset_0_1px_0_rgba(255,255,255,0.05)]"
      aria-labelledby="diagnostics-processes-heading"
    >
      {/* Sort live region (spec 28: sortable headers announce sort) */}
      <div className="sr-only" aria-live="polite" aria-atomic="true" data-testid="sort-announcement">
        {sortAnnouncement}
      </div>
      <div className="flex flex-wrap items-center justify-between gap-3 border-b border-white/10 px-5 py-3">
        <h2
          id="diagnostics-processes-heading"
          className="text-sm font-semibold tracking-tight text-zinc-100"
        >
          Processes
        </h2>
        <div className="flex items-center gap-3">
          <span
            data-testid="process-count"
            className="text-xs tabular-nums text-zinc-400"
            aria-live="polite"
          >
            {shown} of {total} processes
          </span>
          <input
            type="search"
            value={query}
            onChange={(e) => setQuery(e.target.value)}
            placeholder="Filter by name or PID"
            aria-label="Filter processes by name or PID"
            className="w-52 rounded-lg border border-white/10 bg-white/[0.06] px-3 py-1.5 text-xs text-zinc-100 placeholder:text-zinc-400 focus-visible:outline focus-visible:outline-2 focus-visible:outline-sky-300"
          />
        </div>
      </div>

      <div className="overflow-x-auto">
        <table
          role="grid"
          aria-rowcount={rows.length + 1}
          aria-colcount={COLUMNS.length}
          aria-label="Processes sortable table"
          className="w-full text-left text-sm"
        >
          <thead className="bg-white/[0.04] text-xs uppercase tracking-widest text-zinc-400">
            <tr role="row">
              {COLUMNS.map(({ key, label }) => {
                const active = key === sortKey;
                return (
                  <th
                    key={key}
                    scope="col"
                    role="columnheader"
                    aria-sort={active ? dir : undefined}
                    className="px-4 py-2.5 font-semibold"
                  >
                    <button
                      type="button"
                      onClick={() => onSort(key)}
                      aria-label={`Sort by ${label}`}
                      className="inline-flex items-center gap-1 rounded uppercase tracking-widest transition hover:text-zinc-200 focus-visible:outline focus-visible:outline-2 focus-visible:outline-sky-300"
                    >
                      {label}
                      {active ? (
                        <span aria-hidden className="text-sky-300">
                          {dir === "ascending" ? "▲" : "▼"}
                        </span>
                      ) : null}
                    </button>
                  </th>
                );
              })}
            </tr>
          </thead>
          <tbody className="divide-y divide-white/5">
            {!processes ? (
              <tr role="row">
                <td
                  role="gridcell"
                  colSpan={COLUMNS.length}
                  className="px-4 py-10 text-center text-sm text-zinc-400"
                >
                  Waiting for process data…
                </td>
              </tr>
            ) : shown === 0 ? (
              <tr role="row">
                <td
                  role="gridcell"
                  data-testid="process-filter-empty"
                  colSpan={COLUMNS.length}
                  className="px-4 py-10 text-center text-sm text-zinc-400"
                >
                  No processes match “{query.trim()}”.
                </td>
              </tr>
            ) : (
              rows.map((p, idx) => (
                <tr
                  key={`${p.pid}-${p.name}`}
                  role="row"
                  aria-rowindex={idx + 2}
                  className="transition-colors hover:bg-white/[0.04]"
                >
                  <td
                    role="gridcell"
                    className="max-w-[260px] truncate px-4 py-2.5 font-medium text-zinc-100"
                    title={p.name || undefined}
                  >
                    {p.name}
                    {p.accessDenied ? <RequiresElevationChip /> : null}
                  </td>
                  <td role="gridcell" className="px-4 py-2.5 tabular-nums text-zinc-300">
                    {p.pid}
                  </td>
                  <td role="gridcell" className="px-4 py-2.5 tabular-nums text-zinc-300">
                    {formatBytes(p.workingSetBytes)}
                  </td>
                  <td role="gridcell" className="px-4 py-2.5 tabular-nums text-zinc-300">
                    {formatBytes(p.privateBytes)}
                  </td>
                  <td role="gridcell" className="px-4 py-2.5 tabular-nums text-zinc-300">
                    {formatCpu(p.cpuPercent)}
                  </td>
                </tr>
              ))
            )}
          </tbody>
        </table>
      </div>
    </section>
  );
}
