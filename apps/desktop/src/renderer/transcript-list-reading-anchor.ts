import type { TranscriptRowModel } from './transcript-rows';

export interface InnerReadingAnchor {
  node: HTMLElement;
  viewportOffset: number;
  ratio?: number;
  /** The words of a row that begins in the view (`wordsInView`): not the line at its top. */
  begins?: boolean;
  /** The first character of the held line: at another width the lines of its block break elsewhere. */
  text?: { node: Text; offset: number };
}

export interface LiveAnchor {
  key: unknown;
  index: number;
  /** Tracked edge relative to the scroller's content origin (`logicalTop + viewportOffset`). */
  documentEdge: number;
  /** Tracked edge relative to the viewport's top (`anchorEdgeAt`). */
  viewportOffset: number;
  /** `line`: the row's `inner` point. */
  edge: 'top' | 'bottom' | 'line';
  /** Visible block inside a crossing row, used on width changes so re-wrapped prose above the reader does not shift the visible line. */
  inner?: InnerReadingAnchor;
}

/** Whether the row stands under the transcript's live end: what a running turn adds comes above it and moves it down.
 *  A turn's gap goes with the row it opens. */
export function underLiveEnd(rows: readonly TranscriptRowModel[], index: number): boolean {
  const row = rows[index];
  if (row?._tag === 'TurnGap') return underLiveEnd(rows, index + 1);
  return (
    row?._tag === 'Thinking' || row?._tag === 'BandRest' || (row?._tag === 'UserMessage' && Boolean(row.item.steer))
  );
}

/** Whether the row, drawn as `el`, still grows at its end: a reply until all of it is revealed, the tool group a running
 *  turn ends in. */
export function growsAtEnd(row: TranscriptRowModel, el: HTMLElement): boolean {
  if (row._tag === 'ToolActivity') return Boolean(row.open);
  return (row._tag === 'AssistantPart' && Boolean(row.live)) || Boolean(el.querySelector('.message.streaming'));
}

/** The view went `by` px down its content: the lines it is held by went as far up in it. */
export function scrollAnchors(anchors: readonly LiveAnchor[], by: number): void {
  for (const anchor of anchors) {
    anchor.viewportOffset -= by;
    if (anchor.inner) anchor.inner.viewportOffset -= by;
  }
}

/** Whether a line drawn at `offset` is still where it is held: a scroll and a row's end each land on a whole device pixel,
 *  and what both miss by would add up over the corrections of a drag. What the reader scrolls is taken off the held places
 *  first (`scrollAnchors`). */
export const standsWhereHeld = (held: number, offset: number): boolean => Math.abs(held - offset) < 1;

/** Where a row's `edge`, drawn at `offset`, is held. */
export function heldRowOffset(
  before: readonly LiveAnchor[],
  key: unknown,
  edge: LiveAnchor['edge'],
  offset: number
): number {
  const held = before.find((anchor) => anchor.key === key && anchor.edge === edge)?.viewportOffset;
  return held !== undefined && standsWhereHeld(held, offset) ? held : offset;
}

/** True when the browser clamped `nativeTop` against a `nativeMaxTop` that
 *  dropped below the anchor's recorded logical offset. */
export function isAnchorScrollClamped(
  anchor: LiveAnchor,
  nativeTop: number,
  nativeMaxTop: number,
  held: number
): boolean {
  const anchorLogicalTop = anchor.documentEdge - anchor.viewportOffset;
  return (
    // Integer `scrollHeight - clientHeight` differs from the exact scroll max by strictly less than 1px;
    // keep integer offsets 1px+ short of `nativeMaxTop` in content space so unreported scrolls are preserved.
    Math.abs(nativeTop - nativeMaxTop) < 1 &&
    nativeTop + held < anchorLogicalTop - 0.5 &&
    nativeMaxTop + held < anchorLogicalTop - 0.5
  );
}

