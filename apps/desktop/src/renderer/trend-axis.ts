// The labels under a usage chart: as many as stand clear of each other at the
// width, language and text size on show.
import { useLayoutEffect, useRef } from 'react';

const LABEL_GAP = 4;

type Extent = { left: number; right: number };

const apart = (a: Extent, b: Extent) => a.right + LABEL_GAP <= b.left || b.right + LABEL_GAP <= a.left;

/** Which of `labels`, left to right, show: none past `bounds` or against the `now` mark, then every one, every
 *  second, every third… counted back from the last, until none meets the next. */
export function fittingLabels(labels: Extent[], bounds: Extent, now: Extent | null): boolean[] {
  const roomy = labels.map(
    (label) =>
      label.left >= bounds.left + LABEL_GAP &&
      label.right <= bounds.right - LABEL_GAP &&
      (!now || apart(label, now))
  );
  for (let every = 1; ; every += 1) {
    const shown = roomy.map((fits, index) => fits && (labels.length - 1 - index) % every === 0);
    const kept = labels.filter((_, index) => shown[index]);
    if (kept.every((label, index) => !index || apart(kept[index - 1], label))) return shown;
  }
}

/** Spread on an axis whose children are its labels: those without room are marked `data-crowded`. `drawn` names
 *  what the labels say and where, so a redraw that changes neither measures nothing. */
export function useAxisLabels<T extends HTMLElement>(drawn: string) {
  const ref = useRef<T>(null);
  // biome-ignore lint/correctness/useExhaustiveDependencies: other labels are measured anew
  useLayoutEffect(() => {
    const axis = ref.current;
    if (!axis) return undefined;
    const fit = () => {
      const card = (axis.closest('.stats-trend') ?? axis).getBoundingClientRect();
      if (!card.width) return;
      const mark = axis.querySelector('.quota-chart-axis-now');
      const labels = [...axis.children].filter((node) => node !== mark);
      const shown = fittingLabels(
        labels.map((node) => node.getBoundingClientRect()),
        card,
        mark?.getBoundingClientRect() ?? null
      );
      for (const [index, node] of labels.entries()) node.toggleAttribute('data-crowded', !shown[index]);
    };
    fit();
    document.fonts?.addEventListener('loadingdone', fit);
    const observer = typeof ResizeObserver === 'undefined' ? null : new ResizeObserver(fit);
    observer?.observe(axis);
    return () => {
      observer?.disconnect();
      document.fonts?.removeEventListener('loadingdone', fit);
    };
  }, [drawn]);
  return ref;
}
