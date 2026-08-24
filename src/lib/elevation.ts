/**
 * Elevation wire contract (plan P5-T5, spec Section 25 model) — TypeScript
 * mirror of `src-tauri/src/commands.rs` `ElevationResultWire`, 1:1 camelCase
 * under strict mode.
 *
 * The relaunch is user-initiated ONLY: these wrappers are called from the
 * explicit confirm dialog in ElevationSection and nowhere else. A declined
 * UAC prompt is a structured value (`declinedByUser`), never an exception;
 * the promise itself only rejects if the IPC layer fails outright.
 */

import { invoke } from "@tauri-apps/api/core";

/** Response of the `request_elevation` command (internally tagged). */
export type ElevationResult =
  | { status: "launched" }
  | { status: "declinedByUser" }
  | { status: "failed"; reason: string };

/**
 * Relaunch SefiRAM elevated via ShellExecuteEx + runas (spec Section 25).
 * The backend shows no dialog of its own — Windows shows the UAC prompt on
 * the secure desktop; the explaining dialog is this UI's job BEFORE calling.
 */
export function requestElevation(): Promise<ElevationResult> {
  return invoke<ElevationResult>("request_elevation");
}

/** Whether THIS process already runs with an administrator token. */
export function getElevationStatus(): Promise<boolean> {
  return invoke<boolean>("get_elevation_status");
}

/**
 * Exact copy blocks of the explain-dialog (spec Section 25 rule 4: "a
 * dialog explaining exactly what elevation enables"). Kept as data so the
 * component renders it verbatim and tests pin the wording once.
 */
export const ELEVATION_DIALOG_COPY = {
  title: "Restart SefiRAM elevated?",
  enablesHeading: "What elevation enables",
  enables: [
    "Full metrics for processes owned by other users (working set, private bytes, CPU, start time).",
    "Detail rows for SYSTEM services that are access-denied while unelevated.",
  ],
  unchangedHeading: "What does NOT change",
  unchanged: [
    "SefiRAM still never kills any process.",
    "It still never purges the standby list.",
    "Every optimization still passes the same SafetyManager gate.",
  ],
  windowsNote:
    "Windows will show a User Account Control prompt on the secure desktop. Decline it there at any time; nothing changes until you approve it.",
  closesNote:
    "After you approve, the unelevated window closes and the elevated instance takes over.",
} as const;

export const REQUIRES_ELEVATION_TOOLTIP =
  "Requires elevation — this row shows fewer details because SefiRAM runs unelevated by default. Restarting elevated (Diagnostics & settings) enables full metrics for processes owned by other users or SYSTEM.";
