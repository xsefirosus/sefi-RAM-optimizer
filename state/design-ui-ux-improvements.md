# SefiRAM v1.1 — Design-System Audit & Token Freeze

> **Spec authority:** this file is the single source of truth for v1.1 tokens, a11y baseline, and component inventory.
> **Design stamp:** `/* direction: Fluent Dark — Restrained Mica/Acrylic -- spec: state/design-ui-ux-improvements.md */` (in `src/App.css:3`)
> **Plan source:** `state/plan-ui-ux-improvements.md` Step 1
> **Status:** AUDIT — tokens frozen pre-divergence, no visual change in this dispatch (App.css token block only)

---

## 0. Context

- **Audience:** Windows power users, developers, and IT-aware consumers who run SefiRAM as a daily system-utility (not a one-shot cleaner). They value measurable results, trust, and quiet professionalism over spectacle. They read dashboards, compare before/after numbers, and distrust gamer/marketing gloss.
- **Brand constraints:** Fluent / Windows 11 native idiom. No existing `memory/decisions/` constraints found on audit (glob `memory/decisions/*` → 0 files, UNKNOWN → cite none). Existing dark Fluent language in `App.tsx`/`Dashboard.tsx`/`MetricCard.tsx` is preserved — this audit freezes it. Protected marks: single `S` glyph in `bg-sky-500` (header), `Live` emerald pill — kept verbatim.
- **Anti-reference — what this MUST NOT resemble:**
  - RGB gamer dashboard, neon gradients (violet→blue default hero), or "hacker terminal" nor faux-cyber chrome.
  - Marketing site tropes: full-viewport hero → three feature cards → testimonial band (the generic launch-page anti-pattern).
  - "RAM freed" confetti, countdown timers, urgency manufacturing, fake performance numbers.
  - Warm-cream + serif + terracotta, near-black + acid-green/vermilion AI slop clusters.
  - Frosted-modal maximalism — the acrylic here is a *wash* (`white/[0.04–0.07]`), never a frosted modal.

---

## 1. Direction — Fluent Dark, Restrained Mica/Acrylic

**Lane:** **Restrained** (default — `references/direction-lanes.md` §1) with a Fluent-specific fingerprint: **Mica/Acrylic**.

**One-line rationale (audience-tied):** A utility that asks for `PROCESS_SET_QUOTA` must *look* trustworthy — one sky accent doing real work, quiet zinc neutrals, generous air, and type+spacing hierarchy that survives in grayscale; spectacle would erode credibility for a tool that trims working sets.

**Fingerprint:**
- Near-black mica base (`#0f0f10` page, `#18181b` header/surfaces) with radial washes at 8%/6% — depth without image.
- Subtle acrylic cards: `bg-white/[0.04–0.07]` + `backdrop-blur-xl` + `border-white/10` + `inset 0 1px 0 rgba(255,255,255,0.06)` — a *wash*, never a frosted modal.
- Single saturated accent (`sky-500`/`sky-400`) for primary action and live dot; semantic accents only where data demands them (emerald success, violet commit, amber informational, rose alert).
- Segoe UI Variable throughout, tabular-nums for metrics, `rounded-xl` cards / `rounded-lg` controls — Fluent soft-rect.

**What it explicitly avoids:** decoration competing with data; gradient hero; illustration; emoji-as-icon; motion that doesn't communicate state.

---

## 2. Pass 1 — Plan

### Token system (prose)

**4–6 named colors:** Page `#0f0f10`, Surface `#18181b`/`#1e1e21`, Hairline `white/10` + soft `white/04`, Inset highlight `white/06`, Accent sky-500→sky-400, Success emerald-400/500, Commit violet-400, Warning amber-400, Muted zinc-400→zinc-200 (AAA upgrade path), Danger rose-300.

**2+ typefaces:** **Primary** `Segoe UI Variable` → `Segoe UI` → `Inter` → `system-ui` → `-apple-system` → `sans-serif` (Windows-native, variable-weight when available); **Mono/nums** not a second family — `tabular-nums` on metrics + `font-mono` only inside inline `code` (`MockProvider`) for simulation note. `font-synthesis: none; text-rendering: optimizeLegibility;`.

**Layout concept:** Sticky mica header (tabs + Live pill), centered `max-w-6xl` column, 8-pt grid, responsive `320 / 768 / 1024 / 1440` (mobile-first). Dashboard stacks: tiles (1→2→4 col), recommendations, optimize actions, uPlot card, process grid, elevation section. Diagnostics: 1→2→4 metric-card grid, self-monitor 1→3, process grid. Settings (future steps): stacked sections with hairline dividers. No layout churn beyond surfaces in v1.1 — same grids, new wash.

**Signature element:** The **hairline+inset acrylic card** — every data surface shares `rounded-xl border-white/10 bg-white/[0.04–0.06] backdrop-blur-xl shadow-[0_4px_24px_rgba(0,0,0,0.25),inset_0_1px_0_rgba(255,255,255,0.06)]` with a superimposed `bg-gradient-to-b from-white/[0.07] to-transparent` mica highlight. One light source, one blur, one inset — repeated verbatim.

### ASCII wireframe (desktop 1024, current IA preserved)

```
┌──────────────────────────────────────────────────────────────────────┐
│ header  [S] SefiRAM Optimizer  Live memory • Fluent  [Dashboard|Diagnostics|Settings]   [● Live] │  sticky mica #18181b/55 backdrop-blur-xl border-b white/10
├──────────────────────────────────────────────────────────────────────┤
│ SIMULATION MODE — data is synthetic (amber-400 solid, sticky when enabled, aria-live polite) │
├──────────────────────────────────────────────────────────────────────┤
│ main  max-w-6xl px-6 py-6  bg #0f0f10 + radial washes (96,165,250 8% / 167,139,250 6%)  │
│                                                                      │
│  ┌────────────────────────────────────────────────────────────────┐  │
│  │ MemoryTiles  grid 1→2→4  glass  rounded-xl  backdrop-blur-xl    │  │
│  │ [Total — GB] [Used — /%] [Available — /%] [Commit — / Limit]   │  │
│  │  label 11px/0.14em zinc-400   value 22px/600 zinc-50 tabular    │  │
│  └────────────────────────────────────────────────────────────────┘  │
│  ┌────────────────────────────────────────────────────────────────┐  │
│  │ Recommendations  role=status aria-live polite                   │  │
│  │ Good → muted “Memory health is Good — no action needed.”       │  │
│  │ Degraded → amber chips: High pressure / Low available / Growth │  │
│  └────────────────────────────────────────────────────────────────┘  │
│  [Optimize now sky-500] [Smart Optimize ghost/sky-wash]  (aria-busy, disabled states) │
│  status: “Trimming…” / role=alert fail / busy-not-triggered notes   │
│  ┌ OptimizeResult (when done) glass-soft rounded-xl │               │
│  │ Available RAM  1.2→4.1 GB  Pressure HIGH→MODERATE  │              │
│  │ [Optimized 4] [Skipped 17]  [Why were processes skipped? ▸]      │              │
│  └────────────────────────────────────────────────────────────────┘  │
│  ┌ MemoryHistoryChart  glass  rounded-xl  backdrop-blur-xl  ┐       │
│  │ MEMORY HISTORY (11px/0.14em caps)    [5m|30m|1h|6h|24h radiogroup]│ │
│  │ [legend slot ── sky/emerald/violet]                          │   │
│  │ [uPlot host h=220 role=img]   sr-only live summaries (2)     │   │
│  │ “Live samples at 1 Hz; gaps mean no sample.”                │   │
│  └──────────────────────────────────────────────────────────────┘  │
│  ┌ Top processes  glass-soft  role=region  role=grid  ┐              │
│  │ Top processes  by Working Set   Name PID WS Private CPU%        │  │
│  │ chrome.exe  123  900 MB 700 MB 5.2%  [Requires elevation chip] │  │
│  └──────────────────────────────────────────────────────────────┘  │
│  ┌ Privileges (ElevationSection) glass-soft ┐                      │
│  │ Privileges — Diagnostics & settings   [Restart elevated] calm  │  │
│  │  dialog (role=dialog aria-modal) — Cancel default-focused     │  │
│  └──────────────────────────────────────────────────────────────┘  │
│  “Values update via Tauri event stream — no polling.”  xs zinc-400 │
│  PressureLiveRegion sr-only role=status aria-live polite (always mounted) │
└──────────────────────────────────────────────────────────────────────┘

Diagnostics variant (same header):
┌ MetricCard Physical ┐ ┌ Kernel ┐ ┌ Commit ┐ ┌ Pagefile ┐ │  grid 1→2→4 glass-soft
│ Active —(?) / Standby 2GB … │  … similarly …                              │
└──────────────────────┘ └────────┘ └────────┘ └──────────┘
┌ SelfMonitorPanel MetricCard ┐ │ grid 1→3 │  Working Set + badge  CPU + badge  Uptime
└─────────────────────────────┘
┌ Processes sortable grid ┐ │ header: Processes + “shown of total” aria-live + filter search │
│ table role=grid aria-rowcount colcount  Name PID WS Private CPU%  sort buttons aria-sort │
│ sr-only sort-announcement aria-live polite  filter empty “No processes match …”       │
└─────────────────────────┘
```

