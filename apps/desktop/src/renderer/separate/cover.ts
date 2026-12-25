// The picture of its part that covers the page of a separate window (separate.html) until the part itself can be looked at.
import { useLayoutEffect } from 'react';

/** The longest loading cover of a pane itself (TERMINAL_COVER_MAX_MS). */
export const COVER_MAX_MS = 2_000;

let holds = 0;
let look: (() => void) | null = null;

/** While `held`, what this component shows is not there yet. Of no effect in the main window. */
export function useCoverHeld(held: boolean): void {
  useLayoutEffect(() => {
    if (!held) return undefined;
    holds += 1;
    return () => {
      holds -= 1;
      look?.();
    };
  }, [held]);
}

/** The part is mounted: the picture goes in the frame that shows it whole. A part that takes longer shows how it loads. */
export function liftCover(): () => void {
  const cover = document.getElementById('separate-cover');
  if (!cover) return () => undefined;
  let frame = 0;
  const stop = () => {
    window.cancelAnimationFrame(frame);
    window.clearTimeout(timer);
    look = null;
  };
  const lift = () => {
    stop();
    cover.remove();
  };
  const timer = window.setTimeout(lift, COVER_MAX_MS);
  look = () => {
    window.cancelAnimationFrame(frame);
    // What releases a hold may take another in the same commit.
    frame = window.requestAnimationFrame(() => holds === 0 && lift());
  };
  look();
  return stop;
}
