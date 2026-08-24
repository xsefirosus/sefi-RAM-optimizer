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
