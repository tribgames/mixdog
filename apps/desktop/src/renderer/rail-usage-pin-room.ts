/** Layout constants of .rail-usage-pin-brand / -stack / .is-pinned in
 *  09-sidebar-chrome.css: one 44px mark-and-bar slot (the rail cell),
 *  two bars included. */
const PIN_ROW_HEIGHT = 44;
const PIN_ROW_GAP = 0;
const PIN_STACK_PADDING = 0;

/** A slot's height: the 44px cell, or with the figure under the meter the cell
 *  plus its line (55px under one bar, 59px under two; `data-usage-figures`). */
export function usagePinRowHeight(figures: boolean, twoBars: boolean): number {
  if (!figures) return PIN_ROW_HEIGHT;
  return twoBars ? 59 : 55;
}

export function usagePinStackHeight(rowCount: number, rowHeight = PIN_ROW_HEIGHT): number {
  if (rowCount <= 0) return 0;
  return PIN_STACK_PADDING + rowCount * rowHeight + (rowCount - 1) * PIN_ROW_GAP;
}

/** Layout height of one scroll chevron above or below the slots. */
const PIN_CHEVRON_HEIGHT = 12;

/** True when every rail part fits at its natural height with the stack shown. */
export function usagePinStackFits(input: {
  railHeight: number;
  navHeight: number;
  settingsHeight: number;
  rowCount: number;
  /** Height of the scroll chevrons, when the stack scrolls. */
  chevronHeight?: number;
  /** Height of one slot ([`usagePinRowHeight`]); the plain cell when absent. */
  rowHeight?: number;
}): boolean {
  if (input.rowCount <= 0) return true;
  const needed =
    input.navHeight +
    usagePinStackHeight(input.rowCount, input.rowHeight) +
    (input.chevronHeight ?? 0) +
    input.settingsHeight;
  return input.railHeight >= needed;
}

/** How many of `total` slots the rail shows: at most `limit`, fewer when the
 *  rail is short so the stack never reaches the destinations above or Settings
 *  below. Chevron room is reserved whenever slots are left out. 0 = not even
 *  one fits (the pie glyph). */
export function usagePinVisibleCount(
  input: Omit<Parameters<typeof usagePinStackFits>[0], 'rowCount' | 'chevronHeight'> & {
    total: number;
    limit: number;
  }
): number {
  for (let count = Math.min(input.total, input.limit); count > 0; count -= 1) {
    const fits = usagePinStackFits({
      ...input,
      rowCount: count,
      chevronHeight: count < input.total ? 2 * PIN_CHEVRON_HEIGHT : 0,
    });
    if (fits) return count;
  }
  return 0;
}
