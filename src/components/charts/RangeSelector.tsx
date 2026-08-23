/**
 * Segmented range selector for the history chart (plan P2-T7).
 *
 * Accessibility: a `radiogroup` of **native** radio inputs. Native radios
 * give us, for free and in every browser/AT combination:
 *
 * - roving arrow-key navigation across the group (←/↑/→/↓),
 * - Tab enters the group on the checked option, Tab again leaves it,
 * - Space selects the focused option,
 * - `aria-checked` state exposure without manual bookkeeping.
 *
 * The inputs are visually hidden (`sr-only`) and the styled pill is the
 * label; `peer-checked` mirrors selection into the visuals and
 * `peer-focus-visible` restores a visible keyboard focus ring.
 */

import { HISTORY_RANGES, type HistoryRangeSecs } from "../../lib/history";

type Props = {
  value: HistoryRangeSecs;
  onChange: (secs: HistoryRangeSecs) => void;
  disabled?: boolean;
};

export function RangeSelector({ value, onChange, disabled = false }: Props) {
  return (
    <div
      role="radiogroup"
      aria-label="Chart time range"
      className="inline-flex items-center gap-0.5 rounded-lg border border-white/10 bg-white/[0.04] p-0.5"
    >
      {HISTORY_RANGES.map((range) => {
        const selected = value === range.secs;
        return (
          <label key={range.secs} className="cursor-pointer select-none">
            <input
              type="radio"
              name="memory-history-range"
              value={range.secs}
              checked={selected}
              onChange={() => onChange(range.secs)}
              disabled={disabled}
              className="peer sr-only"
            />
            <span
              aria-hidden
              className={
                "block rounded-md px-2.5 py-1 text-xs font-medium tabular-nums transition-colors " +
                "text-zinc-400 hover:text-zinc-200 " +
                "peer-checked:bg-sky-500/20 peer-checked:text-sky-200 " +
                "peer-checked:shadow-[inset_0_0_0_1px_rgba(56,189,248,0.35)] " +
                "peer-focus-visible:ring-2 peer-focus-visible:ring-sky-400/60 " +
                "peer-disabled:cursor-not-allowed peer-disabled:opacity-50"
              }
            >
              {range.label}
            </span>
          </label>
        );
      })}
    </div>
  );
}
