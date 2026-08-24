/**
 * Shared constants for the Diagnostics page (plan P6-T1, spec Section 24).
 *
 * The unavailability explanation is centralized here so every em-dash cell
 * in the UI carries EXACTLY the same documented-API wording — the tests pin
 * this string, so changing the wording happens once, here.
 */

/**
 * Tooltip for metrics SefiRAM cannot source honestly (rendered as `—`).
 *
 * Every clause is factual for every call site:
 * - GlobalMemoryStatusEx / GetPerformanceInfo / PDH are the app's three
 *   documented sources (spec Section 6 data-source rules) and none of them
 *   exposes page-list splits or pagefile byte accounting;
 * - page-list details (Active/Modified/Zeroed/Free lists) exist only via
 *   undocumented NtQuerySystemInformation(SystemMemoryListInformation),
 *   which spec Section 6 forbids calling;
 * - the never-fake rule forbids estimating a replacement number.
 */
export const UNAVAILABLE_METRIC_TOOLTIP =
  "SefiRAM shows “—” because its documented Windows sources (GlobalMemoryStatusEx, GetPerformanceInfo, PDH counters) expose no stable value for this metric. Page-list details additionally require undocumented NtQuerySystemInformation calls that SefiRAM refuses to make — per the honesty rule it never estimates or fakes a memory statistic.";

/**
 * Self-monitoring budgets (plan P6-T2, spec Section 24: "enforced, not
 * aspirational"). These SELF_* constants mirror the Rust single sources
 * verbatim (`intelligence/thresholds.rs`):
 *
 *   DIAGNOSTICS_IDLE_RSS_BUDGET_MB      = 100  (idle RSS < 100 MB)
 *   DIAGNOSTICS_AVG_CPU_BUDGET_PERCENT  = 1.0  (avg CPU < 1% on a 4-core)
 */
export const SELF_RSS_BUDGET_MB = 100;
export const SELF_CPU_BUDGET_PERCENT = 1.0;

/** Budget verdict for one live self-metric (pure, unit-tested). */
export type BudgetState = "pass" | "fail" | "unknown";

const BYTES_PER_MB = 1024 ** 2;

/**
 * Working-set budget verdict against the strict `<` budget from spec
 * Section 24. Exactly at the limit counts as over — the spec writes
 * "< 100 MB", not "≤".
 */
export function rssBudgetState(workingSetBytes: number | null | undefined): BudgetState {
  if (workingSetBytes == null || !Number.isFinite(workingSetBytes)) return "unknown";
  return workingSetBytes < SELF_RSS_BUDGET_MB * BYTES_PER_MB ? "pass" : "fail";
}

/**
 * CPU budget verdict, same strict-`<` rule ("< 1% on a 4-core machine").
 */
export function cpuBudgetState(cpuPercent: number | null | undefined): BudgetState {
  if (cpuPercent == null || !Number.isFinite(cpuPercent)) return "unknown";
  return cpuPercent < SELF_CPU_BUDGET_PERCENT ? "pass" : "fail";
}

/**
 * Human wording of each badge state. A FAIL is deliberately informational,
 * not an alarm: the panel's job is honest visibility of SefiRAM's own
 * numbers, and amber says "look at this" without red urgency styling.
 */
export function budgetBadgeText(state: BudgetState, budgetLabel: string): string {
  switch (state) {
    case "pass":
      return `Within ${budgetLabel} budget`;
    case "fail":
      return `Over the ${budgetLabel} budget`;
    case "unknown":
      return "No data yet";
  }
}

/**
 * Compact uptime rendering ("45s", "12m 30s", "2h 05m", "3d 04h").
 * Pure so the format is pinned by tests; null → em dash upstream.
 */
export function formatUptime(totalSecs: number): string {
  const days = Math.floor(totalSecs / 86400);
  const hours = Math.floor((totalSecs % 86400) / 3600);
  const mins = Math.floor((totalSecs % 3600) / 60);
  const secs = totalSecs % 60;
  if (days > 0) return `${days}d ${String(hours).padStart(2, "0")}h`;
  if (hours > 0) return `${hours}h ${String(mins).padStart(2, "0")}m`;
  if (mins > 0) return `${mins}m ${String(secs).padStart(2, "0")}s`;
  return `${secs}s`;
}
