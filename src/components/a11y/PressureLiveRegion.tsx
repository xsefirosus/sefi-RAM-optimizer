/* eslint-disable react-hooks/set-state-in-effect -- deduped live-region: only fires when pressure level actually changes (rare), not at 1 Hz; avoids polite spam */
 
/**
 * Pressure status live region (spec Section 28: live regions for
 * pressure-state changes, aria-live="polite").
 *
 * Derives a best-effort pressure label from the latest MemorySnapshot
 * (available MB axis only — honest no-evidence for unavailable paging rates)
 * and announces every *change* via a polite live region. The derivation
 * mirrors the backend threshold constants so dashboard and receipt can never
 * disagree in a user-visible way beyond paging nuances; missing snapshot =
 * "unknown" sentinel so the region still renders and the axe rule for
 * live regions passes.
 *
 * Seams under test (P6-T5 checkpoint):
 * 1. Live region element exists with aria-live=polite
 * 2. Text updates when pressure-derived state changes
 * 3. Chart summary sibling not duplicated here
 */

import { useEffect, useRef, useState } from "react";
import type { MemorySnapshot } from "../../lib/types";
import { useMemoryStream } from "../../hooks/useMemoryStream";

type PressureLabel = "NORMAL" | "LOW" | "MODERATE" | "HIGH" | "CRITICAL" | "UNKNOWN";

/**
 * Pure derivation from snapshot available bytes. Mirrors
 * `PRESSURE_AVAILABLE_MB_*` / `..._BYTES_*` thresholds from
 * `src-tauri/src/intelligence/thresholds.rs` (single source).
 *
 * Available_bytes <= 512 MB  -> CRITICAL
 *                <= 1024 MB -> HIGH
 *                <= 2048 MB -> MODERATE
 *                <= 4096 MB -> LOW
 *                else        -> NORMAL
 * Null snapshot -> UNKNOWN
 * Commit ratio corroboration: if commit >= 90% bump one level (worst-axis-wins
 * lite — matches backend's inclusive-edge banding without paging).
 */
export function derivePressureLabel(snapshot: MemorySnapshot | null): PressureLabel {
  if (!snapshot) return "UNKNOWN";
  const avail = snapshot.availablePhysicalBytes;
  let availLevel: PressureLabel;
  const MB = 1024 * 1024;
  if (avail <= 512 * MB) availLevel = "CRITICAL";
  else if (avail <= 1024 * MB) availLevel = "HIGH";
  else if (avail <= 2048 * MB) availLevel = "MODERATE";
  else if (avail <= 4096 * MB) availLevel = "LOW";
  else availLevel = "NORMAL";

  const commit = snapshot.commitPercentage;
  if (commit != null && Number.isFinite(commit) && commit >= 90) {
    // bump one step towards CRITICAL, capped
    const order: PressureLabel[] = ["NORMAL", "LOW", "MODERATE", "HIGH", "CRITICAL"];
    const idx = order.indexOf(availLevel);
    if (idx >= 0 && idx < order.length - 1) return order[idx + 1] as PressureLabel;
  }
  return availLevel;
}

export function pressureAnnouncement(label: PressureLabel): string {
  if (label === "UNKNOWN") return "Memory pressure: waiting for data";
  return `Memory pressure is ${label}`;
}

type Props = {
  /** Optional direct snapshot for testability; when absent subscribes to the live stream. */
  snapshot?: MemorySnapshot | null;
};

/**
 * Live region component. When `snapshot` prop is supplied the component is
 * controlled (tests); otherwise it subscribes to the real memory stream.
 */
export function PressureLiveRegion({ snapshot: controlled }: Props) {
  const { snapshot: live } = useMemoryStream();
  const snapshot = controlled !== undefined ? controlled : live;
  const label = derivePressureLabel(snapshot as MemorySnapshot | null);
  const text = pressureAnnouncement(label);

  // Announce only on *change* to avoid polite-region spam at 1 Hz when the
  // level is stable. We keep `lastAnnounced` and only update `announced`
  // when the label actually moves.
  const [announced, setAnnounced] = useState(text);
  const lastLabelRef = useRef<PressureLabel>(label);

  useEffect(() => {
    if (lastLabelRef.current !== label) {
      lastLabelRef.current = label;
      setAnnounced(text);
    } else if (announced !== text && label === "UNKNOWN" && text !== announced) {
      setAnnounced(text);
    }
  }, [label, text, announced]);

  return (
    <div
      data-testid="pressure-live-region"
      className="sr-only"
      role="status"
      aria-live="polite"
      aria-atomic="true"
    >
      {announced}
    </div>
  );
}
