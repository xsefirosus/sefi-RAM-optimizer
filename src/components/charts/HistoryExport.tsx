/**
 * History export affordance (plan P1.1 Step 5 — History export).
 *
 * Frontend-only export via Blob + URL.createObjectURL + anchor download.
 * No new backend dep — reuses the `HistoryPointDto[]` already fetched by
 * `useHistoryRange` / `history_range` wire. Filename:
 * `sefiram-history-<range>s-<iso>.csv` (.json sibling). CSV columns:
 * `ts_ms,iso,used_gb,available_gb,commit_gb`; JSON is wire pretty-printed.
 *
 * Accessibility: buttons disabled when points empty, `aria-busy` while
 * serializing, honest empty-state text, visible focus rings, WCAG AA
 * contrast via zinc-300 on dark + sky accent. Fluent dark surface
 * `bg-white/[0.04] border-white/10 backdrop-blur` — subtle acrylic wash.
 */

import { useState } from "react";
import type { HistoryPointDto, HistoryRangeSecs } from "../../lib/history";

const GIB = 1024 ** 3;

/** Build a filesystem-safe filename for the export. */
export function historyFilename(
  rangeSecs: number,
  now: Date = new Date(),
  ext: "csv" | "json" = "csv",
): string {
  const iso = now.toISOString();
  // Windows forbids ':' in filenames — replace with '-' while keeping ISO readable.
  const safeIso = iso.replace(/:/g, "-");
  return `sefiram-history-${rangeSecs}s-${safeIso}.${ext}`;
}

/** CSV header — keep in sync with row builder below. */
export const HISTORY_CSV_HEADER = "ts_ms,iso,used_gb,available_gb,commit_gb";

function toGbString(bytes: number): string {
  if (!Number.isFinite(bytes)) return "";
  return (bytes / GIB).toFixed(6);
}

/** Serialize points to CSV text (header + rows). */
export function historyToCsv(points: readonly HistoryPointDto[]): string {
  const rows = points.map((p) => {
    const iso = new Date(p.tsMs).toISOString();
    return [
      String(p.tsMs),
      iso,
      toGbString(p.usedBytes),
      toGbString(p.availableBytes),
      toGbString(p.commitBytes),
    ].join(",");
  });
  return [HISTORY_CSV_HEADER, ...rows].join("\n");
}

/** Serialize points to pretty-printed JSON wire. */
export function historyToJson(
  points: readonly HistoryPointDto[],
  rangeSecs: number,
): string {
  return JSON.stringify({ rangeSecs, points }, null, 2);
}

function triggerDownload(content: string, mime: string, filename: string) {
  const blob = new Blob([content], { type: mime });
  const url = URL.createObjectURL(blob);
  const anchor = document.createElement("a");
  anchor.href = url;
  anchor.download = filename;
  // Must be in DOM for Firefox click to fire.
  anchor.style.display = "none";
  document.body.appendChild(anchor);
  anchor.click();
  // Revoke after a tick so the download has started.
  window.setTimeout(() => {
    URL.revokeObjectURL(url);
    anchor.remove();
  }, 1000);
}

type Props = {
  points: HistoryPointDto[] | null;
  rangeSecs: HistoryRangeSecs | number;
};

export function HistoryExport({ points, rangeSecs }: Props) {
  const [busy, setBusy] = useState<"csv" | "json" | null>(null);

  const isEmpty = !points || points.length === 0;
  const ariaBusy = busy !== null;

  const handleCsv = () => {
    if (isEmpty || !points) return;
    setBusy("csv");
    // Microtask so aria-busy paints before synchronous Blob work.
    // In jsdom the click is synchronous; keep busy visible for at least one frame.
    const csv = historyToCsv(points);
    const filename = historyFilename(rangeSecs, new Date(), "csv");
    try {
      triggerDownload(csv, "text/csv;charset=utf-8", filename);
    } finally {
      // Reset after next tick — keeps aria-busy true long enough for AT to announce.
      window.setTimeout(() => setBusy(null), 150);
    }
  };

  const handleJson = () => {
    if (isEmpty || !points) return;
    setBusy("json");
    const json = historyToJson(points, rangeSecs);
    const filename = historyFilename(rangeSecs, new Date(), "json");
    try {
      triggerDownload(json, "application/json;charset=utf-8", filename);
    } finally {
      window.setTimeout(() => setBusy(null), 150);
    }
  };

  return (
    <div
      role="group"
      aria-label="Export history"
      aria-busy={ariaBusy}
      className="inline-flex items-center gap-1.5"
    >
      <button
        type="button"
        data-testid="history-export-csv"
        disabled={isEmpty}
        aria-busy={busy === "csv"}
        aria-label="Export history as CSV"
        title={
          isEmpty ? "No samples in this window — nothing to export" : "Download CSV for current window"
        }
        onClick={handleCsv}
        className="inline-flex items-center justify-center gap-1.5 rounded-lg border border-white/10 bg-white/[0.06] px-3 py-1.5 text-xs font-medium text-zinc-300 backdrop-blur-xl transition-colors hover:bg-white/[0.08] hover:text-zinc-100 focus-visible:outline focus-visible:outline-2 focus-visible:outline-sky-400 focus-visible:outline-offset-2 disabled:cursor-not-allowed disabled:opacity-50"
      >
        {/* csv icon — minimal, decorative */}
        <svg aria-hidden="true" width="12" height="12" viewBox="0 0 12 12" fill="none">
          <path d="M6 2.5V6l2.5 1.5" stroke="currentColor" strokeWidth="1.2" strokeLinecap="round" strokeLinejoin="round" />
          <path d="M10 6A4 4 0 1 1 2 6a4 4 0 0 1 8 0Z" stroke="currentColor" strokeWidth="1.2" />
        </svg>
        CSV
      </button>
      <button
        type="button"
        data-testid="history-export-json"
        disabled={isEmpty}
        aria-busy={busy === "json"}
        aria-label="Export history as JSON"
        title={
          isEmpty ? "No samples in this window — nothing to export" : "Download JSON for current window"
        }
        onClick={handleJson}
        className="inline-flex items-center justify-center gap-1.5 rounded-lg border border-white/10 bg-white/[0.06] px-3 py-1.5 text-xs font-medium text-zinc-300 backdrop-blur-xl transition-colors hover:bg-white/[0.08] hover:text-zinc-100 focus-visible:outline focus-visible:outline-2 focus-visible:outline-sky-400 focus-visible:outline-offset-2 disabled:cursor-not-allowed disabled:opacity-50"
      >
        <svg aria-hidden="true" width="12" height="12" viewBox="0 0 12 12" fill="none">
          <path d="M3 5.5c0-1 .8-1.8 1.8-1.8H6M9 6.5c0 1-.8 1.8-1.8 1.8H6" stroke="currentColor" strokeWidth="1.2" strokeLinecap="round" />
          <path d="M4.5 3.5 3 6l1.5 2.5M7.5 3.5 9 6l-1.5 2.5" stroke="currentColor" strokeWidth="1.1" strokeLinecap="round" strokeLinejoin="round" />
        </svg>
        JSON
      </button>
      {isEmpty ? (
        <span className="sr-only" aria-live="polite">
          No samples in this window yet — nothing to export.
        </span>
      ) : null}
    </div>
  );
}
