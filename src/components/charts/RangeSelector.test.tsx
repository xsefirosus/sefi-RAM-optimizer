/**
 * RangeSelector contract tests (plan P2-T7).
 *
 * Keyboard navigability comes from native radio-group semantics (same
 * `name`, arrow-key roving selection, Tab in/out, Space to select) — the
 * browser implements it, so these tests pin the MECHANISM (a genuine native
 * radio group inside a labelled radiogroup) plus direct selection behavior,
 * rather than re-enacting browser internals jsdom may not ship.
 */

import { describe, expect, it, vi } from "vitest";
import { fireEvent, render } from "@testing-library/react";

import { HISTORY_RANGES } from "../../lib/history";
import { RangeSelector } from "./RangeSelector";

describe("RangeSelector", () => {
  it("renders all five ranges as a labelled radiogroup of native radios", () => {
    const { container, getByRole } = render(
      <RangeSelector value={300} onChange={() => {}} />,
    );

    const group = getByRole("radiogroup");
    expect(group.getAttribute("aria-label")).toBe("Chart time range");

    const radios = container.querySelectorAll<HTMLInputElement>(
      'input[type="radio"][name="memory-history-range"]',
    );
    expect(radios).toHaveLength(HISTORY_RANGES.length);
    // Native radios sharing one name = UA arrow-key navigation for free.
    for (const range of HISTORY_RANGES) {
      const input = Array.from(radios).find((el) => el.value === String(range.secs));
      expect(input, `${range.label} radio present`).toBeTruthy();
    }
  });

  it("marks only the active range checked", () => {
    const { container } = render(<RangeSelector value={3600} onChange={() => {}} />);
    const radios = Array.from(
      container.querySelectorAll<HTMLInputElement>('input[type="radio"]'),
    );
    const checked = radios.filter((el) => el.checked);
    expect(checked).toHaveLength(1);
    expect(checked[0]!.value).toBe("3600");
  });

  it("reports the chosen range through onChange", () => {
    const onChange = vi.fn();
    const { container } = render(<RangeSelector value={300} onChange={onChange} />);

    const oneHour = container
      .querySelectorAll<HTMLInputElement>('input[type="radio"]')[2]!;
    fireEvent.click(oneHour);

    expect(onChange).toHaveBeenCalledTimes(1);
    expect(onChange).toHaveBeenCalledWith(3600);
  });

  it("labels every option with its short form", () => {
    const { getByText } = render(<RangeSelector value={300} onChange={() => {}} />);
    for (const range of HISTORY_RANGES) {
      expect(getByText(range.label)).toBeTruthy();
    }
  });
});
