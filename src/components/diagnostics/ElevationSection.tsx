/**
 * ElevationSection (plan P5-T5, spec Section 25 model).
 *
 * Hosts the ONE user-initiated route to elevation: a plain "Restart
 * elevated" button that opens a confirm dialog explaining exactly what
 * elevation enables and what does not change, with Cancel as the default
 * button. Deliberately calm styling — no urgency colors (spec 16); this is
 * an optional capability upgrade, not a warning.
 */

import { useEffect, useRef, useState } from "react";

import {
  ELEVATION_DIALOG_COPY,
  getElevationStatus,
  requestElevation,
  type ElevationResult,
} from "../../lib/elevation";

type Phase =
  | { state: "idle" }
  | { state: "confirming" }
  | { state: "submitting" }
  | { state: "declined" }
  | { state: "launched" }
  | { state: "failed"; reason: string };

export function ElevationSection() {
  const [phase, setPhase] = useState<Phase>({ state: "idle" });
  const [alreadyElevated, setAlreadyElevated] = useState<boolean | null>(null);
  const cancelRef = useRef<HTMLButtonElement | null>(null);
  const dialogRef = useRef<HTMLDivElement | null>(null);
  const prevFocusRef = useRef<HTMLElement | null>(null);

  useEffect(() => {
    let cancelled = false;
    getElevationStatus()
      .then((elevated) => {
        if (!cancelled) setAlreadyElevated(elevated);
      })
      .catch(() => {
        // Unknown status — keep null and leave the button usable; the
        // dialog still explains everything honestly.
      });
    return () => {
      cancelled = true;
    };
  }, []);

  // Cancel is the DEFAULT button: it takes focus when the dialog opens, so
  // Enter/Escape both mean "no" until the user deliberately chooses restart.
  // Store previous focus to restore on close (AAA focus management).
  useEffect(() => {
    if (phase.state === "confirming") {
      prevFocusRef.current = document.activeElement as HTMLElement | null;
      cancelRef.current?.focus();
    } else if (phase.state === "idle" && prevFocusRef.current) {
      prevFocusRef.current.focus();
      prevFocusRef.current = null;
    }
  }, [phase.state]);

  // Escape + focus-trap: keep Tab cycling inside dialog, Escape closes.
  // No positive tabindex, no hang — Tab is explicitly trapped between
  // Cancel and Confirm (the only focusable elements), wrapping.
  useEffect(() => {
    if (phase.state !== "confirming" && phase.state !== "submitting") return;
    function onKey(event: KeyboardEvent) {
      if (event.key === "Escape") {
        event.preventDefault();
        setPhase({ state: "idle" });
        return;
      }
      if (event.key === "Tab") {
        const dialog = dialogRef.current;
        if (!dialog) return;
        const focusable = Array.from(
          dialog.querySelectorAll<HTMLElement>(
            'button:not([disabled]), [href], input:not([disabled]), select:not([disabled]), textarea:not([disabled]), [tabindex]:not([tabindex="-1"])',
          ),
        ).filter((el) => !el.hasAttribute("disabled") && el.getAttribute("aria-hidden") !== "true");
        if (focusable.length === 0) return;
        const first = focusable[0]!;
        const last = focusable[focusable.length - 1]!;
        if (event.shiftKey) {
          if (document.activeElement === first) {
            event.preventDefault();
            last.focus();
          }
        } else {
          if (document.activeElement === last) {
            event.preventDefault();
            first.focus();
          }
        }
      }
    }
    document.addEventListener("keydown", onKey);
    return () => document.removeEventListener("keydown", onKey);
  }, [phase.state]);

  function confirmRestart() {
    setPhase({ state: "submitting" });
    requestElevation()
      .then((result: ElevationResult) => {
        if (result.status === "launched") setPhase({ state: "launched" });
        else if (result.status === "declinedByUser") setPhase({ state: "declined" });
        else setPhase({ state: "failed", reason: result.reason });
      })
      .catch((err: unknown) =>
        setPhase({
          state: "failed",
          reason: err instanceof Error ? err.message : String(err),
        }),
      );
  }

  const copy = ELEVATION_DIALOG_COPY;

  return (
    <section
      className="overflow-hidden rounded-xl border border-white/10 bg-white/[0.04] backdrop-blur-xl shadow-[0_8px_32px_rgba(0,0,0,0.35),inset_0_1px_0_rgba(255,255,255,0.05)]"
      aria-label="Privileges"
    >
      <div className="flex items-center justify-between border-b border-white/10 px-5 py-3">
        <h2 className="text-sm font-semibold tracking-tight text-zinc-100">Privileges</h2>
        <span className="text-xs text-zinc-300">Diagnostics &amp; settings</span>
      </div>

      <div className="space-y-3 px-5 py-4">
        <p className="text-sm text-zinc-300">
          SefiRAM runs unelevated by default and shows every metric Windows allows without
          admin rights. Rows marked{" "}
          <span className="inline-flex items-center gap-1 text-zinc-200">
            <svg aria-hidden className="inline h-3 w-3" viewBox="0 0 16 16" fill="currentColor">
              <path d="M4 6a4 4 0 1 1 8 0v1h.5A1.5 1.5 0 0 1 14 8.5v5A1.5 1.5 0 0 1 12.5 15h-9A1.5 1.5 0 0 1 2 13.5v-5A1.5 1.5 0 0 1 3.5 7H4V6Zm5 1V6a1 1 0 1 0-2 0v1h2Z" />
            </svg>
            Requires elevation
          </span>{" "}
          would reveal more detail in an elevated session.
        </p>

        <div className="flex flex-wrap items-center gap-3">
          <button
            type="button"
            data-testid="restart-elevated-button"
            disabled={phase.state === "submitting" || phase.state === "launched"}
            onClick={() => setPhase({ state: "confirming" })}
            className="rounded-lg border border-white/10 bg-transparent px-4 py-2 text-sm font-medium text-zinc-300 transition hover:bg-white/5 disabled:cursor-wait disabled:opacity-50 focus-visible:outline focus-visible:outline-2 focus-visible:outline-zinc-400"
          >
            Restart elevated
          </button>
          {alreadyElevated === true && (
            <span data-testid="elevated-now-note" role="status" className="text-xs text-zinc-300">
              Already running elevated — full metrics are active.
            </span>
          )}
          {phase.state === "declined" && (
            <span data-testid="elevation-declined-note" role="status" className="text-xs text-zinc-300">
              UAC prompt declined — still running unelevated.
            </span>
          )}
          {phase.state === "failed" && (
            <span data-testid="elevation-failed-note" role="alert" className="text-xs text-red-300">
              Could not relaunch: {phase.reason}
            </span>
          )}
          {phase.state === "launched" && (
            <span data-testid="elevation-launched-note" role="status" className="text-xs text-zinc-300">
              Launching elevated instance… this window closes shortly.
            </span>
          )}
        </div>
      </div>

      {(phase.state === "confirming" || phase.state === "submitting") && (
        <div
          className="fixed inset-0 z-50 flex items-center justify-center bg-black/60 p-6"
          onClick={() => setPhase({ state: "idle" })}
        >
          <div
            ref={dialogRef}
            role="dialog"
            aria-modal="true"
            aria-labelledby="elevation-dialog-title"
            data-testid="elevation-dialog"
            className="w-full max-w-lg space-y-4 rounded-xl border border-white/10 bg-[#1b1b1f] p-6 shadow-[0_16px_48px_rgba(0,0,0,0.5)]"
            onClick={(e) => e.stopPropagation()}
          >
            <h3 id="elevation-dialog-title" className="text-base font-semibold tracking-tight text-zinc-100">
              {copy.title}
            </h3>

            <div>
              <p className="mb-1.5 text-sm font-medium text-zinc-200">{copy.enablesHeading}</p>
              <ul data-testid="elevation-enables-list" className="list-disc space-y-1 pl-5 text-sm text-zinc-300">
                {copy.enables.map((line) => (
                  <li key={line}>{line}</li>
                ))}
              </ul>
            </div>

            <div>
              <p className="mb-1.5 text-sm font-medium text-zinc-200">{copy.unchangedHeading}</p>
              <ul data-testid="elevation-unchanged-list" className="list-disc space-y-1 pl-5 text-sm text-zinc-300">
                {copy.unchanged.map((line) => (
                  <li key={line}>{line}</li>
                ))}
              </ul>
            </div>

            <p className="text-xs leading-relaxed text-zinc-300">{copy.windowsNote} {copy.closesNote}</p>

            <div className="flex justify-end gap-2 pt-1">
              <button
                type="button"
                ref={cancelRef}
                data-testid="elevation-cancel-button"
                autoFocus
                onClick={() => setPhase({ state: "idle" })}
                className="rounded-lg border border-white/10 bg-transparent px-4 py-2 text-sm font-medium text-zinc-200 transition hover:bg-white/5 focus-visible:outline focus-visible:outline-2 focus-visible:outline-zinc-400"
              >
                Cancel
              </button>
              <button
                type="button"
                data-testid="elevation-confirm-button"
                disabled={phase.state === "submitting"}
                onClick={confirmRestart}
                className="rounded-lg border border-sky-500/20 bg-sky-500/10 px-4 py-2 text-sm font-semibold text-sky-300 transition hover:bg-sky-500/20 disabled:cursor-wait disabled:opacity-50 focus-visible:outline focus-visible:outline-2 focus-visible:outline-sky-300"
              >
                {phase.state === "submitting" ? "Waiting for UAC…" : "Restart elevated"}
              </button>
            </div>
          </div>
        </div>
      )}
    </section>
  );
}
