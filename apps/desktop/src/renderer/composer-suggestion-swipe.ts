import { type Touch as ReactTouch, type TouchEvent as ReactTouchEvent, useRef } from 'react';

import { TOUCH_LONG_PRESS_MS, TOUCH_SLOP_PX } from './remote-browser-touch';
import { horizontalSwipe } from './touch-gestures';

interface SwipeStart {
  id: number;
  x: number;
  y: number;
  at: number;
  /** The finger left the slop; `held` tells whether a long-press came first. */
  moved: boolean;
  held: boolean;
}

const touchOf = (event: ReactTouchEvent, id: number): ReactTouch | undefined =>
  Array.from(event.changedTouches).find((touch) => touch.identifier === id);

/** A rightward touch swipe across the composer field takes the shown suggestion, as Tab does
 *  (Smart Compose's mobile gesture). Touch events, not pointer events: a browser that claims the
 *  touch for a pan cancels the pointer but keeps delivering touch events. A long-press (selection,
 *  paste) that then drags is left to the platform. */
export function useSuggestionSwipe(shown: boolean, accept: () => void) {
  const start = useRef<SwipeStart | null>(null);
  return {
    onTouchStart(event: ReactTouchEvent<HTMLTextAreaElement>) {
      const touch = event.touches[0];
      start.current =
        shown && touch && event.touches.length === 1
          ? { id: touch.identifier, x: touch.clientX, y: touch.clientY, at: event.timeStamp, moved: false, held: false }
          : null;
    },
    onTouchMove(event: ReactTouchEvent<HTMLTextAreaElement>) {
      const current = start.current;
      if (!current) return;
      if (event.touches.length > 1) {
        start.current = null;
        return;
      }
      const touch = touchOf(event, current.id);
      if (!touch || current.moved) return;
      if (Math.hypot(touch.clientX - current.x, touch.clientY - current.y) <= TOUCH_SLOP_PX) return;
      current.moved = true;
      current.held = event.timeStamp - current.at >= TOUCH_LONG_PRESS_MS;
    },
    onTouchEnd(event: ReactTouchEvent<HTMLTextAreaElement>) {
      const current = start.current;
      start.current = null;
      const touch = current && touchOf(event, current.id);
      if (!current || !touch || current.held) return;
      if (horizontalSwipe(touch.clientX - current.x, touch.clientY - current.y) === 1) accept();
    },
    onTouchCancel() {
      start.current = null;
    },
  };
}
