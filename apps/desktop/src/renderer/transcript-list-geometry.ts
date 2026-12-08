/** No distance band while the tail is owned: the pinned flag alone decides,
 *  so every append and measured-size delta is an end pin wherever the
 *  viewport sits. */
export const SCROLL_END_THRESHOLD_PX = Number.POSITIVE_INFINITY;

/** Rounds a measured row height up to the next device-pixel boundary so the
 *  following row cannot sit over a sub-pixel bottom hairline. */
export function ceilRowHeight(height: number): number {
  if (!Number.isFinite(height) || height <= 0) return 0;
  if (Number.isInteger(height)) return height;
  const dpr =
    typeof window !== 'undefined' && Number.isFinite(window.devicePixelRatio) && window.devicePixelRatio > 0
      ? window.devicePixelRatio
      : 1;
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

/** Native reader motion is the only scroll authority until idle. */
export function shouldDeferTranscriptScrollAdjustment(hasReaderGesture: boolean): boolean {
  return hasReaderGesture;
}
