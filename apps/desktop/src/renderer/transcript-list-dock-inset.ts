import { type MutableRefObject, type RefObject, useCallback, useLayoutEffect, useRef } from 'react';
import { roundToDevicePixel } from './transcript-list-geometry';

/** The viewport's own custom property for its inset: its scrollbar track,
 *  scroll-padding-bottom, clip-path, fade strip, and jump control stay clear
 *  of the composer dock (12-transcript.css, 15-composer.css, 22-markdown.css). */
export const TRANSCRIPT_DOCK_INSET = '--transcript-dock-inset';
/** The viewports 12-transcript.css runs on under a dock; any other has nothing covering it. */
const DOCKED_VIEWPORT = '.conversation > .transcript-shell > .transcript';
const DOCK_SIBLING = ':scope > .composer-region, :scope > .composer-tray, :scope > .conversation-deleted-notice';
/** The dock's slot for the strip above the composer, and the one whose strip eases shut (composer-island-layout.ts). */
const STRIP_SLOT = '.composer-island-slot';
const STRIP_CLOSING = '[data-strip]:is([data-presence="closing"], [data-presence="closed"])';

function quantizeDockPx(value: number): number {
  if (!Number.isFinite(value) || value <= 0) return 0;
  return roundToDevicePixel(value);
}

/** The height of a viewport's bottom the dock covers now, as the list last laid it out. */
export function transcriptDockInset(viewport: HTMLElement): number {
  return Number.parseFloat(viewport.style.getPropertyValue(TRANSCRIPT_DOCK_INSET)) || 0;
}

/** Legacy fallback: difference between viewport bottom and shell bottom when no
 *  direct `.composer-region` sibling is present. */
export function dockInset(viewport: { bottom: number }, shell: { bottom: number }): number {
  return Math.max(0, Math.round(viewport.bottom - shell.bottom));
}

/** Direct dock footprint covering the bottom of `viewport`: the `.composer-region`
 *  height plus any keyboard overhang (`viewport.bottom - conversation.bottom`),
 *  rounded to device pixels. Falls back to `viewport.bottom - shell.bottom`
 *  when the conversation has no `.composer-region` sibling. */
export function measureDockInset(viewport: HTMLElement, shell: HTMLElement): number {
  const conversation = shell.parentElement;
  const dock = conversation?.querySelector<HTMLElement>(DOCK_SIBLING) ?? null;
  if (dock && conversation) {
    const viewBox = viewport.getBoundingClientRect();
    const convBox = conversation.getBoundingClientRect();
    const dockBox = dock.getBoundingClientRect();
    if (convBox.width === 0 || convBox.height === 0) return -1;
    const keyboardOverhang = Math.max(0, viewBox.bottom - convBox.bottom);
    return quantizeDockPx(dockBox.height + keyboardOverhang);
  }
  const shellBox = shell.getBoundingClientRect();
  if (shellBox.width === 0 || shellBox.height === 0) return -1;
  return dockInset(viewport.getBoundingClientRect(), shellBox);
}

/** Whether `viewport`'s recorded `--transcript-dock-inset` agrees with its
 *  live dock footprint (or the viewport is not under a dock / has no size yet). */
export function dockInsetMatches(viewport: HTMLElement): boolean {
  const shell = viewport.parentElement;
  if (!shell || !viewport.matches(DOCKED_VIEWPORT)) return true;
  const expected = measureDockInset(viewport, shell);
  return expected < 0 || Math.abs(transcriptDockInset(viewport) - expected) < 1;
}

const insetLaidOut = new WeakMap<HTMLElement, Set<() => void>>();

/** Calls `listener` each time the list lays `viewport`'s inset out from the dock's height of that layout pass, after it
 *  has re-pinned its end or kept its anchor. */
export function onDockInsetLaidOut(viewport: HTMLElement, listener: () => void): () => void {
  let listeners = insetLaidOut.get(viewport);
  if (!listeners) {
    listeners = new Set();
    insetLaidOut.set(viewport, listeners);
  }
  listeners.add(listener);
  return () => listeners.delete(listener);
}

