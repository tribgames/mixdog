import { TRANSCRIPT_BAND_STEP_PX, TRANSCRIPT_THINKING_ROW_PX } from './transcript-virtual-cache';

function pixelRatio(): number {
  return typeof window !== 'undefined' && Number.isFinite(window.devicePixelRatio) && window.devicePixelRatio > 0
    ? window.devicePixelRatio
    : 1;
}

/** The share of a device pixel layout counts in; a length is cut down to a whole number of them. */
const LAYOUT_UNIT = 1 / 64;

/** `value` rounded to the nearest device-pixel boundary. */
export function roundToDevicePixel(value: number): number {
  const dpr = pixelRatio();
  return Math.round(value * dpr) / dpr;
}

/** Rounds a measured row height up to the next device-pixel boundary so the
 *  following row cannot sit over a sub-pixel bottom hairline. */
export function ceilRowHeight(height: number): number {
  if (!Number.isFinite(height) || height <= 0) return 0;
  const dpr = pixelRatio();
  if (Number.isInteger(height * dpr)) return height;
  const ceiled = Math.ceil(height * dpr - LAYOUT_UNIT / 2) / dpr;
  return Math.max(height, ceiled);
}

/** `value`, a size read back from layout or made of device pixels, as the length laid out at exactly it: as a decimal it
 *  may fall a hair short, and be cut down to one layout unit less. */
export function laidOutLength(value: number): number {
  const dpr = pixelRatio();
  return Number.isInteger(value) && Number.isInteger(dpr) ? value : value + LAYOUT_UNIT / 2 / dpr;
}

const FOOTER = '.response-footer';
/** The class of a `BandRest` row's content. */
export const BAND_REST = 'transcript-band-rest';

/** Whether the end line of the reply row `row` is a status phrase, led in as the working band is. */
export const leadsIn = (row: Element): boolean => row.querySelector(`${FOOTER} > .turn-status`) !== null;

/** Gives `room`, the content of a `BandRest` row, the height the end line above it leaves of the working band's: none, when
 *  the line is a status phrase and stands in the band's whole slot. With rows between the two (`data-whole`) it is all of
 *  the band's under those, less the lead a waiting phrase gives back once it ends. The band counted as one size, so the line
 *  and the room make up that size, not two rounded up apart (at 110%: 27 and 17 device pixels of 44, not 27 and 18). */
export function fitBandRest(room: HTMLElement | null): void {
  if (!room) return;
  let row = room.closest('.transcript-virtual-row')?.previousElementSibling;
  while (row && !row.querySelector(FOOTER)) row = row.previousElementSibling;
  const led = row ? leadsIn(row) : false;
  const slot = row ? footerSlot(row) : TRANSCRIPT_THINKING_ROW_PX;
  const line = led ? slot - TRANSCRIPT_BAND_STEP_PX : slot;
  if (room.dataset.whole) {
    const waits = Boolean(row?.querySelector(`${FOOTER} > .turn-status.waiting`));
    setRoom(room, 'height', ceilRowHeight(line + (waits ? 0 : TRANSCRIPT_BAND_STEP_PX)));
    return;
  }
  setRoom(room, 'height', led ? 0 : ceilRowHeight(TRANSCRIPT_BAND_STEP_PX + line) - ceilRowHeight(line));
}

/** Fits the room under the reply row `row`, whose end line came or changed. False when the list ends in neither that room
 *  nor the working band: nothing there takes up what a shorter line gives back. */
export function fitBandRestUnder(row: Element): boolean {
  const rows = row.parentElement;
  const rest = rows?.querySelector<HTMLElement>(`.${BAND_REST}`) ?? null;
  fitBandRest(rest);
  return Boolean(rest ?? rows?.querySelector('[data-tag="Thinking"]'));
}

/** A row as laid out: its height, and `slot` (`footerSlot`). */
export interface RowBox {
  height: number;
  slot: number;
}

