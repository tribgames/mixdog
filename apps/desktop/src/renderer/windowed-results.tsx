import { defaultRangeExtractor, observeElementRect, type Range, useVirtualizer } from '@tanstack/react-virtual';
import { type ReactNode, useCallback, useLayoutEffect, useRef, useState } from 'react';

/** Lists up to this many items render whole; a longer one mounts the items near the viewport. */
const RESULT_WINDOW_MIN = 60;
/** Items kept mounted past each viewport edge: a fling or a Tab press lands on items that exist. */
const RESULT_OVERSCAN = 16;

export type MeasureItem = (element: Element | null) => void;

/** The items of one results list, under its summary line inside the scrolling results box `scrollEl`. A long list
 *  mounts the items near the viewport, plus the one holding focus and its two neighbours (Tab and Shift+Tab walk on
 *  from it wherever the list is scrolled), with spacers at their measured heights for the rest. Each item element
 *  carries `data-index` and, while windowed, the `measure` ref. */
export function WindowedResults({
  scrollEl,
  count,
  estimateSize,
  getItemKey,
  renderItem,
}: {
  scrollEl: HTMLDivElement | null;
  count: number;
  estimateSize(index: number): number;
  getItemKey(index: number): string;
  renderItem(index: number, measure?: MeasureItem): ReactNode;
}) {
  const windowed = count > RESULT_WINDOW_MIN;
  const startRef = useRef<HTMLDivElement>(null);
  const [margin, setMargin] = useState(0);
  const [focused, setFocused] = useState(-1);
  const [initialRect] = useState(() => ({ width: 0, height: window.innerHeight }));
  const rangeExtractor = useCallback(
    (range: Range) => {
      const indexes = new Set(defaultRangeExtractor(range));
      if (focused >= 0) {
        for (let index = Math.max(0, focused - 1); index <= Math.min(count - 1, focused + 1); index += 1) {
          indexes.add(index);
        }
      }
      return [...indexes].sort((left, right) => left - right);
    },
    [count, focused]
  );
  const virtualizer = useVirtualizer<HTMLDivElement, Element>({
    count,
    enabled: windowed,
    getScrollElement: () => scrollEl,
    estimateSize,
    getItemKey,
    overscan: RESULT_OVERSCAN,
    scrollMargin: margin,
    rangeExtractor,
    useFlushSync: false,
    initialRect,
    // A results box without a box yet (a hidden dock) windows against the window's height, never zero rows.
    observeElementRect: (instance, notify) =>
      observeElementRect(instance, (rect) =>
        notify(rect.height > 0 ? rect : { width: rect.width, height: window.innerHeight })
      ),
  });
  // The items start under the summary line: their offsets are measured from the box's top.
  useLayoutEffect(() => {
    const start = startRef.current;
    if (!windowed || !scrollEl || !start) return;
    const top = start.getBoundingClientRect().top - scrollEl.getBoundingClientRect().top + scrollEl.scrollTop;
    setMargin((current) => (Math.abs(current - top) > 0.5 ? top : current));
  });
  useLayoutEffect(() => {
    if (!windowed || !scrollEl) return undefined;
    const onFocusIn = (event: FocusEvent) => {
      const item = (event.target as Element | null)?.closest?.('[data-index]');
      const index = Number(item?.getAttribute('data-index'));
      if (item && scrollEl.contains(item) && Number.isInteger(index)) setFocused(index);
    };
    scrollEl.addEventListener('focusin', onFocusIn);
    return () => scrollEl.removeEventListener('focusin', onFocusIn);
  }, [scrollEl, windowed]);
  if (!windowed) return Array.from({ length: count }, (_, index) => renderItem(index));
  const items = virtualizer.getVirtualItems();
  const spacer = (key: string, height: number) => (
    <div key={key} ref={key === 'results-start' ? startRef : undefined} aria-hidden="true" style={{ height }} />
  );
  let end = items[0]?.start ?? margin;
  const nodes: ReactNode[] = [spacer('results-start', end - margin)];
  for (const item of items) {
    if (item.start > end) nodes.push(spacer(`gap:${item.key}`, item.start - end));
    nodes.push(renderItem(item.index, virtualizer.measureElement));
    end = item.end;
  }
  const trailing = margin + virtualizer.getTotalSize() - end;
  if (trailing > 0) nodes.push(spacer('results-end', trailing));
  return nodes;
}
