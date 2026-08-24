import { useMemo } from "react";
import type { ProcessSnapshot } from "../../lib/types";
import { REQUIRES_ELEVATION_TOOLTIP } from "../../lib/elevation";
import { DASH, formatBytes, formatCpu } from "../../lib/format";

type Props = {
  processes: ProcessSnapshot[] | null;
};

function sortByWorkingSetDesc(list: ProcessSnapshot[]): ProcessSnapshot[] {
  return [...list].sort((a, b) => {
    const aw = a.workingSetBytes ?? 0;
    const bw = b.workingSetBytes ?? 0;
    return bw - aw;
  });
}

export function topTen(list: ProcessSnapshot[] | null): ProcessSnapshot[] {
  if (!list || list.length === 0) return [];
  return sortByWorkingSetDesc(list).slice(0, 10);
}

/** Inline per-row affordance for access-denied rows (spec §18 + §25).
 *  Exported for the Diagnostics table (P6-T1), which shares the affordance. */
export function RequiresElevationChip() {
  return (
    <span
      data-testid="requires-elevation"
      title={REQUIRES_ELEVATION_TOOLTIP}
      className="ml-2 inline-flex max-w-[220px] items-center gap-1 truncate rounded-full border border-white/10 bg-white/[0.06] px-2 py-0.5 align-middle text-[11px] font-medium text-zinc-300"
    >
      <svg aria-hidden className="h-3 w-3 shrink-0" viewBox="0 0 16 16" fill="currentColor">
        <path d="M4 6a4 4 0 1 1 8 0v1h.5A1.5 1.5 0 0 1 14 8.5v5A1.5 1.5 0 0 1 12.5 15h-9A1.5 1.5 0 0 1 2 13.5v-5A1.5 1.5 0 0 1 3.5 7H4V6Zm5 1V6a1 1 0 1 0-2 0v1h2Z" />
      </svg>
      Requires elevation
    </span>
  );
}

export function ProcessTable({ processes }: Props) {
  const rows = useMemo(() => topTen(processes), [processes]);

  const empty = !processes || processes.length === 0;

  return (
    <div
      className="overflow-hidden rounded-xl border border-white/10 bg-white/[0.04] backdrop-blur-xl shadow-[0_8px_32px_rgba(0,0,0,0.35),inset_0_1px_0_rgba(255,255,255,0.05)]"
      role="region"
      aria-label="Top processes by working set"
    >
      <div className="flex items-center justify-between border-b border-white/10 px-5 py-3">
        <h2 className="text-sm font-semibold tracking-tight text-zinc-100">Top processes</h2>
        <span className="text-xs text-zinc-500">by Working Set</span>
      </div>

      <div className="overflow-x-auto">
        <table className="w-full text-left text-sm" role="grid" aria-rowcount={rows.length + 1}>
          <thead className="bg-white/[0.04] text-xs uppercase tracking-widest text-zinc-400">
            <tr role="row">
              <th scope="col" className="px-4 py-2.5 font-semibold" role="columnheader">
                Name
              </th>
              <th scope="col" className="px-4 py-2.5 font-semibold tabular-nums" role="columnheader">
                PID
              </th>
              <th scope="col" className="px-4 py-2.5 font-semibold" role="columnheader">
                Working Set
              </th>
              <th scope="col" className="px-4 py-2.5 font-semibold" role="columnheader">
                Private Bytes
              </th>
              <th scope="col" className="px-4 py-2.5 font-semibold" role="columnheader">
                CPU%
              </th>
            </tr>
          </thead>
          <tbody className="divide-y divide-white/5">
            {empty ? (
              <tr role="row">
                <td colSpan={5} className="px-4 py-10 text-center text-sm text-zinc-500" role="gridcell">
                  Waiting for process data…
                </td>
              </tr>
            ) : (
              rows.map((p) => (
                <tr
                  key={`${p.pid}-${p.name}`}
                  role="row"
                  className="hover:bg-white/[0.04] transition-colors"
                >
                  <td className="px-4 py-2.5 font-medium text-zinc-100 max-w-[260px] truncate" role="gridcell" title={p.name}>
                    {p.name || DASH}
                    {p.accessDenied ? <RequiresElevationChip /> : null}
                  </td>
                  <td className="px-4 py-2.5 tabular-nums text-zinc-300" role="gridcell">
                    {p.pid}
                  </td>
                  <td className="px-4 py-2.5 tabular-nums text-zinc-300" role="gridcell">
                    {formatBytes(p.workingSetBytes)}
                  </td>
                  <td className="px-4 py-2.5 tabular-nums text-zinc-300" role="gridcell">
                    {formatBytes(p.privateBytes)}
                  </td>
                  <td className="px-4 py-2.5 tabular-nums text-zinc-300" role="gridcell">
                    {formatCpu(p.cpuPercent)}
                  </td>
                </tr>
              ))
            )}
          </tbody>
        </table>
      </div>

      {!empty && rows.length === 0 ? (
        <div className="px-4 py-6 text-center text-sm text-zinc-500">No processes available</div>
      ) : null}
    </div>
  );
}