// Screen space already includes a browser shrink clamp (avoiding double compensation even during a gesture);
// content space preserves compositor or external scroll moves before their `scroll` event fires.
export function measureAnchorDrift(
  anchor: LiveAnchor,
  viewportEdge: number,
  nativeTop: number,
  nativeMaxTop: number,
  held: number,
  clampedTop: number | null
): { drift: number; clamped: boolean } {
  const clamped =
    (clampedTop !== null && Math.abs(nativeTop - clampedTop) < 0.5) ||
    isAnchorScrollClamped(anchor, nativeTop, nativeMaxTop, held);
  const drift = clamped ? viewportEdge - anchor.viewportOffset : nativeTop + held + viewportEdge - anchor.documentEdge;
  return { drift, clamped };
}

/** Where the view goes in a frame in which rows ease shut and leave the end above `kept`, the offset that keeps the reader's
 *  place: toward that end in step with them, undefined where the place can be kept. `end`: the end as painted. `shifts`
 *  and `left`: what the rows moved this frame, and what each still has to go, by index; `from`: the first under the place. */
export function towardLowerEnd(
  kept: number,
  end: number,
  shifts: readonly { index: number; delta: number }[],
  left: readonly { index: number; delta: number }[],
  from: number
): number | undefined {
  const sum = (rows: readonly { index: number; delta: number }[]) =>
    rows.reduce((total, { index, delta }) => (index >= from ? total + delta : total), 0);
  const moved = sum(shifts);
  const rest = sum(left);
  const short = kept - Math.max(0, end - rest);
  return moved < 0 && rest >= 0 && short >= 0.5 ? kept - (short * moved) / (moved - rest) : undefined;
}

const INNER_ANCHOR_BLOCKS =
  'h1, h2, h3, h4, h5, h6, p, pre, .markdown-code-lines, li, blockquote, table, tr, hr, .tool-activity-item, .reasoning-block';

/** The first character from `offset` on (`step` -1: back from it) that has a box: white space a line break swallows may
 *  have none, and has one at the width that breaks the line elsewhere. */
function drawnCharacter(
  range: Range,
  node: Text,
  offset: number,
  step: 1 | -1 = 1
): { offset: number; top: number } | undefined {
  for (let at = offset; at >= 0 && at < node.length; at += step) {
    range.setStart(node, at);
    range.setEnd(node, at + 1);
    const [box] = range.getClientRects();
    if (box) return { offset: at, top: box.top };
  }
  return undefined;
}

/** Where the held character stands now, or the one beside it while it has no box. */
function heldCharacterTop(range: Range, { node, offset }: NonNullable<InnerReadingAnchor['text']>): number | undefined {
  if (!node.isConnected || offset >= node.length) return undefined;
  return (drawnCharacter(range, node, offset) ?? drawnCharacter(range, node, offset, -1))?.top;
}

/** The first line of text in `block` that begins in the view. `held` is kept while its character stands on that line, on
 *  the one the rounding of a correction took just over the top, or on the one under a line it brought in there: taken anew
 *  at every width of a drag, the start of the line would walk through the text. */
function firstLineInView(
  block: HTMLElement,
  viewRect: DOMRect,
  held: InnerReadingAnchor['text']
): InnerReadingAnchor | undefined {
  const at = (text: { node: Text; offset: number }, top: number) => ({
    node: block,
    viewportOffset: top - viewRect.top,
    text,
  });
  const range = block.ownerDocument.createRange();
  const heldTop = held && block.contains(held.node) ? heldCharacterTop(range, held) : undefined;
  if (held && heldTop !== undefined && heldTop < viewRect.top - 0.5 && heldTop > viewRect.top - 1.5)
    return at(held, heldTop);
  const walker = block.ownerDocument.createTreeWalker(block, 4 /* NodeFilter.SHOW_TEXT */);
  for (let node = walker.nextNode() as Text | null; node; node = walker.nextNode() as Text | null) {
    range.selectNodeContents(node);
    const lines = [...range.getClientRects()].filter((rect) => rect.height > 0 && rect.top >= viewRect.top - 0.5);
    const [line] = lines;
    if (!line) continue;
    if (line.top >= viewRect.bottom) return undefined;
    if (held && heldTop !== undefined) {
      const under = line.top < viewRect.top + 0.5 && lines.find((rect) => rect.top > line.top + 0.5);
      if ([line, under].some((rect) => rect && Math.abs(heldTop - rect.top) < 0.5)) return at(held, heldTop);
    }
    let first = 0;
    let last = node.length - 1;
    while (first < last) {
      const middle = (first + last) >> 1;
      const drawn = drawnCharacter(range, node, middle);
      if (drawn && drawn.top < line.top - 0.5) first = drawn.offset + 1;
      else last = middle;
    }
    return at({ node, offset: drawnCharacter(range, node, first)?.offset ?? first }, line.top);
  }
  return undefined;
}