export function rowBox(element: Element, height = element.getBoundingClientRect().height): RowBox {
  return { height, slot: footerSlot(element) };
}

/** The height a turn's status line takes at the end of its reply's row, its lead included; 0 where the row has none. */
export function footerSlot(element: Element): number {
  const height = element.querySelector(FOOTER)?.getBoundingClientRect().height ?? 0;
  return height > 0 && leadsIn(element) ? height + TRANSCRIPT_BAND_STEP_PX : height;
}

/** The whole device pixels a row `height` px tall takes. The status line it may end in (`slot`) counts by itself, as the
 *  live band whose place it takes, with the room under it (`fitBandRest`), did in a row of its own: the turn ending moves
 *  nothing. */
export function rowSize({ height, slot }: RowBox): number {
  return slot > 0 && height > slot ? ceilRowHeight(height - slot) + ceilRowHeight(slot) : ceilRowHeight(height);
}

function setRoom(element: HTMLElement, side: 'marginBottom' | 'top' | 'height', room: number): void {
  const next = room * pixelRatio() < LAYOUT_UNIT / 2 ? 0 : laidOutLength(room);
  if (Math.abs((Number.parseFloat(element.style[side]) || 0) - next) < LAYOUT_UNIT / 8) return;
  element.style[side] = next > 0 ? `${next}px` : '';
}

/** Ends the row `element`, laid out as `box`, on a whole device pixel; the size it then takes, which the list's model holds
 *  it at. A scroll offset is a whole number of them, so rows ending in between left a followed view a different fraction off
 *  its end at every height: what stands under them moved up and down by it. What it is short of one comes over the line it
 *  ends in: the status line stands on that pixel where the working line did. */
export function endRowOnPixel(element: HTMLElement, box: RowBox): number {
  const { height, slot } = box;
  const size = rowSize(box);
  setRoom(element, 'marginBottom', size - height);
  const footer = slot > 0 && height > slot ? element.querySelector<HTMLElement>(FOOTER) : null;
  if (footer) setRoom(footer, 'top', size - height);
  const band = element.querySelector<HTMLElement>(':scope > [data-tag="Thinking"]');
  if (band) setRoom(band, 'top', size - height);
  return size;
}

export function rememberRowHeight(element: HTMLElement, height: number): number {
  // A pending parser/chunk is not a new measurement of the resolved content.
  // CSS holds the last real box until the pending marker leaves the row.
  if (!element.querySelector('[data-transcript-pending]')) {
    const next = `${height}px`;
    if (element.style.getPropertyValue('--transcript-measured-height') !== next) {
      element.style.setProperty('--transcript-measured-height', next);
    }
  }
  return height;
}

/** The first of rows `start` to `end` whose box ends at `y` or under it, by a few reads: rows stand in order. A row that
 *  is not laid out tells no place, and nothing is passed over then (`start`). */
export function firstRowEndingFrom(
  y: number,
  start: number,
  end: number,
  boxOf: (index: number) => { top: number; bottom: number; width: number } | undefined
): number {
  let low = start;
  let high = end;
  while (low < high) {
    const middle = (low + high) >> 1;
    const box = boxOf(middle);
    if (!box || (box.width === 0 && box.bottom === box.top)) return start;
    if (box.bottom < y) low = middle + 1;
    else high = middle;
  }
  return low;
}

/** The width the rows of `viewport` wrap at: their column's (desktop/12-transcript.css), which the pane outgrows and the
 *  conversation width setting changes; the viewport's while no list has drawn the column. */
export function transcriptRowsWidth(viewport: HTMLElement): number {
  return viewport.querySelector<HTMLElement>('.transcript-virtual-column')?.offsetWidth || viewport.clientWidth;
}

/** The thread's top padding: the offset between the scroll origin and the spacer-relative row offsets. */
export function transcriptThreadInset(thread: Element): number {
  return Number.parseFloat(window.getComputedStyle(thread).paddingTop) || 0;
}
