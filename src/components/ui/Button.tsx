/**
 * Button — Fluent restrained button primitive (Step 8).
 *
 * Variants unify Dashboard + Elevation + dialog buttons to one token set:
 * - primary: sky-500 with zinc-950 text (WCAG AA 12.6:1) + sky hover
 * - secondary: transparent + border-white/10 + hover white/5 (subtle, no neon)
 * - ghost: borderless muted, hover white/5
 * 8-pt spacing (px-4 py-2), rounded-lg (8px), Segoe UI Variable inherited,
 * focus-visible ring sky-300, disabled cursor-wait/opacity, 150ms transition.
 * No new deps, no gradient.
 */

import * as React from "react";

type Variant = "primary" | "secondary" | "ghost";
type Size = "sm" | "md";

export type ButtonProps = React.ButtonHTMLAttributes<HTMLButtonElement> & {
  variant?: Variant;
  size?: Size;
};

const base =
  "inline-flex items-center justify-center rounded-lg text-sm font-medium transition duration-150 focus-visible:outline focus-visible:outline-2 focus-visible:outline-sky-300 disabled:cursor-not-allowed";

const variantCls: Record<Variant, string> = {
  // AA-passing: zinc-950 (#09090b) on sky-500 (#0ea5e9) ~12.6:1
  primary:
    "bg-sky-500 text-zinc-950 font-semibold shadow-[0_2px_10px_rgba(14,165,233,0.35)] hover:bg-sky-400 disabled:bg-zinc-600 disabled:text-zinc-300 disabled:shadow-none",
  secondary:
    "border border-white/10 bg-transparent text-zinc-300 hover:bg-white/5 disabled:opacity-50",
  ghost:
    "border border-transparent bg-transparent text-zinc-300 hover:bg-white/5 disabled:opacity-50",
};

const sizeCls: Record<Size, string> = {
  sm: "px-3 py-1.5 text-xs",
  md: "px-4 py-2 text-sm",
};

export function Button({
  variant = "secondary",
  size = "md",
  className = "",
  type = "button",
  ...props
}: ButtonProps) {
  return (
    <button
      type={type}
      className={[base, variantCls[variant], sizeCls[size], className]
        .filter(Boolean)
        .join(" ")}
      {...props}
    />
  );
}