/** The block or line of a crossing row at the top of the view. `held`, what the row was held by, is returned as it is
 *  while it stands where it is held. */
export function captureInnerReadingAnchor(
  rowEl: HTMLElement,
  viewRect: DOMRect,
  held?: InnerReadingAnchor
): InnerReadingAnchor | undefined {
  const next = innerReadingAnchor(rowEl, viewRect, held?.text);
  return next &&
    held?.node === next.node &&
    held.text === next.text &&
    held.ratio === next.ratio &&
    standsWhereHeld(held.viewportOffset, next.viewportOffset)
    ? held
    : next;
}

function innerReadingAnchor(
  rowEl: HTMLElement,
  viewRect: DOMRect,
  held: InnerReadingAnchor['text']
): InnerReadingAnchor | undefined {
  let crossing: { node: HTMLElement; rect: DOMRect } | undefined;
  let starting: { node: HTMLElement; rect: DOMRect } | undefined;
  for (const node of rowEl.querySelectorAll<HTMLElement>(INNER_ANCHOR_BLOCKS)) {
    const rect = node.getBoundingClientRect();
    if (rect.height <= 0 || rect.width <= 0) continue;
    if (rect.bottom <= viewRect.top + 1) continue;
    if (rect.top >= viewRect.bottom) break;
    if (rect.top >= viewRect.top - 2) {
      starting = { node, rect };
      break;
    }
    crossing = { node, rect };
  }
  if (crossing) {
    const line = firstLineInView(crossing.node, viewRect, held);
    if (line) return line;
  }
  if (starting && (!crossing || starting.rect.top < viewRect.top + viewRect.height * 0.5)) {
    return { node: starting.node, viewportOffset: starting.rect.top - viewRect.top };
  }
  if (!crossing) return undefined;
  return {
    node: crossing.node,
    viewportOffset: 0,
    ratio: Math.max(0, Math.min(1, (viewRect.top - crossing.rect.top) / crossing.rect.height)),
  };
}

/** The words of a row that begin in the view: over them the row takes and gives up a date and a name. */
export function wordsInView(rowEl: HTMLElement, viewTop: number): InnerReadingAnchor | undefined {
  const node = rowEl.querySelector<HTMLElement>('.mx-chat-line, .message');
  const rect = node?.getBoundingClientRect();
  if (!node || !rect || rect.height <= 0 || rect.width <= 0 || rect.top < viewTop) return undefined;
  return { node, viewportOffset: rect.top - viewTop, begins: true };
}

/** Where the held point stands now; undefined once it is not laid out. */
export function innerReadingPoint({ node, ratio, text }: InnerReadingAnchor): number | undefined {
  if (text) return heldCharacterTop(node.ownerDocument.createRange(), text);
  const rect = node.getBoundingClientRect();
  if (rect.height <= 0 || rect.width <= 0) return undefined;
  return ratio === undefined ? rect.top : rect.top + ratio * rect.height;
}

/** Where the anchor's tracked edge stands in its row `rowEl` now, from the viewport's top; undefined once its line is not
 *  laid out. `rowRect`: the row's box, where it is read already. */
export function anchorEdgeAt(
  { edge, inner }: LiveAnchor,
  rowEl: HTMLElement,
  viewTop: number,
  rowRect?: DOMRect
): number | undefined {
  if (edge !== 'line') return (rowRect ?? rowEl.getBoundingClientRect())[edge] - viewTop;
  const point = inner && rowEl.contains(inner.node) ? innerReadingPoint(inner) : undefined;
  return point === undefined ? undefined : point - viewTop;
}
