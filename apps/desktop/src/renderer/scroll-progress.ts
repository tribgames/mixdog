// Scroll position as CSS numbers, driving every scroller's edge fades.
//
// The renderer uses no CSS scroll-driven animations (`scroll-timeline` /
// `animation-timeline`), on any layout:
//  - Electron 43 (Chromium 150) skips the post-layout scroll-snapshot step for
//    input-driven lifecycle updates, so a mouse-up over a text selection could
//    reach the selection commit with an animation timeline still dirty; its
//    forced style update then hit a renderer CHECK (crbug 394797260).
//  - Android WebView 153-156 freezes a touch fling after finger lift whenever
//    ANY scroll timeline is alive on the page (Chromium 572898003, fixed in
//    M157).
// The CSS reads these two registered numbers instead (font-faces.css): the
// scroller's `scrollTop`, and its scrollable distance (0 = the list cannot
// scroll).
import { type RefObject, useEffect } from 'react';

const TOP = '--mx-scroll-top';
const MAX = '--mx-scroll-max';
const writers = new WeakMap<HTMLElement, () => void>();

/** Mirrors `scroller`'s scroll position onto itself and onto `hosts` (a
 *  selector matched among the scroller's parent's descendants: sibling
 *  elements whose fades follow this scroller). One passive listener, one write
 *  per frame; returns the unbind. */
export function bindScrollProgress(scroller: HTMLElement, hosts?: string): () => void {
  const targets = [scroller, ...(hosts ? (scroller.parentElement?.querySelectorAll<HTMLElement>(hosts) ?? []) : [])];
  let frame = 0;
  let top = Number.NaN;
  let max = Number.NaN;
  const write = (): void => {
    const nextTop = scroller.scrollTop;
    const nextMax = Math.max(0, scroller.scrollHeight - scroller.clientHeight);
    if (nextTop === top && nextMax === max) return;
    top = nextTop;
    max = nextMax;
    for (const target of targets) {
      target.style.setProperty(TOP, String(top));
      target.style.setProperty(MAX, String(max));
    }
  };
  const onFrame = (): void => {
    frame = 0;
    write();
  };
  const schedule = (): void => {
    if (frame === 0) frame = requestAnimationFrame(onFrame);
  };
  // Content growing without a scroll event (rows arriving, a palette
  // filtering) changes the scrollable distance: watch the scroller and the
  // boxes it holds. The observer only schedules the frame's write: styles
  // written from inside its callback made the browser lay the frame out again
  // (and report an undelivered resize loop) on every row a reply grew by.
  const resize = new ResizeObserver(schedule);
  const watched = new Set<Element>();
  const watch = (): void => {
    for (const child of scroller.children) {
      if (watched.has(child)) continue;
      watched.add(child);
      resize.observe(child);
    }
  };
  // The document's own realm, like mobile-surface's marker observer.
  const children = new (scroller.ownerDocument.defaultView as Window & typeof globalThis).MutationObserver(
    (records) => {
      // Rows that left the list are released, not kept observed until unmount.
      for (const record of records) {
        for (const node of record.removedNodes) {
          if (!watched.delete(node as Element)) continue;
          resize.unobserve(node as Element);
        }
      }
      watch();
      schedule();
    }
  );
  scroller.addEventListener('scroll', schedule, { passive: true });
  resize.observe(scroller);
  children.observe(scroller, { childList: true });
  watch();
  write();
  writers.set(scroller, write);
  return () => {
    if (writers.get(scroller) === write) writers.delete(scroller);
    scroller.removeEventListener('scroll', schedule);
    resize.disconnect();
    children.disconnect();
    if (frame !== 0) cancelAnimationFrame(frame);
    for (const target of targets) {
      target.style.removeProperty(TOP);
      target.style.removeProperty(MAX);
    }
  };
}

/** Writes `scroller`'s scroll position now, when it is bound: a scroll written in a commit is otherwise mirrored in a
 *  later frame, and a view put up in between paints its edge fades for the position before. */
export function syncScrollProgress(scroller: HTMLElement): void {
  writers.get(scroller)?.();
}

/** Binds the scroller in `ref`. `remount` re-binds when the element behind
 *  the ref was replaced. */
export function useScrollProgress(ref: RefObject<HTMLElement | null>, hosts?: string, remount?: unknown): void {
  // biome-ignore lint/correctness/useExhaustiveDependencies: remount re-binds when the element behind the ref was replaced
  useEffect(() => {
    const scroller = ref.current;
    if (!scroller) return;
    return bindScrollProgress(scroller, hosts);
  }, [ref, hosts, remount]);
}
