function pixelRatio(): number {
  return typeof window !== 'undefined' && Number.isFinite(window.devicePixelRatio) && window.devicePixelRatio > 0
    ? window.devicePixelRatio
    : 1;
}

/** `value` rounded to the nearest device-pixel boundary. */
export function roundToDevicePixel(value: number): number {
  const dpr = pixelRatio();
  return Math.round(value * dpr) / dpr;
}

/** Rounds a measured row height up to the next device-pixel boundary so the
 *  following row cannot sit over a sub-pixel bottom hairline. */
export function ceilRowHeight(height: number): number {
  if (!Number.isFinite(height) || height <= 0) return 0;
  if (Number.isInteger(height)) return height;
  const dpr = pixelRatio();
  const ceiled = Math.ceil(height * dpr - 1e-6) / dpr;
  return Math.max(height, ceiled);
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

/** The thread's top padding: the offset between the scroll origin and the spacer-relative row offsets. */
export function transcriptThreadInset(thread: Element): number {
  return Number.parseFloat(window.getComputedStyle(thread).paddingTop) || 0;
}

export interface ShiftedReadingAnchor {
  index: number;
  documentEdge: number;
  edge: 'top' | 'bottom';
  inner?: { documentTop?: number };
}

/** Keeps sibling anchors and inner block anchors aligned with rows shifted by a height-motion frame so the next
 *  compensation pass does not re-apply the motion's own shift. */
export function shiftReadingAnchors(
  candidates: readonly ShiftedReadingAnchor[],
  shifts: readonly { index: number; delta: number }[],
  held: ShiftedReadingAnchor
): void {
  for (const candidate of candidates) {
    let above = 0;
    let own = 0;
    for (const moved of shifts) {
      if (moved.index < candidate.index) above += moved.delta;
      else if (moved.index === candidate.index) own += moved.delta;
    }
    if (candidate.inner?.documentTop !== undefined) candidate.inner.documentTop += above;
    if (candidate !== held) candidate.documentEdge += above + (candidate.edge === 'bottom' ? own : 0);
  }
}

/** Native reader motion is the only scroll authority until idle. */
export function shouldDeferTranscriptScrollAdjustment(hasReaderGesture: boolean): boolean {
  return hasReaderGesture;
}
