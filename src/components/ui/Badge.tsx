/**
 * Badge — Fluent pill primitive (Step 8).
 *
 * Thin wrapper for Live pill, budget badges, commit pills. Restrained:
 * rounded-full, hairline border, subtle wash, no neon gradient.
 * Variants map to semantic roles already in use; default is neutral zinc.
 */

import * as React from "react";

type Variant = "default" | "success" | "warning" | "danger" | "info" | "sky";

export type BadgeProps = React.HTMLAttributes<HTMLSpanElement> & {
  variant?: Variant;
};

const base =
  "inline-flex items-center gap-1.5 rounded-full border px-2.5 py-1 text-xs font-medium";

const variantCls: Record<Variant, string> = {
  default: "border-white/10 bg-white/[0.06] text-zinc-300",
  success: "border-emerald-500/20 bg-emerald-500/10 text-emerald-300",
  warning: "border-amber-500/20 bg-amber-500/10 text-amber-200",
  danger: "border-red-500/20 bg-red-500/10 text-red-300",
  info: "border-white/10 bg-white/[0.04] text-zinc-300",
  sky: "border-sky-500/20 bg-sky-500/10 text-sky-300",
};

export function Badge({
  variant = "default",
  className = "",
  ...props
}: BadgeProps) {
  return (
    <span
      className={[base, variantCls[variant], className]
        .filter(Boolean)
        .join(" ")}
      {...props}
    />
  );
}
