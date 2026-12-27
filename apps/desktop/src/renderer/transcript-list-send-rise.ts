import { type RefObject, useCallback, useLayoutEffect, useMemo, useRef } from 'react';
import { HEIGHT_MOTION_EASING, HEIGHT_MOTION_MS } from './transcript-height-motion';
import { reducedMotion } from './markdown-stream-fade';

/** A prompt come to a followed end takes its room in one commit: the rows are laid out, and the view scrolled, where they
 *  rest. This shows them rising there from where they stood. Nothing but the picture moves; what reads places on the page
 *  ends it first (`land`). */
export function useSendRise(spacer: RefObject<HTMLDivElement | null>) {
  const running = useRef<Animation | null>(null);
  const land = useCallback(() => {
    running.current?.cancel();
    running.current = null;
  }, []);
  useLayoutEffect(() => land, [land]);

  /** `px`: how far the rows in view went up for it. */
  const rise = useCallback(
    (px: number) => {
      const space = spacer.current;
      const view = space?.ownerDocument.defaultView;
      const thread = space?.parentElement;
      if (!space?.animate || !view || !thread || reducedMotion()) return;
      const left = running.current ? new view.DOMMatrix(view.getComputedStyle(space).transform).m42 : 0;
      land();
      if (px + left < 1) return;
      const animation = space.animate([{ transform: `translateY(${px + left}px)` }, { transform: 'none' }], {
        duration: HEIGHT_MOTION_MS,
        easing: HEIGHT_MOTION_EASING,
      });
      running.current = animation;
      // Drawn lower, the rows would lengthen what can be scrolled.
      thread.style.overflowY = 'clip';
      animation.onfinish = land;
      animation.finished
        .catch(() => {})
        .then(() => {
          if (!running.current) thread.style.overflowY = '';
        });
    },
    [land, spacer]
  );
  return useMemo(() => ({ rise, land, rising: () => running.current !== null }), [rise, land]);
}
