import { useLayoutEffect, useState } from 'react';
import { cancelLayoutFrame, scheduleLayoutFrame } from './interaction-frame-scheduler';
import { VISUALIZE_SIDE_BY_SIDE_MIN_WIDTH } from './visualize-store';

function visualizeWidthBucket(px: number): number {
  if (px <= 0) return 0;
  return px < VISUALIZE_SIDE_BY_SIDE_MIN_WIDTH ? 1 : VISUALIZE_SIDE_BY_SIDE_MIN_WIDTH;
}

/** Quantizes an element's width to the stacked-pane breakpoint so horizontal
 *  drag resizing does not re-render VisualizePane on every pixel. */
export function useElementWidth(element: HTMLElement | null): number {
  const [width, setWidth] = useState(0);
  useLayoutEffect(() => {
    if (!element) return;
    setWidth(visualizeWidthBucket(element.getBoundingClientRect().width));
    if (typeof ResizeObserver === 'undefined') return;
    const frameKey = {};
    let pending: number | null = null;
    const observer = new ResizeObserver((entries) => {
      const next = entries.at(-1)?.contentRect.width;
      if (next === undefined) return;
      pending = visualizeWidthBucket(next);
      scheduleLayoutFrame(frameKey, () => {
        if (pending === null) return;
        const measured = pending;
        pending = null;
        setWidth((current) => (current === measured ? current : measured));
      });
    });
    observer.observe(element);
    return () => {
      observer.disconnect();
      cancelLayoutFrame(frameKey);
    };
  }, [element]);
  return width;
}
