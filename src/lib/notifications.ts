/**
 * Notifications IPC + event helpers (plan Step 7).
 *
 * Thin wrappers over `src-tauri/src/notify.rs` seams:
 * - `notifications://toast` event emitted alongside `tauri-plugin-notification`
 *   (keep OS toast fallback; no new plugin)
 * - `ignore_notification(kind)` → `NotificationManager::set_ignore` (1h, session)
 * - `dont_show_again_notification(kind)` → `set_dont_show_again` (persists to notifications.json)
 *
 * Wire names reuse `NotificationKind`'s serde camelCase single source
 * (`highPressure` | `criticalPressure` | `abnormalGrowth` | `optimizationDone`)
 * so the in-app `ToastCenter` needs no second mapping.
 */

import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";

export type NotificationKindWire =
  | "highPressure"
  | "criticalPressure"
  | "abnormalGrowth"
  | "optimizationDone";

export const NOTIFICATION_KINDS: readonly NotificationKindWire[] = [
  "highPressure",
  "criticalPressure",
  "abnormalGrowth",
  "optimizationDone",
] as const;

/** Payload emitted on `notifications://toast` — mirrors `notify.rs` `ToastPayload` (camelCase). */
export interface ToastPayload {
  kind: NotificationKindWire;
  title: string;
  body: string;
}

/** Event name — keep 1:1 with `notify.rs` `TOAST_EVENT`. */
export const TOAST_EVENT = "notifications://toast" as const;

/** Trust-boundary check mirroring `parse_notification_kind_wire`. */
export function isNotificationKindWire(value: string): value is NotificationKindWire {
  return (NOTIFICATION_KINDS as readonly string[]).includes(value);
}

/** Suppress `kind` for 1 hour (session-scoped). */
export async function ignoreNotification(kind: NotificationKindWire): Promise<void> {
  return invoke<void>("ignore_notification", { kind });
}

/** Permanently silence `kind` (persists to notifications.json). */
export async function dontShowAgainNotification(kind: NotificationKindWire): Promise<void> {
  return invoke<void>("dont_show_again_notification", { kind });
}

/** Subscribe to in-app toast events. Returns Tauri `UnlistenFn`. */
export async function onToast(
  handler: (payload: ToastPayload) => void,
): Promise<UnlistenFn> {
  return listen<ToastPayload>(TOAST_EVENT, (event) => {
    handler(event.payload);
  });
}
