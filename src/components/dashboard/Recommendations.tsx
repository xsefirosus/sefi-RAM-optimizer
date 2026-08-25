/**
 * Non-blocking dashboard recommendations (plan P4-T4, spec Section 16).
 *
 * Derived from health factors and growth detection. Never a modal, never
 * urgent red styling when health is good. Wording for growth is exactly
 * "Potential abnormal memory growth detected" (never "confirmed leak").
 *
 * Severity is Low/Medium only; Low maps to de-emphasized muted styling,
 * Medium to a gentle amber chip. When health is good (score >= GOOD_MIN,
 * 70) the component shows a single plain "Memory health is Good — no
 * action needed." banner with muted styling, not urgency.
 *
 * Seams under test (P4-T4 checkpoint):
 * 1. Health ScoreResult -> chips mapping (pressure, available, growth).
 * 2. Growth flagged -> growth chip with pinned wording.
 * 3. Good health -> plain Good, no red/amber urgency.
 * 4. Severity mapping -> Low/Medium classes, never red.
 */

export interface HealthSummary {
  score: number;
  category: string;
  label: string;
  factors: Array<{
    kind: string;
    weight: number;
    contribution: number;
    detail: Record<string, unknown>;
  }>;
}

export interface GrowthEntry {
  pid: number;
  name: string;
  slopeMbPerMin: number;
  r2: number;
  peakBytes: number;
  reason: string;
}

type Props = {
  health: HealthSummary | null;
  growthEntries?: GrowthEntry[];
  /** Fallback single flag when per-pid list not available (derived from health factor). */
  growthFlagged?: boolean;
};

// Mirrors thresholds.rs HEALTH_SCORE_GOOD_MIN (single source, duplicated for UI honesty check).
const GOOD_MIN = 70;
const MODERATE_AVAILABLE_MB = 2048;

function hasHighPressure(health: HealthSummary): boolean {
  // Check MemoryPressure factor level or overall score band.
  for (const factor of health.factors) {
    if (factor.kind === "MemoryPressure") {
      const level = (factor.detail as { level?: string })?.level;
      if (level === "HIGH" || level === "CRITICAL") return true;
    }
  }
  return health.score < GOOD_MIN;
}

function hasLowAvailable(health: HealthSummary): boolean {
  for (const factor of health.factors) {
    if (factor.kind === "AvailableMemory") {
      const availableMb = (factor.detail as { availableMb?: number })?.availableMb;
      if (typeof availableMb === "number" && availableMb <= MODERATE_AVAILABLE_MB) {
        return true;
      }
    }
  }
  return false;
}

function isGrowthFlagged(
  health: HealthSummary | null,
  growthEntries: GrowthEntry[] | undefined,
  growthFlagged: boolean | undefined,
): boolean {
  if (growthFlagged) return true;
  if (growthEntries && growthEntries.length > 0) return true;
  if (!health) return false;
  // Also derive from health's AbnormalGrowth factor.
  for (const factor of health.factors) {
    if (factor.kind === "AbnormalGrowth") {
      const detected = (factor.detail as { detected?: boolean | null })?.detected;
      if (detected === true) return true;
    }
  }
  return false;
}

export function Recommendations({ health, growthEntries, growthFlagged }: Props) {
  if (!health) {
    return (
      <div
        data-testid="recommendations-loading"
        className="rounded-lg border border-white/5 bg-white/[0.03] px-4 py-3 text-sm text-zinc-400"
      >
        Checking memory health…
      </div>
    );
  }

  const growth = isGrowthFlagged(health, growthEntries, growthFlagged);
  const isGood = health.score >= GOOD_MIN && !growth;

  if (isGood) {
    return (
      <div
        data-testid="recommendations-good"
        className="rounded-lg border border-white/10 bg-white/[0.04] px-4 py-3 text-sm text-zinc-400"
        role="status"
        aria-live="polite"
      >
        <span className="font-medium text-zinc-300">Memory health is Good</span>
        <span className="text-zinc-400"> — no action needed.</span>
      </div>
    );
  }

  const chips: Array<{ id: string; text: string; testId: string }> = [];

  if (hasHighPressure(health)) {
    chips.push({
      id: "smart_optimize",
      text: "High memory pressure — try Smart Optimize",
      testId: "recommendation-smart-optimize",
    });
  }

  if (hasLowAvailable(health)) {
    chips.push({
      id: "close_background",
      text: "Available memory is low — consider closing background apps",
      testId: "recommendation-close-background",
    });
  }

  if (growth) {
    chips.push({
      id: "growth_review",
      text: "Potential abnormal memory growth detected — review Growth panel",
      testId: "recommendation-growth",
    });
  }

  if (chips.length === 0) {
    chips.push({
      id: "review_health",
      text: "Memory health degraded — review suggestions",
      testId: "recommendation-review",
    });
  }

  return (
    <div
      data-testid="recommendations"
      className="rounded-lg border border-amber-500/15 bg-amber-500/[0.06] px-4 py-3"
      role="status"
      aria-live="polite"
    >
      <div className="text-xs font-semibold tracking-wide text-amber-300/90 uppercase">
        Suggestions
      </div>
      <ul className="mt-2 flex flex-wrap gap-2">
        {chips.map((chip) => (
          <li
            key={chip.id}
            data-testid={chip.testId}
            className="inline-flex items-center rounded-full border border-amber-500/20 bg-amber-500/10 px-3 py-1 text-xs font-medium text-amber-200"
          >
            {chip.text}
          </li>
        ))}
      </ul>
    </div>
  );
}

/** Pure helper exported for tests: derive chip IDs from health + growth. */
export function deriveRecommendationIds(
  health: HealthSummary | null,
  growthFlagged: boolean,
): string[] {
  if (!health) return [];
  const growth = isGrowthFlagged(health, undefined, growthFlagged);
  const isGood = health.score >= GOOD_MIN && !growth;
  if (isGood) return ["health_good"];
  const ids: string[] = [];
  if (hasHighPressure(health)) ids.push("smart_optimize");
  if (hasLowAvailable(health)) ids.push("close_background");
  if (growth) ids.push("growth_review");
  if (ids.length === 0) ids.push("review_health");
  return ids;
}
