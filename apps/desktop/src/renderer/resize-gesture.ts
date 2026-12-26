import { useCallback, useEffect, useLayoutEffect, useRef, type PointerEvent as ReactPointerEvent } from 'react';

let activeResizeCount = 0;
const activeResizeEndListeners = new Set<() => void>();

/** True while any pointer-captured split or panel resize drag is active. */
export function isActiveResize(): boolean {
  return activeResizeCount > 0;
}

/** Runs `listener` once the last active resize drag ends. */
export function onActiveResizeEnd(listener: () => void): () => void {
  activeResizeEndListeners.add(listener);
  return () => {
    activeResizeEndListeners.delete(listener);
  };
}

/** Chromium looks for what a drag takes where the press was, and once the pointer has moved: by then the handle may have
 *  left that place to a draggable title, whose drag would end the resize. */
function refuseDrag(event: DragEvent): void {
  event.preventDefault();
  event.stopImmediatePropagation();
}

export function beginActiveResize(): void {
  activeResizeCount += 1;
  if (activeResizeCount === 1 && typeof document !== 'undefined') {
    document.documentElement.dataset.resizing = 'true';
    window.addEventListener('dragstart', refuseDrag, true);
  }
}

export function endActiveResize(): void {
  if (activeResizeCount <= 0) return;
  activeResizeCount -= 1;
  if (activeResizeCount > 0) return;
  if (typeof document !== 'undefined') {
    delete document.documentElement.dataset.resizing;
    window.removeEventListener('dragstart', refuseDrag, true);
  }
  for (const listener of [...activeResizeEndListeners]) listener();
}

/**
 * One end-of-gesture path for pointer-captured resize handles. `finish(true)`
 * runs on pointerup (commit); `finish(false)` runs on pointercancel, lost
 * pointer capture, window blur, Escape, a superseding gesture, a handle that
 * leaves the page, unmount or `cancel` (revert to the last committed width).
 * Only the pointer that began the gesture ends it. `finish` runs at most once
 * per gesture.
 */
export function useResizeGesture(finish: (commit: boolean) => void) {
  const finishRef = useRef(finish);
  finishRef.current = finish;
  const session = useRef<{
    target: Element;
    pointerId: number;
    onBlur(): void;
    onKeyDown(event: KeyboardEvent): void;
  } | null>(null);
  const end = useCallback((commit: boolean) => {
    const current = session.current;
    if (!current) return;
    session.current = null;
    window.removeEventListener('blur', current.onBlur);
    window.removeEventListener('keydown', current.onKeyDown, true);
    try {
      current.target.releasePointerCapture(current.pointerId);
    } catch {
      // The pointer was already released (cancelled or element detached).
    }
    endActiveResize();
    finishRef.current(commit);
  }, []);
  const cancel = useCallback(() => end(false), [end]);
  useEffect(() => cancel, [cancel]);
  // A removed handle hears no more of its pointer.
  useLayoutEffect(() => {
    if (session.current?.target.isConnected === false) cancel();
  });
  const begin = (event: ReactPointerEvent<HTMLElement>) => {
    end(false);
    const target = event.currentTarget;
    target.setPointerCapture(event.pointerId);
    const onBlur = () => end(false);
    window.addEventListener('blur', onBlur);
    // The handle is pointer-captured, not focused: Escape is heard on the
    // window, in the capture phase so no inner handler can swallow it.
    const onKeyDown = (keyEvent: KeyboardEvent) => {
      if (keyEvent.key === 'Escape') end(false);
    };
    window.addEventListener('keydown', onKeyDown, true);
    session.current = { target, pointerId: event.pointerId, onBlur, onKeyDown };
    beginActiveResize();
  };
  const ending = (commit: boolean) => (event: ReactPointerEvent<HTMLElement>) => {
    if (event.pointerId === session.current?.pointerId) end(commit);
  };
  return {
    begin,
    cancel,
    handlers: {
      onPointerUp: ending(true),
      onPointerCancel: ending(false),
      onLostPointerCapture: ending(false),
    },
  };
}
