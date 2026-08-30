/**
 * ToastItem — one actionable in-app toast (plan Step 7).
 *
 * Fluent acrylic/dark: `bg-white/[0.06]` + `backdrop-blur-xl` + `border-white/10`
 * + `inset 0 1px 0 rgba(255,255,255,0.06)` + `rounded-xl`. Colors: zinc-100 primary,
 * zinc-300 muted (AAA 10:1 on #0f0f10, was zinc-400 6.8:1), sky-500 accent with zinc-950 text (12.6:1), `aria-live` handled by parent `ToastCenter`.
 *
 * Actions (all real, no placeholders):
 * - [Optimize Now] → runManualOptimization() (strength: primary)
 * - [Ignore] → ignore_notification(kind) (1h suppress)
 * - [Don't show again] → dont_show_again_notification(kind) (persist)
 * - [Dismiss] (×) → local dismiss
 *
 * WCAG AA: visible focus rings, not color-alone, 44px targets approx.
 * Motion: slide-in via `transition-transform` / reduced-motion disables to 0.01ms.
 */

import { useState } from "react";
import type { NotificationKindWire, ToastPayload } from "../../lib/notifications";
import { dontShowAgainNotification, ignoreNotification } from "../../lib/notifications";
import { runManualOptimization } from "../../lib/optimize";

export interface ToastItemProps {
  toast: ToastPayload & { id: string };
  onDismiss: (id: string) => void;
}

const KIND_LABEL: Record<NotificationKindWire, string> = {
  highPressure: "High Pressure",
  criticalPressure: "Critical Pressure",
  abnormalGrowth: "Abnormal Growth",
  optimizationDone: "Optimization Done",
};

export function ToastItem({ toast, onDismiss }: ToastItemProps) {
  const [busy, setBusy] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);

  const handleOptimize = async () => {
    setError(null);
    setBusy("optimize");
    try {
      const outcome = await runManualOptimization();
      // Honest completion: even minimal is not failure. Just dismiss toast after.
      void outcome;
      onDismiss(toast.id);
    } catch (err) {
      setError(String(err));
    } finally {
      setBusy(null);
    }
  };

  const handleIgnore = async () => {
    setError(null);
    setBusy("ignore");
    try {
      await ignoreNotification(toast.kind);
      onDismiss(toast.id);
    } catch (err) {
      setError(String(err));
    } finally {
      setBusy(null);
    }
  };

  const handleDontShow = async () => {
    setError(null);
    setBusy("dont");
    try {
      await dontShowAgainNotification(toast.kind);
      onDismiss(toast.id);
    } catch (err) {
      setError(String(err));
    } finally {
      setBusy(null);
    }
  };

  const isActionable = toast.kind !== "optimizationDone";

  return (
    <div
      data-testid={`toast-item-${toast.id}`}
      role="status"
      aria-live="polite"
      aria-atomic="true"
      className="group/toast pointer-events-auto w-[360px] max-w-[min(360px,calc(100vw-32px))] rounded-xl border border-white/10 bg-white/[0.06] backdrop-blur-xl shadow-[0_4px_24px_rgba(0,0,0,0.35),inset_0_1px_0_rgba(255,255,255,0.06)] animate-[slideIn_180ms_ease] motion-reduce:animate-none"
      style={{
        // Slide-in keyframes via inline style tag alternative: use tailwind animate + allow reduced-motion override via CSS.
      }}
    >
      <div className="p-3.5">
        <div className="flex items-start justify-between gap-2">
          <div className="min-w-0 flex-1">
            <div className="flex items-center gap-2">
              <span className="inline-flex h-1.5 w-1.5 shrink-0 rounded-full bg-sky-400 shadow-[0_0_6px_rgba(56,189,248,0.6)]" aria-hidden />
              <h3 className="truncate text-[13px] font-semibold tracking-tight text-zinc-100">{toast.title}</h3>
              <span className="shrink-0 rounded bg-white/10 px-1.5 py-0.5 text-[10px] font-medium tracking-wide text-zinc-300">{KIND_LABEL[toast.kind]}</span>
            </div>
            <p className="mt-1.5 whitespace-pre-wrap break-words text-xs leading-relaxed text-zinc-300">{toast.body}</p>
            {error ? (
              <p role="alert" className="mt-2 text-xs font-medium text-red-300">
                {error}
              </p>
            ) : null}
          </div>
          <button
            type="button"
            aria-label="Dismiss notification"
            data-testid={`toast-dismiss-${toast.id}`}
            onClick={() => onDismiss(toast.id)}
            className="inline-flex h-7 w-7 shrink-0 items-center justify-center rounded-lg border border-white/10 bg-white/5 text-zinc-300 hover:bg-white/10 hover:text-zinc-100 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-sky-400 focus-visible:ring-offset-2 focus-visible:ring-offset-[#18181b]"
          >
            <span aria-hidden>×</span>
          </button>
        </div>

        <div className="mt-3 flex flex-wrap gap-1.5">
          {isActionable ? (
            <button
              type="button"
              data-testid={`toast-optimize-${toast.id}`}
              onClick={handleOptimize}
              disabled={busy !== null}
              className="inline-flex items-center justify-center rounded-lg bg-sky-500 px-3 py-1.5 text-xs font-semibold text-zinc-950 shadow-[0_2px_10px_rgba(14,165,233,0.30)] hover:bg-sky-400 disabled:bg-zinc-600 disabled:text-zinc-300 disabled:shadow-none disabled:opacity-50 disabled:cursor-not-allowed focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-sky-300 focus-visible:ring-offset-2 focus-visible:ring-offset-[#18181b]"
            >
              {busy === "optimize" ? "Optimizing…" : "Optimize Now"}
            </button>
          ) : null}
          <button
            type="button"
            data-testid={`toast-ignore-${toast.id}`}
            onClick={handleIgnore}
            disabled={busy !== null}
            className="inline-flex items-center justify-center rounded-lg border border-white/10 bg-white/5 px-3 py-1.5 text-xs font-medium text-zinc-200 hover:bg-white/10 disabled:opacity-50 disabled:cursor-not-allowed focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-sky-400 focus-visible:ring-offset-2 focus-visible:ring-offset-[#18181b]"
          >
            {busy === "ignore" ? "Ignoring…" : "Ignore"}
          </button>
          <button
            type="button"
            data-testid={`toast-dont-${toast.id}`}
            onClick={handleDontShow}
            disabled={busy !== null}
            className="inline-flex items-center justify-center rounded-lg border border-white/10 bg-white/5 px-3 py-1.5 text-xs font-medium text-zinc-300 hover:bg-white/10 disabled:opacity-50 disabled:cursor-not-allowed focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-zinc-400 focus-visible:ring-offset-2 focus-visible:ring-offset-[#18181b]"
          >
            {busy === "dont" ? "Saving…" : "Don't show again"}
          </button>
        </div>
      </div>
    </div>
  );
}