/** Keeps the tail above the composer dock directly by observing `.composer-region`
 *  (and the shell/viewport for keyboard overhang) in a single ResizeObserver. */
export function useDockInset({
  viewport,
  spacer,
  bottomInset,
  onChange,
  onInset,
}: {
  viewport: RefObject<HTMLDivElement | null>;
  spacer: RefObject<HTMLDivElement | null>;
  /** The inset reserved at the bottom of the transcript list. */
  bottomInset: MutableRefObject<number>;
  /** The inset changed in an observer pass: re-pin or restore anchor in the same frame. */
  onChange: () => void;
  /** Optional hook called whenever `bottomInset` updates (before `onChange`): by how much (below 0: it shrank), and how
   *  much of a shrink is the strip above the composer closing. */
  onInset?: (change: number, stripClosed: number) => void;
}): () => boolean {
  const watched = useRef<{ element: HTMLDivElement; dock: HTMLElement | null; stop(): void } | null>(null);
  const latest = useRef(onChange);
  latest.current = onChange;
  const latestOnInset = useRef(onInset);
  latestOnInset.current = onInset;
  const stripHeight = useRef(0);
  const docked = useCallback((): HTMLDivElement | null => {
    const element = viewport.current ?? spacer.current?.closest<HTMLDivElement>(DOCKED_VIEWPORT) ?? null;
    return element?.parentElement && element.matches(DOCKED_VIEWPORT) ? element : null;
  }, [viewport, spacer]);
  const sync = useCallback((): boolean => {
    const element = docked();
    const shell = element?.parentElement;
    if (!element || !shell) return false;
    const inset = measureDockInset(element, shell);
    // A pane laid out at no size (hidden) keeps the inset it had.
    if (inset < 0) return false;
    const slot = shell.parentElement?.querySelector<HTMLElement>(STRIP_SLOT);
    const strip = slot?.getBoundingClientRect().height ?? 0;
    const stripClosed = slot?.matches(STRIP_CLOSING) ? Math.max(0, stripHeight.current - strip) : 0;
    stripHeight.current = strip;
    const value = `${inset}px`;
    if (transcriptDockInset(element) !== inset) {
      element.style.setProperty(TRANSCRIPT_DOCK_INSET, value);
    }
    if ((Number.parseFloat(shell.style.getPropertyValue(TRANSCRIPT_DOCK_INSET)) || 0) !== inset) {
      shell.style.setProperty(TRANSCRIPT_DOCK_INSET, value);
    }
    if (inset === bottomInset.current) return false;
    const change = inset - bottomInset.current;
    bottomInset.current = inset;
    latestOnInset.current?.(change, stripClosed);
    return true;
  }, [bottomInset, docked]);
  const watch = () => {
    const element = docked();
    const shell = element?.parentElement;
    const dock = shell?.parentElement?.querySelector<HTMLElement>(DOCK_SIBLING) ?? null;
    if (!element || !shell) return;
    if (watched.current?.element === element && watched.current?.dock === dock) return;
    watched.current?.stop();
    const apply = () => {
      if (watched.current?.element !== element) return;
      if (sync()) latest.current();
      for (const listener of [...(insetLaidOut.get(element) ?? [])]) listener();
    };
    // Measure synchronously in layout effect so first paint already carries the dock inset,
    // and once more in a microtask after later sibling layout effects (composer textarea sizing).
    apply();
    queueMicrotask(apply);
    const observer = typeof ResizeObserver === 'function' ? new ResizeObserver(apply) : null;
    if (dock) observer?.observe(dock);
    observer?.observe(shell);
    observer?.observe(element);
    watched.current = { element, dock, stop: () => observer?.disconnect() };
  };
  useLayoutEffect(watch);
  useLayoutEffect(
    () => () => {
      watched.current?.stop();
      watched.current = null;
    },
    []
  );
  return sync;
}
