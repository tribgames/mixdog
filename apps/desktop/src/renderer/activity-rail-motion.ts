import { type RefObject, useCallback, useLayoutEffect, useRef } from 'react';

const GLIDE = 'activity-rail-glide';
const TIMING: KeyframeAnimationOptions = { id: GLIDE, duration: 180, easing: 'cubic-bezier(0.2, 0.8, 0.2, 1)' };
const CELLS = '[data-rail-key]';
/** The gap a held item leaves: another element at each place, so it glides within one section only. */
export const RAIL_GAP_KEY = 'gap';

/** Lets the rail's cells glide to where the next commit puts them. The returned call notes where they stand: make it before
 *  every change of the user's. */
export function useRailGlide(rail: RefObject<HTMLElement | null>): () => void {
  const stood = useRef<Map<string, { top: number; list: Element | null }> | null>(null);
  const cells = useCallback(() => [...(rail.current?.querySelectorAll<HTMLElement>(CELLS) ?? [])], [rail]);
  useLayoutEffect(() => {
    const before = stood.current;
    stood.current = null;
    if (!before || window.matchMedia?.('(prefers-reduced-motion: reduce)').matches) return;
    const moving = cells().filter((cell) => !cell.matches('[data-held], [data-landing]') && cell.animate);
    for (const cell of moving)
      for (const animation of cell.getAnimations()) if (animation.id === GLIDE) animation.cancel();
    const tops = moving.map((cell) => cell.getBoundingClientRect().top);
    moving.forEach((cell, index) => {
      const was = before.get(cell.dataset.railKey ?? '');
      if (cell.dataset.railKey === RAIL_GAP_KEY && was?.list !== cell.parentElement) return;
      if (!was) cell.animate([{ opacity: 0 }, { opacity: 1 }], TIMING);
      else if (Math.abs(was.top - tops[index]) >= 0.5)
        cell.animate([{ transform: `translateY(${was.top - tops[index]}px)` }, { transform: 'none' }], TIMING);
    });
  });
  return useCallback(() => {
    stood.current = new Map(
      cells().map((cell) => [
        cell.dataset.railKey ?? '',
        { top: cell.getBoundingClientRect().top, list: cell.parentElement },
      ])
    );
  }, [cells]);
}
