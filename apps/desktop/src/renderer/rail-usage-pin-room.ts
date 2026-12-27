/** Layout constants of .rail-usage-pin-brand / -stack / .is-pinned in
 *  09-sidebar-chrome.css: one 44px mark-and-bar slot (the rail cell),
 *  two bars included. */
const PIN_ROW_HEIGHT = 44;

/** A slot's height: the 44px cell, or with the figure under the meter the cell
 *  plus its line (55px under one bar, 59px under two; `data-usage-figures`). */
export function usagePinRowHeight(figures: boolean, twoBars: boolean): number {
  if (!figures) return PIN_ROW_HEIGHT;
  return twoBars ? 59 : 55;
}

/** Layout height of one scroll chevron above or below the slots. */
const PIN_CHEVRON_HEIGHT = 12;

/** Height of the usage block on the rail: its slots with the scroll chevrons shown, or the one cell it folds to. */
export function usagePinBlockHeight(slots: number, rowHeight: number, chevrons: number): number {
  return slots > 0 ? slots * rowHeight + chevrons * PIN_CHEVRON_HEIGHT : PIN_ROW_HEIGHT;
}

/** How many of `total` slots the rail shows in `room`: at most `limit`, fewer when the rail is short so that the rest of
 *  the rail keeps its cells. Chevron room is reserved whenever slots are left out. 0 = not even one fits (the pie
 *  glyph). */
export function usagePinVisibleCount({
  room,
  total,
  limit,
  rowHeight,
}: {
  room: number;
  total: number;
  limit: number;
  /** Height of one slot ([`usagePinRowHeight`]). */
  rowHeight: number;
}): number {
  for (let count = Math.min(total, limit); count > 0; count -= 1)
    if (usagePinBlockHeight(count, rowHeight, count < total ? 2 : 0) <= room) return count;
  return 0;
}
