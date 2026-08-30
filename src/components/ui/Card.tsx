/**
 * Card — Fluent acrylic surface primitive (Step 8).
 *
 * Restrained mica/acrylic: bg-white/[0.04–0.06] + backdrop-blur-xl +
 * border-white/10 + inset highlight shadow. Two variants unify the scattered
 * card surfaces (tiles/history vs metric/process) without layout churn.
 * No new deps, Segoe UI Variable inherited, 8-pt spacing (px-5 py-4 = 20/16),
 * hover is parent-controlled (subtle white/5 where interactive).
 */

import * as React from "react";

type CardProps = React.HTMLAttributes<HTMLDivElement> & {
  /** `default` 0.06 (tiles/history) vs `soft` 0.04 (metric/process) */
  variant?: "default" | "soft";
  /** disable built-in padding when composing custom layouts */
  padding?: "default" | "none";
};

export function Card({
  variant = "default",
  padding = "default",
  className = "",
  children,
  ...props
}: CardProps) {
  const base =
    "relative overflow-hidden rounded-xl border border-white/10 backdrop-blur-xl";
  const variantCls =
    variant === "soft"
      ? "bg-white/[0.04] shadow-[0_8px_32px_rgba(0,0,0,0.35),inset_0_1px_0_rgba(255,255,255,0.05)]"
      : "bg-white/[0.06] shadow-[0_4px_24px_rgba(0,0,0,0.25),inset_0_1px_0_rgba(255,255,255,0.06)]";
  const pad = padding === "none" ? "" : "px-5 py-4";
  return (
    <div
      className={[base, variantCls, pad, className].filter(Boolean).join(" ")}
      {...props}
    >
      {/* mica highlight wash — decorative, inert */}
      <div
        aria-hidden
        className="pointer-events-none absolute inset-0 rounded-xl bg-gradient-to-b from-white/[0.07] to-transparent"
      />
      <div className="relative">{children}</div>
    </div>
  );
}

export function CardHeader({
  className = "",
  ...props
}: React.HTMLAttributes<HTMLDivElement>) {
  return (
    <div className={["mb-2 flex items-center justify-between gap-2", className].filter(Boolean).join(" ")} {...props} />
  );
}

export function CardTitle({
  className = "",
  ...props
}: React.HTMLAttributes<HTMLHeadingElement>) {
  return (
    <h2
      className={[
        "text-[11px] font-semibold uppercase tracking-[0.14em] text-zinc-200",
        className,
      ]
        .filter(Boolean)
        .join(" ")}
      {...props}
    />
  );
}

export function CardContent({
  className = "",
  ...props
}: React.HTMLAttributes<HTMLDivElement>) {
  return <div className={className} {...props} />;
}
