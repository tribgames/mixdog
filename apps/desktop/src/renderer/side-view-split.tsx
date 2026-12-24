// The heights of a column of parts that stand under one another, and the sashes between them that change those.
import {
  Component,
  type KeyboardEvent,
  type PointerEvent,
  type ReactNode,
  type RefObject,
  useLayoutEffect,
  useRef,
  useState,
} from 'react';
import { t } from './i18n';
import { cancelLayoutFrame, scheduleLayoutFrame } from './interaction-frame-scheduler';
import { useResizeGesture } from './resize-gesture';
import './side-view-parts.css';

/** One arrow press on a sash, as on the panels' width edges. */
const HEIGHT_STEP = 16;

export function normalizeSideSplitSizes(value: unknown, count: number): number[] {
  if (count <= 0) return [];
  const equal = Array.from({ length: count }, () => 100 / count);
  if (!Array.isArray(value) || value.length !== count) return equal;
  const sizes = value.map(Number);
  if (sizes.some((size) => !Number.isFinite(size) || size <= 0)) return equal;
  const total = sizes.reduce((sum, size) => sum + size, 0);
  if (total <= 0) return equal;
  return sizes.map((size) => (size / total) * 100);
}

export function resizeSideSplitSizes(
  sizes: readonly number[],
  index: number,
  deltaPx: number,
  totalPx: number,
  minPx = 96
): number[] {
  if (index < 0 || index >= sizes.length - 1 || totalPx <= 0) return [...sizes];
  const next = normalizeSideSplitSizes(sizes, sizes.length);
  const firstPx = (next[index] / 100) * totalPx;
  const secondPx = (next[index + 1] / 100) * totalPx;
  const pairPx = firstPx + secondPx;
  const appliedMin = Math.min(minPx, pairPx / 2);
  const resizedFirst = Math.max(appliedMin, Math.min(pairPx - appliedMin, firstPx + deltaPx));
  next[index] = (resizedFirst / totalPx) * 100;
  next[index + 1] = ((pairPx - resizedFirst) / totalPx) * 100;
  return next;
}

function readSizes(key: string, count: number): number[] {
  try {
    return normalizeSideSplitSizes(JSON.parse(window.localStorage.getItem(key) || 'null'), count);
  } catch {
    return normalizeSideSplitSizes(null, count);
  }
}

/** The parts of `column`, its direct children marked `data-side-part` that show, in order. */
export function partsOf(column: HTMLElement | null): HTMLElement[] {
  return column ? [...column.querySelectorAll<HTMLElement>(':scope > [data-side-part]:not([hidden])')] : [];
}

interface KeptScrollProps {
  column: RefObject<HTMLElement | null>;
  /** The parts, in the order they stand in the page. */
  order: readonly string[];
  children: ReactNode;
}
type Scrolled = { element: Element; top: number; left: number };

/** Holds what is scrolled in the parts when they change places: React takes a part out of the page and back to move it,
 *  which starts its scroll over. */
export class KeptScroll extends Component<KeptScrollProps> {
  override getSnapshotBeforeUpdate({ order }: KeptScrollProps): Scrolled[] | null {
    const next = this.props.order;
    const stayed = order.filter((id) => next.includes(id));
    if (stayed.join() === next.filter((id) => order.includes(id)).join()) return null;
    return [...(this.props.column.current?.querySelectorAll('[data-side-part] *') ?? [])]
      .filter((element) => element.scrollTop !== 0 || element.scrollLeft !== 0)
      .map((element) => ({ element, top: element.scrollTop, left: element.scrollLeft }));
  }

  override componentDidUpdate(_previous: KeptScrollProps, _state: unknown, scrolled: Scrolled[] | null) {
    for (const { element, top, left } of scrolled ?? []) element.scrollTo({ top, left, behavior: 'instant' });
  }

  override render() {
    return this.props.children;
  }
}

const heightOf = (parts: readonly HTMLElement[]) => parts.reduce((sum, part) => sum + part.offsetHeight, 0);

/** The share of the column each part of `group` has, remembered per group, and what its sashes do. */
export function useSideViewSplit(
  column: RefObject<HTMLElement | null>,
  side: string,
  group: readonly string[],
  shown: boolean
) {
  const key = `mixdog.desktop.side-view-split.${side}.${group.join('+')}.v1`;
  const [sizesByKey, setSizesByKey] = useState<Record<string, number[]>>({});
  const sizes = sizesByKey[key] ?? readSizes(key, group.length);
  const rendered = useRef(sizes);
  rendered.current = sizes;
  const drag = useRef<{ index: number; y: number; total: number; from: number[]; sizes: number[] } | null>(null);
  const frame = useRef({});
  const show = (next: readonly number[]) =>
    partsOf(column.current).forEach((part, index) => {
      part.style.flexBasis = `${next[index]}%`;
    });
  const commit = (next: number[]) => {
    setSizesByKey((current) => ({ ...current, [key]: next }));
    try {
      window.localStorage.setItem(key, JSON.stringify(next));
    } catch {
      // The heights hold for this window.
    }
  };
  const gesture = useResizeGesture((keep) => {
    cancelLayoutFrame(frame.current);
    const current = drag.current;
    drag.current = null;
    if (!current || current.sizes === current.from) return;
    show(keep ? current.sizes : rendered.current);
    if (keep) commit(current.sizes);
  });
  const { cancel } = gesture;
  // biome-ignore lint/correctness/useExhaustiveDependencies: the parts a drag was sizing are no longer the ones shown
  useLayoutEffect(cancel, [cancel, key, shown]);
  const sashProps = (index: number) => ({
    'aria-valuenow': Math.round((sizes[index] / (sizes[index] + sizes[index + 1])) * 100),
    onKeyDown: (event: KeyboardEvent<HTMLElement>) => {
      const total = heightOf(partsOf(column.current));
      const steps: Record<string, number> = {
        ArrowUp: -HEIGHT_STEP,
        ArrowDown: HEIGHT_STEP,
        Home: -total,
        End: total,
      };
      const step = steps[event.key];
      if (!step) return;
      event.preventDefault();
      commit(resizeSideSplitSizes(sizes, index, step, total));
    },
    onPointerDown: (event: PointerEvent<HTMLElement>) => {
      if (event.button !== 0) return;
      gesture.begin(event);
      drag.current = { index, y: event.clientY, total: heightOf(partsOf(column.current)), from: sizes, sizes };
    },
    onPointerMove: (event: PointerEvent<HTMLElement>) => {
      const current = drag.current;
      if (!current || !event.currentTarget.hasPointerCapture(event.pointerId)) return;
      const next = resizeSideSplitSizes(current.from, current.index, event.clientY - current.y, current.total);
      if (next[index] === current.sizes[index]) return;
      current.sizes = next;
      scheduleLayoutFrame(frame.current, () => show(next));
    },
    ...gesture.handlers,
  });
  return { sizes, sashProps };
}

export type SideViewSashProps = ReturnType<ReturnType<typeof useSideViewSplit>['sashProps']>;

/** The line between two parts: dragged, or moved by the arrow keys, it gives one's height to the other. */
export function SideViewSash({ 'aria-valuenow': share, ...props }: SideViewSashProps) {
  return (
    // biome-ignore lint/a11y/useSemanticElements: a focusable, draggable resize handle, not a thematic break; <hr> brings its own border and margins.
    <div
      className="side-view-sash"
      role="separator"
      tabIndex={0}
      aria-orientation="horizontal"
      aria-label={t('Resize combined views')}
      aria-valuenow={share}
      aria-valuemin={0}
      aria-valuemax={100}
      {...props}
    />
  );
}
