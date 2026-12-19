export interface InnerReadingAnchor {
  node: HTMLElement;
  viewportOffset: number;
  ratio?: number;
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
  'h1, h2, h3, h4, h5, h6, p, pre, li, blockquote, table, hr, .tool-activity-item, .reasoning-block';

export function captureInnerReadingAnchor(rowEl: HTMLElement, viewRect: DOMRect): InnerReadingAnchor | undefined {
  const topLimit = viewRect.top + viewRect.height * 0.5;
  let crossingNode: HTMLElement | null = null;
  let crossingRect: DOMRect | null = null;
  for (const el of rowEl.querySelectorAll<HTMLElement>(INNER_ANCHOR_BLOCKS)) {
    const rect = el.getBoundingClientRect();
    if (rect.height <= 0 || rect.width <= 0) continue;
    if (rect.bottom <= viewRect.top + 1) continue;
    if (rect.top >= viewRect.bottom) break;
    if (rect.top >= viewRect.top - 2) {
      if (rect.top < topLimit || !crossingNode) {
        return { node: el, viewportOffset: rect.top - viewRect.top };
      }
      break;
    }
    crossingNode = el;
    crossingRect = rect;
  }
  if (crossingNode && crossingRect && crossingRect.height > 0) {
    return {
      node: crossingNode,
      viewportOffset: 0,
      ratio: Math.max(0, Math.min(1, (viewRect.top - crossingRect.top) / crossingRect.height)),
    };
  }
  return undefined;
}
