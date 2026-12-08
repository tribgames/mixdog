// The rule use-transcript-reveal.ts shows a visit by, as a check a page harness asks in any frame. Taken as the
// non-eager reveal takes it (`measure`, `settlingPending`, `isExact`): the rows in view are the list's rows whose
// extents meet the scrolled interval, in the list's own coordinates; a pending marker outside every row, or in a row in
// view that is not streaming, holds; the fonts loading hold. Where it differs from the reveal: the rows in view must also
// read back at exactly the extents the list gave them (the reveal's first-commit rule) in every frame, since a
// streaming row's held shrink (transcript-list-held-shrinks.ts) leaves its slot taller than its box while frames agree;
// the reader's place and the dock's chrome are not asked (each case places its reader, and no dock is mounted); and
// agreement across two frames is the caller's, over what its cases read.
import { transcriptScrollPosition } from '../transcript-follow-rules';
import { transcriptDockInset } from '../transcript-list-dock-inset';
import { ceilRowHeight, transcriptThreadInset } from '../transcript-list-geometry';
import { TRANSCRIPT_BOTTOM_SPACER, TRANSCRIPT_RELEARN_ATTRIBUTE } from '../transcript-virtual-cache';

// The reveal's own selectors and slack (use-transcript-reveal.ts).
const ROW = '.transcript-virtual-row';
const ROW_PENDING = '[data-transcript-pending]';
const STREAMING = '.message.streaming';
const OFFSET_SLACK_PX = 0.01;

const offset = (value) => Number.parseFloat(value) || 0;

/** What the list over `content` in the transcript `viewport` still has to land before its rows in view hold their
 *  final boxes, as a reason ('' when nothing). */
export function transcriptUnsettled(viewport, content) {
  if (document.fonts?.status === 'loading') return 'the fonts are loading';
  const position = transcriptScrollPosition(viewport);
  const inset = content.offsetTop || (content.parentElement ? transcriptThreadInset(content.parentElement) : 0);
  const top = position.top - inset;
  const bottom = top + position.viewportHeight;
  const total = offset(content.style.height);
  const endPadding = TRANSCRIPT_BOTTOM_SPACER + transcriptDockInset(viewport);
  const rows = [...content.querySelectorAll(`${ROW}:not([data-pinned-outside="true"])`)];
  const absoluteMode = total > 0 && rows[0]?.style.top !== '';
  const spaceBox = absoluteMode ? null : content.getBoundingClientRect();
  const inView = new Map();
  rows.forEach((row, index) => {
    if (absoluteMode) {
      const start = offset(row.style.top);
      const next = rows[index + 1];
      const end = next ? offset(next.style.top) : total;
      if (end <= top || start >= bottom) return;
      inView.set(row, { start, end: next ? end : end - endPadding });
      return;
    }
    const rect = row.getBoundingClientRect();
    const height = ceilRowHeight(rect.height);
    const start = rect.width > 0 || rect.height > 0 ? rect.top - spaceBox.top : row.offsetTop;
    const end = start + height;
    if (end <= top || start >= bottom) return;
    inView.set(row, { start, end });
  });
  for (const marker of content.querySelectorAll(ROW_PENDING)) {
    const row = marker.closest(ROW);
    if (!row) return 'a body or read outside the rows is pending';
    if (inView.has(row) && !row.querySelector(STREAMING)) return `row ${row.dataset.index} has a body or read pending`;
  }
  if (viewport.hasAttribute(TRANSCRIPT_RELEARN_ATTRIBUTE)) return 'a row estimate is being relearned';
  if (absoluteMode) {
    for (const [row, { start, end }] of inView) {
      const read = ceilRowHeight(row.getBoundingClientRect().height);
      if (Math.abs(read - (end - start)) >= OFFSET_SLACK_PX) {
        return `row ${row.dataset.index} reads ${read}px tall where the list gave it ${end - start}px`;
      }
    }
  }
  return '';
}