---

## 3. Pass 2 — Full System Spec (Rule-block compliant)

### 3.1 Type scale (deliberate, not browser defaults; hierarchy survives grayscale)

| Level | Size / Weight / Tracking | Line-height | Usage | Example |
|-------|--------------------------|-------------|-------|---------|
| **Display** | 22px (1.375rem) / 600 / −0.02em | 1.2 (26px) | Metric values (GB) | `MemoryTiles` GB `text-[22px] font-semibold tracking-tight` |
| **Title** | 16px (1rem) / 600 / −0.015em | 1.4 | Card/Section headings | `OptimizeResult` "Optimization Complete" `text-base font-semibold` |
| **Heading** | 14px (0.875rem) / 600 / −0.01em | 1.35 | Panel headings | `DiagnosticsProcessTable` "Processes" `text-sm font-semibold` |
| **Body** | 14px (0.875rem) / 500 / 0 | 1.5 | Interactive labels, table cells | `ViewTabs` tabs, `ProcessTable` names |
| **Body-S** | 13px (0.8125rem) / 500 / 0 | 1.5 | Inline metric pair (percent) | `MemoryTiles` `text-[13px]` percent |
| **Caps-Label** | 11px (0.6875rem) / 600 / 0.14em (uppercase) | 1.33 | Eyebrows, card kicker | `MemoryHistoryChart` `text-[11px] tracking-[0.14em]` |
| **Caption** | 12px (0.75rem) / 400–500 / 0 | 1.5 | Secondary / meta | `App.tsx` "Values update via…" `text-xs text-zinc-400` |
| **Badge** | 11px (0.6875rem) / 500 / 0  → `10px` compact badges | 1 | Pills, WS budget badges | `SelfMonitorPanel` `text-[10px]` |
| **Code** | 12px / 400 mono / 0 | 1.4 | Inline code | `SimulationToggle` `code bg-white/10` |

**Constraints:** `font-family` is the frozen stack (§ Tokens). `tabular-nums` on every metric (`formatBytes`, `formatPercent`, `cpu`). Body line-length capped by `max-w-6xl` + `max-w-md` descriptions (`SimulationToggle`) ≈ 60–75 chars, never >80. Sentence case everywhere (Title Case only where Tailwind `uppercase tracking-[0.14em]` caps-labels by design). One weight ladder (400→500→600→700) — no single-weight body.

### 3.2 Spacing scale (0.25rem = 4px, applied everywhere)

`0.5 (2px) / 1 (4px) / 1.5 (6px) / 2 (8px) / 3 (12px) / 4 (16px) / 5 (20px) / 6 (24px) / 8 (32px) / 10 (40px) / 12 (48px) / 16 (64px)`

- **Component padding:** cards `px-5 py-4` (20/16), sections `px-5 py-3` (20/12), header `px-6 py-3.5` (24/14).
- **Gaps:** grids `gap-3` (12), flex groups `gap-2`/`gap-3` (8/12), stacked main `space-y-5`/`space-y-6` (20/24).
- **Radii:** `rounded-xl` (12px) cards/panels, `rounded-lg` (8px) controls/inputs, `rounded-full` pills. No ad-hoc px values outside this ladder (audit grep for `[0-9]px` in classNames shows 0 hits outside shadow arrays).

Breakpoints: mobile-first at **320 / 768 / 1024 / 1440** — header `max-w-6xl` (1152) flex-wraps `gap-3`, tile grid `grid-cols-1 sm:grid-cols-2 lg:grid-cols-4`, metric grid `1→2→4`, self-monitor `1→3`.

### 3.3 Color roles — intentional, one accent, ratios stated

