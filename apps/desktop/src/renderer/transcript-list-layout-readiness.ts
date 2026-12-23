import type { FlowWindow } from './transcript-flow-virtualizer';
import { firstRowEndingFrom } from './transcript-list-geometry';
import type { TranscriptRowModel } from './transcript-rows';

export const BODY_PENDING = '[data-transcript-pending]:not([data-transcript-pending="read"])';

/** Whether the mounted rows the reader sees are laid out as they will paint: `flow` for the rows in view (of an entering
 *  view also those up to `entryLead` px above it), `entry` (the rows an entering view shows, with no disclosure still
 *  moving) for the reveal. */
export function mountedRowsReadiness({
  element,
  rows,
  win,
  range,
  bottomInset,
  entryLead,
  rowElements,
  isMeasured,
}: {
  element: HTMLElement;
  rows: readonly TranscriptRowModel[];
  win: FlowWindow;
  range: { start: number; end: number };
  bottomInset: number;
  entryLead: number;
  rowElements: ReadonlyMap<unknown, HTMLElement>;
  isMeasured: (key: unknown) => boolean;
}): { flow: boolean; entry: boolean } {
  const visStart = Math.max(win.start, range.start >= 0 ? range.start : win.visibleStart);
  const lastVisible = range.end >= 0 ? range.end : win.visibleEnd;
  const visEnd = Math.min(win.end, lastVisible >= 0 ? lastVisible : win.end, rows.length - 1);
  const entering = element.style.visibility === 'hidden';
  const viewRect = element.getBoundingClientRect();
  const visibleBottom = viewRect.bottom - bottomInset;
  let flowStart = entering ? win.start : visStart;
  let flowEnd = visEnd;
  let domStart = Number.POSITIVE_INFINITY;
  let domEnd = -1;
  if (viewRect.height > 0) {
    const elementAt = (index: number) => {
      const row = rows[index];
      const el = row ? rowElements.get(row.key) : undefined;
      return el?.isConnected ? el : undefined;
    };
    const last = Math.min(win.end, rows.length - 1);
    const boxOf = (index: number) => elementAt(index)?.getBoundingClientRect();
    if (entering) flowStart = firstRowEndingFrom(viewRect.top - entryLead, win.start, last, boxOf);
    const first = firstRowEndingFrom(viewRect.top - 1, win.start, last, boxOf);
    for (let i = first; i <= last; i += 1) {
      const el = elementAt(i);
      if (!el) continue;
      const rect = el.getBoundingClientRect();
      if (rect.top > visibleBottom + 1) break;
      const intersects =
        rect.height === 0
          ? rect.top >= viewRect.top - 1 && rect.top <= visibleBottom + 1
          : rect.bottom > viewRect.top && rect.top < visibleBottom;
      if (!intersects) continue;
      if (i < domStart) domStart = i;
      if (i > domEnd) domEnd = i;
      if (!entering && i < flowStart) flowStart = i;
      if (i > flowEnd) flowEnd = i;
    }
  }
  const rowsReady = (start: number, end: number, checkMotion: boolean): boolean => {
    if (start > end) return false;
    for (let i = start; i <= end; i += 1) {
      const row = rows[i];
      const el = row ? rowElements.get(row.key) : undefined;
      if (!el?.isConnected) return false;
      if (el.querySelector('.message.streaming')) {
        if (entering && el.querySelector('[data-transcript-pending="live-entry"]')) return false;
        continue;
      }
      if (el.querySelector(BODY_PENDING)) return false;
      if (
        checkMotion &&
        (el.getAttribute('data-disclosure-animating') === 'true' ||
          el.querySelector('[data-disclosure-animating="true"]'))
      ) {
        return false;
      }
      if (!isMeasured(row.key)) {
        const rect = el.getBoundingClientRect();
        if (rect.width > 0 || rect.height > 0) return false;
      }
    }
    return true;
  };
  const entryStart = viewRect.height > 0 ? domStart : visStart;
  const entryEnd = viewRect.height > 0 ? domEnd : visEnd;
  return {
    flow: rowsReady(flowStart, flowEnd, false),
    entry: rowsReady(entryStart, entryEnd, true),
  };
}
