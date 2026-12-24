export interface InnerReadingAnchor {
  node: HTMLElement;
  viewportOffset: number;
  ratio?: number;
  /** The first character of the held line: at another width the lines of its block break elsewhere. */
  text?: { node: Text; offset: number };
}

export interface LiveAnchor {
  key: unknown;
  index: number;
  /** Tracked edge relative to the scroller's content origin (`logicalTop + viewportOffset`). */
  documentEdge: number;
  /** Tracked edge relative to the viewport's top (`rowRect[edge] - viewRect.top`). */
  viewportOffset: number;
  edge: 'top' | 'bottom';
  /** Visible block inside a crossing row, used on width changes so re-wrapped prose above the reader does not shift the visible line. */
  inner?: InnerReadingAnchor;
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
const standsWhereHeld = (held: number, offset: number): boolean => Math.abs(held - offset) < 1;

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

/** The first line of text in `block` that begins in the view. `held` is kept while its character stands on that line, or
 *  on the one the rounding of a correction took just over the top: taken anew at every width of a drag, the start of the
 *  line would walk through the text. */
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
    const line = [...range.getClientRects()].find((rect) => rect.height > 0 && rect.top >= viewRect.top - 0.5);
    if (!line) continue;
    if (line.top >= viewRect.bottom) return undefined;
    if (held && heldTop !== undefined && Math.abs(heldTop - line.top) < 0.5) return at(held, heldTop);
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

/** Where the held point stands now; undefined once it is not laid out. */
export function innerReadingPoint({ node, ratio, text }: InnerReadingAnchor): number | undefined {
  if (text) return heldCharacterTop(node.ownerDocument.createRange(), text);
  const rect = node.getBoundingClientRect();
  if (rect.height <= 0 || rect.width <= 0) return undefined;
  return ratio === undefined ? rect.top : rect.top + ratio * rect.height;
}