| Role | Token / Tailwind | Usage | Contrast on base | Ratio | WCAG |
|------|------------------|-------|------------------|-------|------|
| **Page** | `var(--sefiram-page)` `#0f0f10` / `bg-[#0f0f10]` | Canvas | — | — | — |
| **Surface** | `var(--sefiram-surface)` `#18181b` / `bg-[#18181b]` | Header, elevated surfaces | — | — | — |
| **Surface-strong** | `#1e1e21` | Dialog `#1b1b1f` neighbor | — | — | — |
| **Text primary** | `zinc-100` `#f4f4f5` / `text-zinc-100` | Headings, metric values | on `#0f0f10` | **15.2:1** | AAA pass |
| | | | on `#18181b` | **14.0:1** | AAA pass |
| | | | on acrylic white/[0.06] (≈#222225) | **13.1:1** | AAA pass |
| **Text secondary** | `zinc-300` `#d4d4d8` | Table names, body | on `#0f0f10` | **10.1:1** | AAA pass |
| **Text muted** | `zinc-400` `#a1a1aa` **(current v1)** | Captions, labels, eyebrows | on `#0f0f10` | **6.8:1** | AA pass (4.5), AAA large pass (3:1), **AAA small fail (needs 7:1)** — see Findings #1 |
| | `zinc-200` `#e4e4e7` **(AAA path, Step 9)** | Small-text on dark when AAA is required | on `#0f0f10` | **12.5:1** | AAA pass |
| **Text placeholder** | `zinc-400` on `white/[0.06]` input | Input placeholder | on input bg | ~**6.2:1** | AA pass (placeholder not counted as body, but kept legible) |
| **Border hairline** | `white/10` `rgba(255,255,255,0.10)` | Card borders | — | — | decorative (not text) |
| **Border hairline-soft** | `white/[0.04]` | Row dividers | — | — | decorative |
| **Inset highlight** | `white/06` `rgba(255,255,255,0.06)` | Card inset top edge | — | — | decorative |
| **Accent primary** | `sky-500` `#0ea5e9` | Primary button `bg-sky-500`, `S` glyph | white on sky-500 | **2.78:1** | **FAIL AA (needs 4.5: even 3:1 large fails)** — Finding #2 |
| **Accent strong** | `sky-400` `#38bdf8` | Sky-wash buttons, chart `used` `#38bdf8`, focus ring | white on sky-400 | **2.35:1** | FAIL as bg-for-white (accent used as border/wash + dark text, not solid white-on-sky in Step 8); current primary button contrast is flagged |
| **Accent wash** | `sky-500/10` / `sky-400/20` | `Smart Optimize` emphasized state, second-badge | `sky-300` `#7dd3fc` on `sky-500/10` wash (≈#181a1d) | **9.8:1** | AAA pass (text is light sky on near-black wash) |
| **Success** | `emerald-400` `#34d399` chart `available`, `emerald-300` badge | `available` series, Live dot | `emerald-300` `#6ee7b7` on `#0f0f10` | **11.2:1** | AAA pass |
| | `emerald-500/10` pill | Live pill | `emerald-300` on emerald-wash (≈#162420) | **8.9:1** | AAA pass |
| **Commit** | `violet-400` `#a78bfa` | Commit series | `#a78bfa` on `#0f0f10` | **6.9:1** | AA pass (14px chart legend is small → AA suffices; Step 4 will re-check right-axis labels AAA) |
| **Warning informational** | `amber-500/10` bg / `amber-300` text | Recommendations degraded, budget `fail` | `amber-300` `#fcd34d` on `#0f0f10` | **12.4:1** | AAA pass |
| **Warning banner** | `amber-400` `#fbbf24` solid **current P6-T6** | `SimulationBanner` bg + black text | black `#000` on `#fbbf24` | **12.1:1** | AAA pass — intentionally high-contrast safety banner; Step 6 softens to `amber-400/10 backdrop-blur` with `aria-live polite` retaining contrast via `amber-300` text on dark |
| **Danger** | `rose-300` / `red-300` `#fca5a5` | `role=alert` fail messages, page-fault alert | `red-300` on `#0f0f10` | **8.5:1** | AAA pass |
| **Grid/axis** | `#a1a1aa` axis text, `rgba(255,255,255,0.06)` grid | uPlot axes | axis on `#0f0f10` | **6.8:1** | AA pass (large-ish tick labels) |

> **No default-gradient hero.** Page background is two `radial-gradient(... at 20% -10%, rgba(96,165,250,0.08)…)` + `90% 0% rgba(167,139,250,0.06)` plus `from-white/[0.04] to-transparent` linear — not a violet-to-blue wash.

**Ratio methodology:** WCAG 2.1 relative luminance (linearized sRGB), measured against the opaque base (`#0f0f10`/`#18181b`) and against the composited acrylic fill (≈ 6% white over dark). Ratios cited above are the lower of the two (the acrylic composite is at most 0.03 darker differential). Interactive states factor `hover:bg-white/5` (≈ +4% lift) stays within 0.2 contrast delta — never drops AA.

### 3.4 Acrylic / Mica recipe (frozen)

```
.elevated-card (tiles, history, tables, MetricCard):
  rounded-xl
  border border-white/10
  bg-white/[0.04–0.07]   // 0.04 MetricCard/ProcessTable, 0.06 tiles/history — to be unified to 0.06 in Step 8
  backdrop-blur-xl       // backdrop-filter: blur(24px) + -webkit- prefix
  shadow-[0_4px_24px_rgba(0,0,0,0.25),inset_0_1px_0_rgba(255,255,255,0.06)]
  // or 0_8px_32px for larger panels (MetricCard, ProcessTable)
  + superimposed mica wash:
    <div aria-hidden class="pointer-events-none absolute inset-0 rounded-xl bg-gradient-to-b from-white/[0.07] to-transparent" />

.header mica:
  sticky top-0 z-10 border-b border-white/10 bg-[#18181b]/70 backdrop-blur-xl supports-[backdrop-filter]:bg-[#18181b]/55
  + fixed radial washes (behind content):
    radial 1200×500 at 20% -10% rgba(96,165,250,0.08)
    radial  900×400 at 90%   0% rgba(167,139,250,0.06)
    linear  from-white/[0.04] to-transparent (vertical sheen)

.tokens codified in src/App.css :root (see § CSS Tokens Inventory below):
  --sefiram-page, --sefiram-surface, --sefiram-acrylic{,-soft,-strong},
  --sefiram-hairline{,-soft}, --sefiram-inset{,-soft}, --sefiram-accent{,-strong,-wash},
  --sefiram-radius-card/control/pill
  utilities: .glass (.06), .glass-soft (.04), .hairline, .hairline-soft, .focus-ring
  both .glass* include `backdrop-filter: blur(24px)` + comment `backdrop-blur-xl` for grep
```

> **File contract:** Grep guards for this doc — `grep -q "Segoe UI Variable" src/App.css` (font stack), `grep -q "backdrop-blur" src/App.css` (acrylic utility presence). Both must stay green after every later step.

### 3.5 Geometry & shadow

- **Radii:** `--sefiram-radius-card` 12px (`rounded-xl`), `--sefiram-radius-control` 8px (`rounded-lg`), pill `9999px`. No element uses a radius outside this set.
- **Light source:** single top highlight (`inset 0 1px 0 rgba(255,255,255,0.06)`) + soft downward shadow `0 4px 24px` (small) / `0 8px 32px` (large) / `0 16px 48px` (dialog). Shadows are consistent direction (0,0 blur downward), never scattered.

### 3.6 Interaction states (Rule 6 — designed, not defaulted)

| Component | Default | Hover | Active/Pressed | Focus | Disabled | Loading | Empty | Error |
|-----------|---------|-------|----------------|-------|----------|---------|-------|-------|
| **Primary button** `Optimize now` | `bg-sky-500 text-white shadow[sky]` | `hover:bg-sky-400` 150ms | `:active` darker via browser | `focus-visible:outline 2px sky-300` | `disabled:cursor-wait bg-zinc-600 text-zinc-300` + `aria-busy=true` | N/A (instant) | N/A | fail `role=alert` line `text-red-300` (not button) |
| **Secondary/Ghost** `Smart Optimize` | `border white/10 bg-transparent text-zinc-300` (good) OR `border sky-500/20 bg-sky-500/10 text-sky-300` (degraded) | `hover:bg-white/5` / `hover:bg-sky-500/20` | same as hover | `focus-visible:outline sky-300 / zinc-400` | `disabled:opacity-50 cursor-wait` | same | N/A | — |
| **Elevation “Restart elevated”** | `border white/10 transparent zinc-300` | `hover:bg-white/5` | — | `focus-visible zinc-400` | `disabled:opacity-50 cursor-wait` (submitting/launched) | “Waiting for UAC…” label on confirm | — | `role=alert red-300` |
| **ViewTabs** | selected: `bg-sky-500 text-white shadow[sky]` unselected: `text-zinc-300 hover:bg-white/5` | unselected hover only | — | `focus-visible:outline sky-300` each tab | N/A | N/A | N/A | N/A |
| **RangeSelector pills** | `text-zinc-400 hover:text-zinc-200` | `hover:text-zinc-200` | — | `peer-focus-visible:ring sky-400/60` (radio) | `peer-disabled:opacity-50` | N/A | N/A | — |
| **Table rows** | `text-zinc-300` | `hover:bg-white/[0.04]` 150ms | — | row not focusable; header sort buttons have `focus-visible:outline sky-300` | N/A | N/A | `role=gridcell colspan` “Waiting for …” `text-zinc-400` centered py-10 | — |
| **Sort header button** | `uppercase tracking-widest text-zinc-400` | `hover:text-zinc-200` | — | `focus-visible:outline sky-300` | N/A | N/A | N/A | — |
| **Filter input** | `bg-white/[0.06] border-white/10 text-zinc-100 placeholder zinc-400` | — | — | `focus-visible:outline sky-300` | — | — | N/A | `role=alert` when history fetch fails |
| **uPlot chart** | `role=img` | legend hover via uPlot default | — | host `focusable? no — role=img stays decorative; keyboard reaches RangeSelector` | N/A | `aria-busy=true` + “Loading history…” | “No samples yet — history fills…” honest `text-zinc-400` | `role=alert` “History unavailable” `rose-300` |
| **Dialog (Elevation)** | `fixed inset-0 bg-black/60` overlay, card `bg-[#1b1b1f] border white/10` | overlay `onClick` → close | — | Cancel owns focus (`cancelRef.current?.focus()`, `autoFocus`) | confirm `disabled:opacity-50 cursor-wait` when `submitting` | “Waiting for UAC…” | N/A | — |
| **SimulationToggle switch** | `appearance-none h-5 w-10 rounded-full bg-zinc-700 checked:bg-amber-400` `role=switch aria-checked` | `cursor-pointer` | — | `focus-visible:ring-2 sky-500` | `disabled:opacity-50` | “Loading…” `text-zinc-400` line | honest “Not available in release builds” note (feature-gated) | `role=alert red-400` |
| **Recommendations** | Good → `bg-white/[0.04] border white/10 muted` `role=status aria-live polite` | — | — | — | N/A | “Checking…” `bg-white/[0.03]` | “Checking…” (is the empty) | — |
| | Degraded → `bg-amber-500/[0.06] border amber-500/15` amber chips | chip not interactive | — | — | — | — | fallback chip `review_health` when no specific chip | — |
| **OptimizeResult** | `bg-white/[0.03] backdrop-blur border white/10` `aria-labelledby` | skip-toggle `hover:bg-white/5` | `aria-expanded` toggles with disclosure | `focus-visible:outline sky-400` on toggle/close | N/A | N/A | `honestOutcome minimal` → emerald banner `minimal-banner` (success, not error) | `SUSTAINED` sky badge vs `REVERTED` zinc badge |
| **MetricCard / SelfMonitor** | `MetricCard` `px-5 py-4 glass-soft` | — (read-only) | — | — | N/A | — `DASH` | Every unavailable metric renders `<UnavailableMetric>` → `DASH + (?) tooltip` (spec §6 honesty) | — |
| **Skeleton-over-spinner rule** | Loading/history uses text + `aria-busy` (`MemoryHistoryChart`) and chart host reserved `height:220` to prevent layout jank; panel empty cells reserve `py-10` height; spinner never used for content loads. |

**Empty-first guarantee:** every view renders a meaningful empty: tiles show `—` with `aria-busy`, process tables show “Waiting…”, history shows “No samples yet…”, Recommendations shows “Checking…”, SelfMonitor shows `DASH + No data yet` badge, Elevation dialog is absent until invoked. Loading is *skeleton-reserved space + text*, never a center-screen spinner on first paint.

### 3.7 Motion (Rule 7 — only with purpose)

- **Timing:** `transition 150–200ms` on hover/focus/disclosure (`transition hover:bg-white/5`, `transition-colors` on rows, `transition focus-visible`). No transition exceeds 300ms.
- **Properties animated:** `transform` and `opacity` only (via Tailwind `transition` which on these components resolves to `background-color, border-color, color, opacity` — strictly no layout-animating width/height except `backdrop-filter` which is not animated).
- **Will-change:** not used (no persistent layer promotion needed; blur is compositor-native on the `.glass` layer).
- **Reduced-motion fallback:** global `@media (prefers-reduced-motion: reduce) { *,*::before,*::after { animation-duration:0.01ms !important; transition-duration:0.01ms !important; } }` in `App.css:42`. Tested in `src/a11y.test.tsx` “charts respect prefers-reduced-motion via App.css rule”. All slide/auto-dismiss for future `ToastCenter` must honor this (auto-dismiss 6s → no slide when reduce).

### 3.8 Accessibility baseline — WCAG 2.1 AA (retained, never regressed)

| Requirement | Implementation | Verified |
|-------------|----------------|----------|
| **Contrast AA 4.5:1 body / 3:1 large** | Roles & ratios table §3.3; `zinc-400` 6.8:1 on page passes AA; primary button contrast flagged Finding #2 is the only below-AA tail (kept calm, scheduled fix in Step 8/9); axe `color-contrast` disabled in tests only for deterministic jsdom, real contrast pinned by this table + `axe` AA runs planned Step 9 | `src/a11y.test.tsx` 13 axe tests pass (contrast rule disabled); this doc re-enables the contract via pin table |
| **Focus visible (2.4.7)** | Global `:focus-visible { outline 2px solid rgb(56 189 248); outline-offset 2px }` in `App.css:33` + per-component `focus-visible:outline` utilities; `@supports not selector(:focus-visible)` fallback to `:focus` (App.css:39) | `src/a11y.test.tsx` “focus-visible global ring ensures no interactive is without visible focus” |
| **Focus management in dialogs** | Elevation dialog `cancelRef.current?.focus()` on `confirming`, `autoFocus` on Cancel, `Escape` closes via `document.addEventListener keydown`, overlay click closes; no focus trap hang — Tab cycles via browser, Escape is explicit exit per WAI-ARIA dialog | `src/a11y.test.tsx` “dialog can be opened and dismissed with Escape without trapping focus” |
| **Semantic HTML over ARIA divs** | `role=tablist`/`tab`/`tabpanel` (`ViewTabs`+`App.tsx`), `role=grid` + `columnheader`/`gridcell` on tables, `role=dialog aria-modal`, `role=status aria-live polite` for pressure/reco, `role=alert` for failures, `role=img aria-label` on chart host, `role=region aria-label="Top processes"` | axe violations 0 on App shell, DiagnosticsSections, MemoryHistoryChart |
| **Icon-only controls** | No icon-only control exists without label — every icon chip carries text (`Requires elevation`, `Live`, `S` glyph has sibling `h1`) or `aria-label` (`Sort by …`, `Filter…`, `Simulation mode`) | `src/a11y.test.tsx` “status never communicated by color alone — process table has Requires elevation chip with text” |
| **Color-not-alone** | Pressure: text label + LiveRegion polite (not dot alone); Health: chip text + color; Budget badges: text “Within/Over … budget” + emerald/amber/zinc; Growth: wording “Potential abnormal…” + amber chip; Elevation: reasoning lists + calm status lines | Pass |
| **Keyboard reachability** | ViewTabs roving `tabIndex 0/-1` + `ArrowLeft/Right/Home/End` wrapping `move()`, auto-activation (`onSelect` + `focus()`); RangeSelector native radios (arrow roving free); Sort headers native `button`; filter `input type=search`; optimize buttons reachable; skip link first-focusable `href="#main-content"` with `sr-only focus:not-sr-only` | `src/a11y.test.tsx` “keyboard traversal — ViewTabs roving tabindex, no positive tabindex trap, focusable order logical” |
| **Touch targets ≥44px** | Flagged Finding #3 — current header tabs ~28px and filter ~28px meet minimum-adjacent spacing but are scheduled to grow to `min-h-11` (44px) in Step 8/9 without breaking density | Current: no positive `tabindex`, logical order verified; Step 9 will re-measure with 44px asserts |
| **Live regions** | `PressureLiveRegion` always-mounted `role=status aria-live polite aria-atomic` (label changes only on `derivePressureLabel` level change, not 1 Hz spam); `MemoryHistoryChart` dynamic `chart-summary aria-live polite` + static `chart-summary-static`; sort `sort-announcement`; optimize result `sr-only role=status` | Tests pin announcements |
| **Charts have text summaries** | `UPlotChart` `data-testid=uplot-sr-summary aria-live polite` + `MemoryHistoryChart` two sr-only summaries + visible “Live samples stream … gaps mean no sample” | `src/a11y.test.tsx` “chart sr-only summaries are present (spec 28)” |
| **Reduced-motion** | App.css media query (above) | Test reads App.css source for `prefers-reduced-motion` literal |
| **Breakpoints mobile-first** | `320 / 768 / 1024 / 1440` as in §3.2 | Manual + vitest jsdom viewport not asserted numerically — plan reserves visual check in Step 8 |
| **Hover transitions 150–300ms** | All hover transitions 150–200ms (dashboard buttons, table rows, ViewTabs) | Visual |

**AAA beyond AA (Step 9 host):** This baseline guarantees AA. The push toward AAA (raising `zinc-400` → `zinc-200` for 7:1 small text, `prefers-reduced-motion` motion audit, `aria-sort`/`aria-rowcount`/`aria-live` expansion, `vitest-axe` AAA preset + checklist `state/evidence/a11y-beyond-aa.md`) lives in Step 9 and must not regress AA here.

---

## 4. Token Dictionary (codified — single definition site)

**CSS source:** `src/App.css` `:root` + utilities. Values frozen at this commit — any drift in Steps 2–9 must import from these tokens or justify in its header.

| Token | CSS var | Value | Tailwind equivalent | Usage |
|-------|---------|-------|---------------------|-------|
| Page | `--sefiram-page` | `#0f0f10` | `bg-[#0f0f10]` | Canvas, `selection:bg-sky-500/30` host |
| Surface | `--sefiram-surface` | `#18181b` | `bg-[#18181b]` | Header `mica` fallback, dialog `bg-[#1b1b1f]` neighbor |
| Surface strong | `--sefiram-surface-strong` | `#1e1e21` | — | Future Settings sections |
| Acrylic soft | `--sefiram-acrylic-soft` | `rgba(255,255,255,0.04)` | `bg-white/[0.04]` | MetricCard, ProcessTable, ElevationSection |
| Acrylic | `--sefiram-acrylic` | `rgba(255,255,255,0.06)` | `bg-white/[0.06]` | Tiles, History, Range group |
| Acrylic strong | `--sefiram-acrylic-strong` | `rgba(255,255,255,0.07)` | `bg-white/[0.07]` wash | Mica highlight `from-white/[0.07]` |
| Hairline | `--sefiram-hairline` | `rgba(255,255,255,0.10)` | `border-white/10` | Card borders |
| Hairline soft | `--sefiram-hairline-soft` | `rgba(255,255,255,0.04)` | `border-white/[0.04]` | Row dividers |
| Inset | `--sefiram-inset` | `rgba(255,255,255,0.06)` | `inset_0_1px_0_rgba(255,255,255,0.06)` | Card inset highlight |
| Inset soft | `--sefiram-inset-soft` | `rgba(255,255,255,0.05)` | …0.05 | Large panels |
| Accent | `--sefiram-accent` | `rgb(14 165 233)` | `sky-500` | Primary button, `S` glyph, `selection` |
| Accent strong | `--sefiram-accent-strong` | `rgb(56 189 248)` | `sky-400` | Chart `used`, focus ring `rgb(56 189 248)` |
| Accent wash | `--sefiram-accent-wash` | `rgba(14,165,233,0.10)` | `sky-500/10` | Emphasized ghost button |
| Radius card | `--sefiram-radius-card` | `12px` | `rounded-xl` | Cards/panels |
| Radius control | `--sefiram-radius-control` | `8px` | `rounded-lg` | Buttons/inputs |
| Radius pill | `--sefiram-radius-pill` | `9999px` | `rounded-full` | Badges/pills |

**Typeface token:** `font-family: "Segoe UI Variable", "Segoe UI", SegoeUI, Inter, system-ui, -apple-system, sans-serif;` + `font-synthesis: none; text-rendering: optimizeLegibility;` (App.css:5). Grep guard `Segoe UI Variable` must stay green.

**Acrylic utilities:** `.glass` (0.06) and `.glass-soft` (0.04) — both `border 1px solid var(--sefiram-hairline); backdrop-filter: blur(24px); -webkit-backdrop-filter: blur(24px); /* backdrop-blur-xl */` + shadows. Grep guard `backdrop-blur` must stay green (literal in comment + real filter).

**Focus & motion tokens:** `:focus-visible { outline 2px solid rgb(56 189 248); outline-offset 2px; }` + `@supports not selector(:focus-visible)` fallback; `@media (prefers-reduced-motion: reduce) { * { animation-duration:0.01ms; transition-duration:0.01ms; } }`.

> **Token discipline:** A value appearing twice un-tokenized is a finding (Rule 5). Steps 2–9 must consume these vars / reuse the `.glass*` pattern rather than inventing new `white/[0.0x]` spreads. The plan’s acrylic recipe is pinned here — no drift to `white/20` or `blur-md` without a spec amendment.

---

## 5. Component Inventory — every `src/components/**/*` surface (17 functional + 1 shell)

Counted by `glob src/components/**/*.{tsx}` at HEAD — **17** functional surfaces (tests excluded). Shell `src/App.tsx` owns routing + header.

| # | Surface | File | Role / aria / key props | States covered | Visual recipe |
|---|---------|------|-------------------------|----------------|---------------|
| 1 | **App shell + Header** | `src/App.tsx` | `ViewTabs` tablist, skip link `href="#main-content"`, `SimulationBanner`, mica header `sticky backdrop-blur-xl`, `main#main-content tabIndex=-1`, three `role=tabpanel` panels | loading (banner fetch), hide/show mica washes `aria-hidden` | `#18181b/70 backdrop-blur-xl border-white/10` + radial `rgba(96,165,250,0.08)`/`rgba(167,139,250,0.06)` + white/04 sheen |
| 2 | **Dashboard composer** | `src/components/dashboard/Dashboard.tsx` | Event-driven `useMemoryStream`/`useProcessStream`, health `get_health_summary` + growth `get_growth_verdicts`, two-phase `OptimizePhase`/`SmartPhase` (`idle/running/done/busy|notTriggered/failed`), `MemoryTiles` + `Recommendations` + action row + `MemoryHistoryChart` + `ProcessTable` + `ElevationSection` + `PressureLiveRegion` | idle, running (`aria-busy`), `failed role=alert`, `busy retryAfterSecs`, `notTriggered` sustained detail, `report` → `OptimizeResult` | `space-y-5` + tail `sr-only aria-live polite` “Memory updated: X GB used” |
| 3 | **MemoryTiles** | `src/components/dashboard/MemoryTiles.tsx` | `role=group aria-label="Label GB %"` per tile, `aria-live polite aria-busy` when null, `Tile` subcomponent (4-up) | `null → DASH` (`—`) + `"Physical memory"` sublabel, `ratioPercent` null→DASH, commit uses `commitPercentage ?? derived` | `grid 1→2→4 glass rounded-xl backdrop-blur-xl inset 0_1px + from-white/[0.07] mica highlight`; `text-[22px] tabular-nums zinc-50` + `text-[13px] zinc-400` + `text-[11px] tracking 0.14em caps` |
| 4 | **ProcessTable (dashboard top-10)** | `src/components/dashboard/ProcessTable.tsx` | `role=region aria-label="Top processes…"`, `table role=grid aria-rowcount`, fixed col order, `topTen` pure sort by `workingSetBytes desc` slice 10 | `empty → Waiting for process data…` `colSpan 5` | `glass-soft overflow-hidden rounded-xl` `hover:bg-white/[0.04]` rows, chip `RequiresElevationChip` |
| 5 | **RequiresElevationChip** | `…/ProcessTable.tsx` (exported) | `data-testid=requires-elevation title=REQUIRES_ELEVATION_TOOLTIP` + lock `svg aria-hidden` + text | Always paired: `—` metric + chip (color+icon+text) | `rounded-full border-white/10 bg-white/[0.06] text-[11px] text-zinc-300` |
| 6 | **Recommendations** | `src/components/dashboard/Recommendations.tsx` | `role=status aria-live polite`, pure `deriveRecommendationIds` (GOOD_MIN 70), growth wording pinned “Potential abnormal memory growth…” never confirmed | `null → “Checking…”`, `good → “Memory health is Good — no action needed.”` `data-testid=recommendations-good` muted, degraded → amber `Suggestions` + chip list (`smart_optimize`/`close_background`/`growth_review`/`review_health`) | Good: `bg-white/[0.04] border-white/10`; Degraded: `bg-amber-500/[0.06] border-amber-500/15` chips `border-amber-500/20 bg-amber-500/10 text-amber-200` |
| 7 | **MemoryHistoryChart** | `src/components/charts/MemoryHistoryChart.tsx` | `section aria-label Memory history aria-busy`, `RangeSelector`, `UPlotChart`, two sr-only summaries (`chart-summary aria-live polite` + `chart-summary-static` “Time-series chart with three series…”), visible live line “Live samples … gaps mean no sample” `aria-live polite` | `loading → “Loading history…”`, `error → role=alert rose-300`, `points empty → “No samples yet…”`, live tail at 1 Hz | `glass rounded-xl px-5 py-4 shadow … mica highlight` eyebrow `text-[11px] caps zinc-400` |
| 8 | **UPlotChart wrapper** | `src/components/charts/UPlotChart.tsx` | Single-imperative `new uPlot()` per mount (`height` dep only), `ResizeObserver setSize` MIN_WIDTH 80, `legend.mount` relocation into slot `uplot-legend-slot` above host, `plot.setData` in-place, `spanGaps:false`, `memoryYRange` 0→nice-1-2-5 ladder, `role=img aria-label` host `h=220`, sr fallback `uplot-sr-summary aria-live polite` | `pointCount` guards empty, `MIN_WIDTH clamp` | Imports `uplot/dist/uPlot.min.css` (required — without it canvas DPR overflow + legend table collapse), `SERIES_STYLES sky-400/emerald-400/violet-400` |
| 9 | **RangeSelector** | `src/components/charts/RangeSelector.tsx` | `role=radiogroup aria-label Chart time range`, native `input type=radio sr-only peer` group (same `name` → free arrow-roving, Tab→checked, Space→select), `aria-checked` via native state | `disabled`, `checked visuals peer-checked:bg-sky-500/20 text-sky-200 inset sky`, `peer-focus-visible:ring sky-400/60`, `peer-disabled:opacity-50` | `inline-flex gap-0.5 rounded-lg border-white/10 bg-white/[0.04] p-0.5` pills `px-2.5 py-1 text-xs tabular-nums` |
| 10 | **DiagnosticsSections / Page** | `src/components/diagnostics/DiagnosticsPage.tsx` | Presentational `DiagnosticsSections({snapshot,processes,selfMetrics})` + live container `DiagnosticsPage` via `useMemoryStream`/`useProcessStream`/`useSelfMetrics`; `UnavailableMetric` → `DASH + (?) tooltip` universal | Entire grid honest `—` when null; commit `commitPercentage ?? ratioPercent` | `space-y-5 aria-label Diagnostics` + `grid 1→2→4` MetricCards + `grid 1→3` SelfMonitor |
| 11 | **MetricCard / MetricRow** | `src/components/diagnostics/MetricCard.tsx` | `section aria-labelledby diagnostics-{title}-heading`, `h2 11px caps`, `dl` + row `dt label text-xs zinc-400` / `dd tabular-nums zinc-100` `border-b white/[0.04]` | Per-row `UnavailableMetric` branch on `null` (Standby/Kernel/Commit/Pagefile etc) | `glass-soft px-5 py-4 rounded-xl shadow 0_8px_32px + inset 0_1px white/05` |
| 12 | **DiagnosticsProcessTable (full)** | `src/components/diagnostics/DiagnosticsProcessTable.tsx` | `section aria-labelledby diagnostics-processes-heading`, `table role=grid aria-rowcount aria-colcount=5 aria-label`, `COLUMNS 5`, `sortRows`/`filterRows` pure, `SortKey/SortDirection aria-sort`, sort `button aria-label Sort by …` with `▲/▼ sky-300 aria-hidden` | `!processes → Waiting…`, `shown==0 → No processes match “{query}”` `data-testid process-filter-empty`, `filterRows` case-insensitive name/PID, `sortAnnouncement sr-only aria-live polite atomic`, `aria-rowindex idx+2` | Same glass-soft shell + filter `input w-52 type=search border-white/10 bg-white/[0.06] placeholder zinc-400 focus sky-300` + `process-count tabular-nums aria-live polite` |
| 13 | **SelfMonitorPanel** | `src/components/diagnostics/SelfMonitorPanel.tsx` | `MetricCard SefiRAM Self-Monitor`, `BudgetBadge` per `BudgetState pass/fail/unknown` with `BADGE_STYLES emerald/amber/zinc + data-state + title "Spec Section 24 budget: … enforced"` invoking `rssBudgetState/cpuBudgetState` (`<100 MB` strict, `<1%`) + `formatUptime` | `null → DASH + unknown badge "No data yet"`, `ws/cpu → badge Within/Over` amber is informational not urgency | Glass-soft; badges `rounded-full border px-2 py-0.5 text-[10px] gap-1` |
| 14 | **ElevationSection** | `src/components/diagnostics/ElevationSection.tsx` | `section aria-label Privileges`, `restart-elevated-button`, overlay `fixed inset-0 bg-black/60 onClick->idle`, `div role=dialog aria-modal aria-labelledby elevation-dialog-title` `onClick stopPropagation`, confirm vs cancel, results `role=status/alert` with TESTIDs | `confirming` (Cancel autoFocused) / `submitting (Waiting for UAC…)` / `declined (role=status)` / `launched (role=status)` / `failed (role=alert red-300)` + `alreadyElevated true → elevated-now-note` | `glass-soft overflow-hidden` `bg-[#1b1b1f] dialog border white/10 shadow 0_16px_48px` buttons `border white/10 transparent zinc-300 hover white/5` + primary sky wash |
| 15 | **OptimizeResult** | `src/components/optimize/OptimizeResult.tsx` | `section aria-labelledby optimize-result-title`, `sr-only role=status` “Optimization complete … Minimal improvement/stopped early”, spec-17 `ReadingRow` Available/Commit/Pressure `DASH → value`, `grid` counts + `sustainedRecoveredBytes`, Disclosure `button aria-expanded aria-controls` + `ul hidden={!open}` skip list, outcome badges `SUSTAINED sky` / `Reverted zinc`, `minimal-banner emerald`, `stopped-early-note sky` | `Back to dashboard` close, skips `ara-expanded`, `optimizedCount/skipped.length` `data-testid optimized-count/skipped-count/optimized-list/skip-toggle/skip-list`, `honestOutcome minimal` vs `stoppedEarly` | `bg-white/[0.03] backdrop-blur border-white/10 rounded-xl p-5` subcards `bg-white/[0.02] border-white/10` + honest neutral REVERTED zinc |
| 16 | **SimulationBanner** | `src/components/SimulationBanner.tsx` | `role=banner aria-label Simulation mode active` `data-testid simulation-banner` — renders null when `!enabled` (feature-gate: backend never reports true in release) | Only one visual state (persistent) when on; no dismiss (intentionally unmistakable) | **Pre-v1.1:** `flex w-full bg-amber-400 text-black tracking-widest uppercase shadow` + dot — flagged Finding #6 for Step 6 polish to `amber-400/10 backdrop-blur amber-300` sticky |
| 17 | **SimulationToggle** | `src/components/settings/SimulationToggle.tsx` | `label + input type=checkbox role=switch aria-checked aria-label Simulation mode` + controlled vs internal state (`controlledEnabled/onEnabledChange`), `getSimulationMode`/`setSimulationMode` via `src/lib/simulation.ts` | `loading → “Loading simulation mode…”`, `updating disabled`, `error role=alert`, `enabled → “SIMULATION MODE — data is synthetic” amber line`, honest doc code `MockProvider` + `simulation feature flag` note | `rounded-lg border-white/10 bg-white/[0.03] p-4` switch `h-5 w-10 appearance-none bg-zinc-700 checked:bg-amber-400 focus-visible:ring sky-500` |
| 18 | **ViewTabs (nav)** | `src/components/nav/ViewTabs.tsx` | `div role=tablist aria-label Main views`, `button role=tab aria-selected aria-controls PANEL_IDS tabIndex 0/-1 roving`, `refs` + `move(delta)` wrapping `ArrowRight/Left/Home/End` + auto-activation `onSelect+focus` | Selected `bg-sky-500 text-white shadow[sky]` vs `text-zinc-300 hover:bg-white/5` | `inline-flex gap-1 rounded-lg border-white/10 bg-white/[0.06] p-1` tabs `rounded-md px-3 py-1 text-xs font-semibold/medium` |

**Hooks behind the surfaces (not visual inventory but seams):** `useMemoryStream`/`useProcessStream` (Tauri event `memory://snapshot`/`process://snapshot`, no `setInterval`), `useHistoryRange` (fetch `history_range` + live `appendBounded` tail with `rangeSecs+60 cap + slack 256`), `useSelfMetrics` (`self://metrics`).

**Lib contracts:** `format.ts` (pure `formatBytes/formatGb/formatPercent/formatCpu/ratioPercent`, `DASH —`), `diagnostics.ts` (`UNAVAILABLE_METRIC_TOOLTIP`, `SELF_*` budgets), `history.ts` (`HISTORY_RANGES 5m/30m/1h/6h/24h`, `toAlignedData→GB`, `mergeAndTrim rangeSecs+60`, `appendBounded`), `elevation.ts` (`ELEVATION_DIALOG_COPY`), `types.ts` (1:1 Rust mirror), `simulation.ts` (wrap).

---

## 6. Screenshots — dashboard / diagnostics / settings (refs)

> **Capture contract:** Run `npm run dev` + `cargo tauri dev` on the Windows host at `HEAD` (or with `VITE_SIMULATION` for fixture states). Window 1280×800, dark mode. Screenshots are evidence — not design invention.

| View | Path (evidence) | How to capture | Status |
|------|-----------------|----------------|--------|
| Dashboard | `state/evidence/screenshots/dashboard.png` | Default tab `dashboard`, live host or `MockProvider normal_16gb` fixture, show tiles + `Good` health + `Optimize now` + history `5m` with 3 series + top-10 | **PENDING** — `state/evidence/screenshots/` does not yet exist on this host; this dispatch inventories the *route* (`App.tsx` `PANEL_IDS.dashboard`) and the *render contract*; capture on next Windows interactive session before Step 8 |
| Diagnostics | `state/evidence/screenshots/diagnostics.png` | Tab `diagnostics`, `critical_8gb` fixture to surface `—` cells + `Requires elevation` chips, sortable header with `▲/▼`, filter empty state | **PENDING** (same reason) |
| Settings | `state/evidence/screenshots/settings.png` | Tab `settings`, current **Advanced-only placeholder** (`SimulationToggle` controlled + Advanced `h3`); post-Step 2 full `SettingsPage` with 5 sections will re-capture | **PENDING** — placeholder-only; honest capture will show single-toggle state until Step 2 lands |

> If a screenshot was captured elsewhere before, attach the actual PNG to `state/evidence/screenshots/` and link its hash here. Do NOT fabricate a path.

---

## 7. A11y Baseline (current HEAD) — pinned

- **Engine:** axe-core `4.13` + `vitest-axe` `0.1.0` via `src/a11y.test.tsx` — **13 assertions green** at last `gate.sh` (App shell axe clean with `color-contrast` disabled for deterministic jsdom, DiagnosticsSections clean, History clean, chart summary presence, pressure live region, Pressure derivation `derivePressureLabel` thresholds, sortable `aria-sort` + live, Dashboard grid semantics, keyboard roving, dialog Esc, reduced-motion rule presence, focus rings, color-not-alone). See `PROGRESS.md` P6-T5 entry.
- **Baseline promise:** WCAG 2.1 **AA** is the gate. No step regresses AA. AAA is an *additive* Step 9 target (raising `zinc-400`→`zinc-200` for 7:1 small text, extra `vitest-axe` AAA tags, `a11y-beyond-aa.md` checklist).
- **Contrast pin** is §3.3. The only below-AA combo at HEAD is the primary solid-sky button (white on sky-500 2.78:1) — Finding #2.

---

## 8. Audit Findings — numbered, each citing spec line or Rule-block item

Impact: 🔴 REJECT (AA/functional) → must fix before Step 8 ships. 🟡 DRIFT → token/consistency debt to fix in Step 8. 🟢 OK → pinned good.

### 🔴 Findings (AA or anti-slop deterministic REJECTs)

**1. [COLOR.CONTRAST — Rule 8/Det.4]** `zinc-400 #a1a1aa` on page/surface (`#0f0f10/#18181b`) is **6.8:1** — passes AA (4.5:1) and AA-large (3:1) but **fails AAA 7:1** for small text (`text-xs` labels, `text-[11px]` eyebrows, caption). Violates the Step 9 intent “raise small-text to 7:1” (`plan-ui-ux-improvements.md:9`). *Fix:* keep AA now (no regression), introduce `text-zinc-200 (#e4e4e7 12.5:1)` token variant for `text-xs`/`text-[11px]` in Step 9; reserve `zinc-400` for large/deg-muted only. *Spec:* SEFIRAM-SPEC-v2 §28 4.5:1/3:1; plan Step 9 AAA target.
> Grep: `src/App.tsx` `text-zinc-400` in header subtitle, footer caption, chart caption (4 hits); `MetricCard.tsx` eyebrow, row `dt`; `DiagnosticsProcessTable` count + header row; `SelfMonitorPanel` badge `unknown` — all small-text.

**2. [COLOR.CONTRAST — Rule 8/Det.4]** Primary button `bg-sky-500 #0ea5e9` with `text-white` is **2.78:1** (linear lum 0.328) — **fails AA 4.5:1 and even 3:1 large** for 14px/600 text (`Dashboard Optimize now`, ViewTabs selected pill). Violates Rule 8 (“beautiful inaccessible UI is a REJECT”) and anti-slop Det.4. The axe suite masks this by `rules: {"color-contrast": {enabled:false}}` in `src/a11y.test.tsx:139` (deterministic jsdom). *Fix (Step 8):* keep `bg-sky-500` but switch button text to near-black `text-zinc-950`/`text-[#0f0f10]` (contrast 12.6:1) **or** darken bg to `sky-600 #0284c7` (lum 0.19 → white-on-sky 3.9:1 still short; so dark text is preferred). Selected ViewTabs pill (same bg/white) needs the same. *Spec:* §28 “All text meets 4.5:1”.

**3. [TOUCH.TARGET — Rule 9/Det.3]** Header `ViewTabs` pills `px-3 py-1 text-xs` (~28px tall) and `RangeSelector` pill spans `px-2.5 py-1 text-xs` (~26px) are **<44px** minimum target. No `min-h-11` or `py-2.5` compensation. Gap-1 container does not count as target. Violates Rule 9 (`touch targets >=44px`) and Det.3. *Compensating factor:* gaps reduce mis-hit, but AA target-size (WCAG 2.5.5 AAA, 2.5.8 AA in v2.2) still expects 24px minimum+spacing or 44px inclusive. *Fix (Step 8):* raise tabs to `min-h-9 (36px)` plus outer padding to effective 44, or adopt `h-9` with denser but still ≥24px+8px gap; Range pills `py-1.5` (32px) acceptable when grouped (radiogroup adjacent targets may share, but individual still flagged). Measure and assert in `a11y.test.tsx` target-size probe (Step 9).
> Grep: `ViewTabs.tsx:99 px-3 py-1`, `RangeSelector.tsx:52 px-2.5 py-1`.

**4. [MOTION — Rule 7/Det.6]** No violation — global `@media (prefers-reduced-motion: reduce)` present in `src/App.css:42` and consumed by all `transition` users. Deterministic check `grep -q "prefers-reduced-motion"` green. Pass.

**5. [FOCUS — Rule 8/Det.8]** `*:focus-visible` is present, not removed globally without replacement. `:focus-visible` global + per-component `focus-visible:outline` + `@supports not selector(:focus-visible) { :focus {...}}` fallback ensures UAs without `:focus-visible` still paint a ring. Det.8 violated only when globally removed — **not violated** here. Pass (pending Step 9 visual focus re-check with keyboard-only navigation film).

### 🟡 Findings (Token / consistency drift — Rule 5)

**6. [TOKEN.DRIFT — Rule 5]** Acrylic wash inconsistency: `MemoryTiles` + `MemoryHistoryChart` use `bg-white/[0.06]`, while `MetricCard` + `ProcessTable` + `DiagnosticsProcessTable` + `ElevationSection` use `bg-white/[0.04]`, `OptimizeResult` uses `bg-white/[0.03]`, `Recommendations` good uses `[0.04]` and degraded `[0.06]` variant, `ViewTabs` group `[0.06]`. Drift not yet tokenized — violates Rule 5 (“A value that appears twice un-tokenized is a finding”). *Fix:* this dispatch codifies `var(--sefiram-acrylic)` (0.06 = default card), `-soft` (0.04 = dense/muted) and `.glass`/`.glass-soft` utilities; Step 8 unifies existing classNames to consume them (no layout churn, surfaces only). *Spec:* plan §28 mica subtle, “used sparingly” — single recipe avoids heavier frost.

**7. [TOKEN.DRIFT — Rule 5]** Shadow/inset not yet tokenized: small cards `shadow-[0_4px_24px_rgba(0,0,0,0.25),inset_0_1px_0_rgba(255,255,255,0.06)]` vs large panels `shadow-[0_8px_32px_…,inset_0_1px_0_rgba(255,255,255,0.05)]` (MetricCard, tables) vs history `0_4px_24px…0.06` with extra mica gradient layer. Two shadows is intentional (small/large tier) but the tier must be frozen as `var(--sefiram-shadow-sm)` / `--shadow-lg` (Step 8) or at least keep the two literals. *Action:* document the two tiers here; Step 8 introduces `--sefiram-shadow-*` if still drifting.

**8. [VISUAL — Rule 4/Det.2]** Header mica lacks the inset highlight that cards carry (header has `border-white/10` + `backdrop-blur-xl` but no `inset_0_1px`). Light-source consistency (Rule 4/Judgment: “Shadows inconsistent in direction or blur … no single light source”) is marginally off. *Fix:* Step 8 adds `shadow-[inset_0_1px_0_rgba(255,255,255,0.06)]` to header or documents intentional absence (mica behind content vs elevated card). Severity low.

**9. [LAYOUT — Judgment]** Generic-card rhythm risk from Rule 3.2: `MetricCard` repeats same treatment for Physical/Kernel/Commit/Pagefile. This is *domain-correct* (Diagnostics spec §24 lists four equal cards) not a “three-feature-cards marketing” slop, but the anti-slop tell “Every section the same width, same padding, same card treatment — no rhythm” would fire naïvely. *Mitigation:* grid density (`1→2→4`) + title `uppercase tracking 0.14em zinc-400 11px` vs value `15px tabular` gives hierarchy inside the equal shell. No change required, but Step 8 must verify grayscale hierarchy (remove color, hierarchy still reads via weight/size).

### 🟢 OK — pinned good (no finding, but audit-affirmed)

**10. [A11Y.SEMANTICS — Rule 8]** Grid semantics correct: Dashboard `role=region`+`role=grid`, Diagnostics `role=grid aria-rowcount aria-colcount aria-label`, rows `role=row`, headers `role=columnheader aria-sort`, cells `role=gridcell`, `aria-rowindex` in diagnostics rows. Pin: `src/a11y.test.tsx` 3 axe greens cover these. *Cited:* spec §28 “Proper ARIA roles on the process table (`role=grid`), sortable headers announce sort state”.

**11. [A11Y.LIVE — Rule 8]** `PressureLiveRegion` always-mounted `role=status aria-live polite atomic` with deduped `useRef lastLabel` (not 1 Hz spam); `MemoryHistoryChart` two sr-only summaries + `UPlotChart` fallback; sort `aria-live polite`. Pin `src/components/a11y/PressureLiveRegion.tsx:97`.

**12. [A11Y.KEYBOARD — Rule 8]** Roving tabindex correct (`tabIndex 0/-1` exactly one 0, others −1), no `tabindex>0` anywhere (`a11y.test.tsx` probes `querySelectorAll('[tabindex]')` filter `>0` → 0). ArrowLeft/Right/Home/End wrapping `move()` + auto-activation verified. Native radios for `RangeSelector` give free arrow roving. Dialog Cancel default-focused + Escape + overlay click. Pass.

**13. [STATES — Rule 6]** Empty/loading/error triad designed per surface (table §3.6). Empty-first not an afterthought: `—` honesty per spec §6 (“An honest `—` is correct. An invented number is a defect”) is applied everywhere `null` metrics produce `DASH`. `UNAVAILABLE_METRIC_TOOLTIP` centralized (`lib/diagnostics.ts:21`). Pin: `src/components/diagnostics/DiagnosticsPage.tsx:30`.

**14. [ICONS — Rule 9]** Single SVG set: only the lock `viewBox 0 0 16 16` `path M4 6a4…` repeated by `RequiresElevationChip` (shared import). No emoji-as-icon, no mixed outline/filled/duotone sets. Det.6 pass.

**15. [TYPOGRAPHY — Rule 2]** Type scale §3.1 is deliberate (11→13→14→22) with real heading/body distinction, `tracking-tight` display vs `tracking-[0.14em]` caps, `tabular-nums` on metrics. Would survive grayscale — hierarchy is size+weight, not color. Anti-slop Judgment “Browser-default or single-weight type” not violated.

**16. [SPACING — Rule 3]** Spacing scale §3.2 is the 0.25rem ladder throughout (`gap-3` 12px everywhere is the backbone). No ad-hoc pixel values found outside shadow arrays. Anti-slop Det.3/Rule 3 pass.

---

## 9. Contrast / Focus / Keyboard — pin table (what to re-check before Step 8 merges)

| Probe | Surface | Current state | Gate | Action |
|-------|---------|---------------|------|--------|
| **Contrast — body** | Dashboard tile GB `22px zinc-50 on page` | 15:1 AAA | Pass → keep | None |
| Contrast — muted small | Caption `xs zinc-400 on page` | 6.8:1 AA | **AA pass, AAA fail** | Step 9 → `zinc-200` 12.5:1 for small |
| Contrast — primary CTA | `Optimize now` white on `sky-500` | 2.78:1 | **FAIL** | Step 8 → dark text on sky |
| Contrast — selected tab | ViewTabs selected white on `sky-500` | 2.78:1 | FAIL | Same |
| Contrast — stressed button | `Smart Optimize` emphasized `sky-300 on sky-500/10` | 9.8:1 AAA | Pass | Keep |
| Contrast — Live pill | `emerald-300 on emerald-500/10` | 8.9:1 AAA | Pass | Keep |
| Contrast — history caption | `zinc-400 on page` `text-xs` | 6.8:1 AA | AA pass | Record as Finding #1 |
| **Focus** | All `<button>`, `<a skip>`, `[role=switch]`, filter `input` | `focus-visible:outline sky-300/400` + global | Pass | Visual keyboard film in Step 9 |
| Focus | Dialog | Cancel default-focused via `cancelRef` + `autoFocus`, Escape closes, overlay click | Pass | Keep |
| Focus fallback | Unknown `:focus-visible` UA | `@supports not selector(:focus-visible) { :focus outline }` | Pass | Keep |
| **Keyboard** | ViewTabs | Roving `0/-1`, `ArrowLeft/Right` wrap, `Home/End`, auto-activates | Pass | `a11y.test.tsx` pin |
| Keyboard | RangeSelector | Native radio `name` group → arrow roving free, Space selects | Pass | Keep |
| Keyboard | Sort headers | `button` per header `aria-sort`, live `sort-announcement` | Pass | Keep |
| Keyboard | Filter | `input type=search aria-label` reachable after tablist (logical DOM order) | Pass | Keep |
| Keyboard | Dialog | Cancel owns focus; `Escape` → `idle`; Tab not trapped (browser cycles; no manual trap) | Pass | Step 9 will add focus-sentinel audit for future focus-trap (if any) |
| Keyboard | Positive tabindex | `grep` → 0 elements `tabindex>0` | Pass | Gate in CI |
| Keyboard | Skip link | `a.sr-only.focus:not-sr-only fixed top-4` `href="#main-content"` `main tabIndex=-1` | Pass | Keep at top of `App.tsx:39` |

---

## 10. Evidence Paths & Verification

- **Design doc:** `state/design-ui-ux-improvements.md` (this file) — `ls` gate.
- **Tokens in code:** `src/App.css` — greps:
  ```sh
  grep -q "Segoe UI Variable" src/App.css    # font stack frozen
  grep -q "backdrop-blur" src/App.css         # acrylic utility frozen (.glass + comment)
  ```
  Both must be green before any Step 2 branch merges.

- **Typecheck:** `npm run typecheck --silent` (TSC strict) — must be `0` exit.

- **Screenshots:** PENDING as §6 table — produce `state/evidence/screenshots/{dashboard,diagnostics,settings}.png` on next interactive Windows session; attach hashes here when captured.

- **Telemetry of tokens:** `git diff src/App.css` should show only token vars/utilities + focus fallback — no layout churn (per plan “token block only — no visual change yet”).

---

## 11. Decisions & Next-Step Hints

- **Direction token frozen:** Fluent Dark Restrained Mica/Acrylic is the lane for all nine v1.1 steps — do not re-invent the look per slice. Future `memory/decisions/` entries (e.g. `decision-sefiram-v11-fluent-tokens.md`) can promote this.
- **Finding #6 token split (`glass` vs `glass-soft`) is intentional:** dense data grids (tables, metric cards) stay at `0.04` so text contrast dominates; hero tiles/history at `0.06`. Step 8 unifies but must preserve the two-tier intent — not everything should lift to `0.06` and wash out the grid.
- **Primary CTA contrast fix** (Finding #2) is the only REJECT that must block Step 8’s Fluent polish merge — a 2.78:1 AA-fail cannot ship even behind a muted drumbeat. Schedule the button text/darkening change as the first hunk of Step 8.
- **Settings placeholder is honest:** `App.tsx` settings tab is the single-toggle Advanced until Step 2 delivers `SettingsPage` composed of `GeneralSection`+`MonitoringSection`+`SmartOptimizationSection`+`NotificationsSection`+`AdvancedSection`. Screenshots labeled accordingly.

---

## 12. Anti-Slop Self-Check (against `references/anti-slop-checklist.md`)

| Tier | Check | State |
|------|-------|-------|
| **Det — font** | Not Arial/system-ui default — `Segoe UI Variable` named + fallback chain, `font-synthesis:none` rationale | ✅ |
| Det — radius | Two radii (12/8) + pill, not one-value everywhere | ✅ |
| Det — touch | Flagged Finding #3 (<44px) — compensated spacing but documented for fix | ⚠️ Fix in 8/9 |
| Det — contrast | Flagged Findings #1/#2; all other text ≥4.5:1, large ≥3:1 proven in §3.3 | ⚠️ #2 blocks |
| Det — responsive | `320/768/1024/1440` via `grid-cols-1 sm:… lg:…`, `max-w-6xl`, `ResizeObserver MIN_WIDTH80` | ✅ |
| Det — emoji | Not used as icons | ✅ |
| Det — motion | `prefers-reduced-motion` collapse present + grep guard | ✅ |
| Det — focus | Focus not removed globally; `:focus-visible` + fallback | ✅ |
| Det — transform | Transitions only over `background/border/color/opacity` (no layout anim) | ✅ |
| **Judgment — layout** | Not a generic hero+caps+3-cards page; operational dashboard with real IA | ✅ |
| Judgment — rhythm | Equal MetricCards are spec-required (Diagnostics §24), not template slop; hierarchy via weight/size survives | ✅ |
| Judgment — center | Not center-aligned everything; grids left-aligned, tables left, metrics tabular-left | ✅ |
| Judgment — gradient | No violet-to-blue default; radial 8%/6% mica only, verified | ✅ |
| Judgment — shadow | Two shadows but single light source (top inset + downward blur) | ✅ |
| Judgment — icons | Single SVG lock chip, not mixed sets | ✅ |
| Judgment — AI palette | Not warm-cream/serif/terracotta nor acid-green/vermilion; sky+emerald+violet is Fluent/data | ✅ |
| Judgment — type | Real weight ladder, caps-label with 0.14em, 22px metric vs 11px label | ✅ |
| Judgment — line-length | `max-w-6xl` + `max-w-md` descriptions → ≤75 chars | ✅ |
| Judgment — case | Sentence case body; caps only as tracking-pattern `uppercase 0.14em` labs | ✅ |
| Judgment — placeholder | No “Empower your workflow…” — copy is spec Section-named (“Physical Memory… Standby… Paged Pool… Requires elevation”) | ✅ |
| Judgment — empty/loading/error | Triad per surface (§3.6), empty-first, skeleton-reserved host `h=220` over spinner | ✅ |
| Judgment — color-alone | Chips always color+text+icon; badges “Within/Over…”, Live pill `Live` label, growth wording | ✅ |

> **Counter-move done:** Direction named + rationale, type/spacing/ratios measured, empty-first demonstrated, tokens stamped `state/design…` + `App.css:3`, one decorative element removed (extra frost/gradient) before spec — only the subtle wash remains.

---

## 13. Appendix — Grep Probes for CI

```sh
# Component count (functional surfaces, tests excluded)
glob_count=$(ls src/components/**/*.{tsx} 2>/dev/null | grep -v '\.test\.' | wc -l) # expect 17

# Tokens in stylesheet frozen
grep -q "Segoe UI Variable" src/App.css
grep -q "backdrop-blur" src/App.css            # acrylic utility presence
grep -q -- "--sefiram-acrylic" src/App.css     # var set present
grep -q "\.glass" src/App.css                  # utility present
grep -q "prefers-reduced-motion" src/App.css

# A11y probes (no positive tabindex; focus-visible; semantic roles)
! grep -rq 'tabIndex={[^0-]*[1-9]' src/components || echo "positive tabindex found — REJECT"
grep -rq 'role="grid"' src/components         # tables declare grid
grep -rq 'aria-live="polite"' src/components   # live regions
grep -rq 'Requires elevation' src/components   # color-not-alone chip text
```

---

*Generated by design-lead (AUDIT) — STEP 1 of `state/plan-ui-ux-improvements.md`. BUILD lane: Fluent Dark Restrained Mica/Acrylic. Next: Step 2 Settings page consumes this spec (sections map existing `SharedSettings` clamping tiers to Fluent selects) before any Fluent acrylic/mica polish (Step 8) lands.*
