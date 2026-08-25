import type { MemorySnapshot } from "../../lib/types";
import { DASH, formatGb, formatPercent, ratioPercent } from "../../lib/format";

type Props = {
  snapshot: MemorySnapshot | null;
};

function Tile({
  label,
  gb,
  percent,
  sublabel,
}: {
  label: string;
  gb: string;
  percent: string;
  sublabel?: string;
}) {
  return (
    <div
      className="relative overflow-hidden rounded-xl border border-white/10 bg-white/[0.06] backdrop-blur-xl px-5 py-4 shadow-[0_4px_24px_rgba(0,0,0,0.25),inset_0_1px_0_rgba(255,255,255,0.06)]"
      role="group"
      aria-label={`${label} ${gb} ${percent}`}
    >
      {/* Fluent mica highlight */}
      <div className="pointer-events-none absolute inset-0 rounded-xl bg-gradient-to-b from-white/[0.07] to-transparent" aria-hidden />
      <div className="relative">
        <div className="text-[11px] font-semibold tracking-[0.14em] text-zinc-400 uppercase">{label}</div>
        <div className="mt-2 flex items-baseline gap-2">
          <span className="text-[22px] font-semibold tracking-tight text-zinc-50 tabular-nums">{gb}</span>
          <span className="text-[13px] font-medium text-zinc-400 tabular-nums">{percent}</span>
        </div>
        {sublabel ? <div className="mt-1 text-xs text-zinc-400">{sublabel}</div> : null}
      </div>
    </div>
  );
}

export function MemoryTiles({ snapshot }: Props) {
  if (!snapshot) {
    return (
      <div className="grid grid-cols-1 gap-3 sm:grid-cols-2 lg:grid-cols-4" aria-live="polite" aria-busy="true">
        <Tile label="Total" gb={DASH} percent={DASH} sublabel="Physical memory" />
        <Tile label="Used" gb={DASH} percent={DASH} />
        <Tile label="Available" gb={DASH} percent={DASH} />
        <Tile label="Commit" gb={DASH} percent={DASH} sublabel="Committed / Limit" />
      </div>
    );
  }

  const total = snapshot.totalPhysicalBytes;
  const used = snapshot.usedPhysicalBytes;
  const avail = snapshot.availablePhysicalBytes;
  const commitUsed = snapshot.commitUsageBytes;
  const commitLimit = snapshot.commitLimitBytes;

  const usedPct = ratioPercent(used, total);
  const availPct = ratioPercent(avail, total);

  // Commit percentage comes from backend if available; fallback to derived.
  const commitPct = snapshot.commitPercentage ?? ratioPercent(commitUsed, commitLimit);

  return (
    <div className="grid grid-cols-1 gap-3 sm:grid-cols-2 lg:grid-cols-4" aria-live="polite">
      <Tile label="Total" gb={formatGb(total)} percent={DASH} sublabel="Physical memory" />
      <Tile label="Used" gb={formatGb(used)} percent={formatPercent(usedPct)} />
      <Tile label="Available" gb={formatGb(avail)} percent={formatPercent(availPct)} />
      <Tile
        label="Commit"
        gb={`${formatGb(commitUsed)} / ${formatGb(commitLimit)}`}
        percent={formatPercent(commitPct)}
        sublabel="Committed / Limit"
      />
    </div>
  );
}
