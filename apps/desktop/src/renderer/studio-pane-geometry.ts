import { type MutableRefObject, type RefObject, useEffect, useLayoutEffect } from 'react';
import { flushSync } from 'react-dom';
import { cancelLayoutFrame, scheduleLayoutFrame } from './interaction-frame-scheduler';
import { STUDIO_NARROW_PANE } from './studio-pane-support';

// Tile hover chrome follows the Studio PANE width.
export function useStudioPaneObserver(
  studioRootRef: RefObject<HTMLDivElement | null>,
  setNarrowPane: (narrow: boolean) => void
) {
  // biome-ignore lint/correctness/useExhaustiveDependencies: refs and the state setter are stable; the observer attaches once on mount
  useLayoutEffect(() => {
    const element = studioRootRef.current;
    if (!element) return undefined;
    const apply = (width: number) => {
      if (width > 0) setNarrowPane(width <= STUDIO_NARROW_PANE);
    };
    apply(element.getBoundingClientRect().width);
    if (typeof ResizeObserver !== 'function') return undefined;
    const observer = new ResizeObserver((entries) => {
      const rootEntry = entries.find((candidate) => candidate.target === element);
      if (rootEntry) apply(rootEntry.contentRect.width || element.getBoundingClientRect().width);
    });
    observer.observe(element);
    return () => {
      observer.disconnect();
    };
  }, []);
}

/** Runs `follow` in the frame that scrolled or resized the element: a jump past what it holds paints what it lands on. */
export function useStudioScrollFollower(elementRef: RefObject<HTMLElement | null>, follow: () => void) {
  useEffect(() => {
    const element = elementRef.current;
    if (!element) return undefined;
    element.addEventListener('scroll', follow, { passive: true });
    const resized = typeof ResizeObserver === 'undefined' ? null : new ResizeObserver(follow);
    resized?.observe(element);
    return () => {
      element.removeEventListener('scroll', follow);
      resized?.disconnect();
    };
  }, [elementRef, follow]);
}

// Track the real grid width so rows stay flush when the window resizes; 0 until the grid has a box.
// Layout effect: measured after paint, the first frame would stand at the fallback width and then jump.
export function useStudioGridWidth(
  active: boolean,
  gridRef: RefObject<HTMLDivElement | null>,
  gridMotionFrame: MutableRefObject<number | null>,
  setGridMotionReady: (ready: boolean) => void,
  setGridWidth: (width: number) => void
) {
  // biome-ignore lint/correctness/useExhaustiveDependencies: refs and state setters are stable; the observer must only restart when `active` changes
  useLayoutEffect(() => {
    const element = gridRef.current;
    if (!active || !element) return undefined;
    setGridMotionReady(false);
    const width = Math.round(element.getBoundingClientRect().width);
    let measured = width > 0;
    setGridWidth(width);
    if (gridMotionFrame.current !== null) window.cancelAnimationFrame(gridMotionFrame.current);
    if (typeof window.requestAnimationFrame === 'function') {
      gridMotionFrame.current = window.requestAnimationFrame(() => {
        gridMotionFrame.current = window.requestAnimationFrame(() => {
          gridMotionFrame.current = null;
          setGridMotionReady(true);
        });
      });
    } else {
      setGridMotionReady(true);
    }
    if (typeof ResizeObserver === 'undefined') return undefined;
    let pendingWidth = 0;
    const observer = new ResizeObserver((entries) => {
      pendingWidth = Math.round(entries[0]?.contentRect.width || 0);
      if (pendingWidth <= 0) return;
      if (measured) {
        scheduleLayoutFrame(element, () => setGridWidth(pendingWidth));
        return;
      }
      measured = true;
      flushSync(() => setGridWidth(pendingWidth));
    });
    observer.observe(element);
    return () => {
      observer.disconnect();
      cancelLayoutFrame(element);
      if (gridMotionFrame.current !== null) {
        window.cancelAnimationFrame(gridMotionFrame.current);
        gridMotionFrame.current = null;
      }
    };
  }, [active]);
}
