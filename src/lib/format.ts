/** Format helpers for the dashboard — pure functions, no side effects. */

const GIB = 1024 ** 3;
const MIB = 1024 ** 2;

const EM_DASH = "—";

/** Convert bytes to GiB. */
export function bytesToGiB(bytes: number): number {
  return bytes / GIB;
}

/** Render bytes as GiB with 2 decimals or MiB when <1 GiB. None -> em dash. */
export function formatBytes(bytes: number | null | undefined): string {
  if (bytes == null) return EM_DASH;
  if (bytes >= GIB) return `${(bytes / GIB).toFixed(2)} GB`;
  if (bytes >= MIB) return `${(bytes / MIB).toFixed(1)} MB`;
  if (bytes >= 1024) return `${(bytes / 1024).toFixed(1)} KB`;
  return `${bytes} B`;
}

/** Render bytes strictly as GB (used for tiles wanting GB label). None -> em dash. */
export function formatGb(bytes: number | null | undefined): string {
  if (bytes == null) return EM_DASH;
  return `${(bytes / GIB).toFixed(2)} GB`;
}

/** Render percentage 0-100. None -> em dash. */
export function formatPercent(value: number | null | undefined): string {
  if (value == null || !Number.isFinite(value)) return EM_DASH;
  return `${value.toFixed(1)}%`;
}

/** Render CPU percent. None -> em dash, otherwise 1 decimal. */
export function formatCpu(value: number | null | undefined): string {
  if (value == null || !Number.isFinite(value)) return EM_DASH;
  return `${value.toFixed(1)}%`;
}

/**
 * Helper for tiles: compute used % from used/total. Returns null when total is
 * zero or either is null to avoid fabricated numbers.
 */
export function ratioPercent(part: number | null | undefined, total: number | null | undefined): number | null {
  if (part == null || total == null || total === 0) return null;
  return (part / total) * 100;
}

export const DASH = EM_DASH;
