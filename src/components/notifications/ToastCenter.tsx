/**
 * ToastCenter — in-app Fluent acrylic toast stack (plan Step 7).
 *
 * Stack is `role="region"` with `aria-label` + per-item `role="status"` `aria-live="polite"`.
 * Auto-dismiss 6s per toast; prefers-reduced-motion disables slide (via App.css global rule
 * collapsing all transitions to 0.01ms — plus this component's animation is motion-reduce:none).
 * Wire: listens to `notifications://toast` Tauri event (emitted alongside tauri-plugin-notification OS toast).
 */

import { useEffect, useRef, useState } from "react";
import { onToast, type ToastPayload } from "../../lib/notifications";
import { ToastItem } from "./ToastItem";

type ToastWithId = ToastPayload & { id: string };

function nextId(): string {
  // crypto.randomUUID when available, else timestamp+random
  try {
    const c = globalThis.crypto as unknown as { randomUUID?: () => string } | undefined;
    if (c?.randomUUID) return c.randomUUID();
  } catch {
    // ignore
  }
  return `${Date.now()}-${Math.floor(Math.random() * 1e9)}`;
}

const AUTO_DISMISS_MS = 6000;

export function ToastCenter() {
  const [toasts, setToasts] = useState<ToastWithId[]>([]);
  const timers = useRef<Map<string, ReturnType<typeof setTimeout>>>(new Map());

  const dismiss = (id: string) => {
    const t = timers.current.get(id);
    if (t) {
      clearTimeout(t);
      timers.current.delete(id);
    }
    setToasts((prev) => prev.filter((x) => x.id !== id));
  };

  const addToast = (payload: ToastPayload) => {
    const id = nextId();
    const item: ToastWithId = { ...payload, id };
    setToasts((prev) => [...prev, item].slice(-5)); // cap 5 visible
    const handle = setTimeout(() => dismiss(id), AUTO_DISMISS_MS);
    timers.current.set(id, handle);
  };

  useEffect(() => {
    let unlisten: (() => void) | undefined;
    let cancelled = false;
    onToast((payload) => {
      if (cancelled) return;
      addToast(payload);
    })
      .then((fn) => {
        if (cancelled) {
          fn();
        } else {
          unlisten = fn;
        }
      })
      .catch(() => {
        // Tauri event bridge unavailable (e.g., pure browser test without Tauri) — remain empty.
      });
    return () => {
      cancelled = true;
      if (unlisten) unlisten();
      for (const h of timers.current.values()) clearTimeout(h);
      timers.current.clear();
    };
  }, []);

  if (toasts.length === 0) return null;

  return (
    <div
      data-testid="toast-center"
      role="region"
      aria-label="Notifications"
      aria-live="polite"
      className="pointer-events-none fixed bottom-4 right-4 z-50 flex flex-col gap-2"
    >
      {/* Per-toast role=status inside list, container is polite region */}
      {toasts.map((t) => (
        <ToastItem key={t.id} toast={t} onDismiss={dismiss} />
      ))}
      {/* Reduced-motion note: slideIn animation collapses to none via App.css prefers-reduced-motion rule + motion-reduce class on items */}
      <style>{`@keyframes slideIn { from { opacity:0; transform: translateY(8px) } to { opacity:1; transform: translateY(0) } }`}</style>
    </div>
  );
}
