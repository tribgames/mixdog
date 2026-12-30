import { type MouseEvent, type PointerEvent, useRef } from 'react';
import { flushSync } from 'react-dom';

/** Commits `update` before the input event returns; React's event batching otherwise defers it to a later microtask. */
export function commitImmediateOverlay(update: () => void): void {
  flushSync(update);
}

const waitsForTap = (pointerType: string | undefined) => pointerType === 'touch' || pointerType === 'pen';

/** What every trigger that acts on a press takes. A mouse activates on the press. The press of a finger or a pen may be
 *  the start of a scroll, so theirs activates on the click the browser gives a tap, and a scroll gets none. */
export function usePressTrigger<E extends HTMLElement = HTMLButtonElement>(activate: (event: MouseEvent<E>) => void) {
  const press = useRef<'acted' | 'waits' | null>(null);
  return {
    onPointerDown(event: PointerEvent<E>) {
      if (event.button !== 0) return;
      press.current = waitsForTap(event.pointerType) ? 'waits' : 'acted';
      if (press.current === 'acted') activate(event);
    },
    onClick(event: MouseEvent<E>) {
      const ended = press.current;
      press.current = null;
      // Assistive bridges may synthesize this click with detail=0, so `detail` cannot tell it from a keyboard click.
      if (ended === 'acted') return;
      if (event.detail === 0) {
        activate(event);
        return;
      }
      // A tap that lands beside a trigger can reach it as a click alone (the browser's touch target adjustment).
      if (ended !== 'waits' && !waitsForTap((event.nativeEvent as globalThis.PointerEvent).pointerType)) return;
      const trigger = event.currentTarget;
      const focused = document.activeElement === trigger;
      activate(event);
      // A mouse's press focuses the trigger after what it opened took the focus, a tap before: both leave it there,
      // so no opened search field raises the keyboard of a touch device.
      if (focused) queueMicrotask(() => trigger.focus({ preventScroll: true }));
    },
    onPointerCancel() {
      press.current = null;
    },
  };
}
