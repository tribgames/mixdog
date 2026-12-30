import { useCallback, useEffect, useLayoutEffect, useReducer, useRef, useState, type CSSProperties } from 'react';
import { flushSync } from 'react-dom';

import type { VisualizeZoomInput } from '../shared/visualize';
import { naturalSize } from './fitted-picture';
import { postToPage, visualizeFeedbackPageMessage } from '../shared/visualize-feedback';
import { watchTouchZoom } from './touch-zoom';
import {
  PREVIEW_ZOOM_PRESETS,
  PREVIEW_ZOOM_RANGE,
  anchoredScroll,
  clampZoom,
  clickZoomTarget,
  pictureZoomLimits,
  stepSnapped,
  tallPicture,
  wheelZoomScale,
  type ZoomRange,
} from './zoom-range';
import { dispatchZoomAt, dispatchZoomKey, registerZoomTarget, type ZoomPoint } from './zoom-target';

/** 1x is the fit itself (the pill's lead entry), never a second entry. */
export const VISUALIZE_ZOOM_PRESETS = PREVIEW_ZOOM_PRESETS.filter((preset) => preset !== 1);

/** A zoom gesture seen inside a pane frame (see `VisualizeZoomInput`): the
 *  wheel comes with its `point` in the window, a key without one. */
export function emitVisualizeZoomInput(input: VisualizeZoomInput, point?: ZoomPoint): void {
  if (point) dispatchZoomAt(input, point);
  else dispatchZoomKey(input);
}

/** Whether a pane of `kind` is rendered in Chromium's own document viewer: a
 *  PDF or Office pane not drawn as page images. It zooms itself and renders
 *  sharp at its zoom, so the panel's zoom never scales it (a scaled frame
 *  stretches the viewer's bitmap). */
export function visualizeViewerFrame(kind: string, asPageImages: boolean): boolean {
  return !asPageImages && (kind === 'pdf' || kind === 'document');
}

/** Where a point in `frame`'s own document lands in this window (the panel
 *  may draw the frame scaled, by its zoom). */
export function framePointInWindow(frame: HTMLIFrameElement, point: ZoomPoint): ZoomPoint {
  const box = frame.getBoundingClientRect();
  const scaleX = frame.clientWidth > 0 ? box.width / frame.clientWidth : 1;
  const scaleY = frame.clientHeight > 0 ? box.height / frame.clientHeight : 1;
  return { x: box.left + point.x * scaleX, y: box.top + point.y * scaleY };
}

export function visualizeZoomStyle(scale: number, kind: string): CSSProperties | undefined {
  if (scale === 1) return undefined;
  if (kind === 'image') {
    // The height is the style sheet's: a tall picture takes its own.
    return {
      width: `${scale * 100}%`,
      margin: 'auto',
      '--visualize-zoom': scale,
    } as CSSProperties;
  }
  // Zoomed in, the page keeps the pane's layout width (a page that fits itself to its width would otherwise shrink back) and only magnifies: the pane scrolls sideways, the page itself up and down.
  if (scale > 1) return { width: '100%', height: `${100 / scale}%`, transform: `scale(${scale})` };
  // Chromium counts a flex item's untransformed 1/scale box as scrollable overflow; out of flow, only the scaled box sets the scroll range.
  return {
    position: 'absolute',
    top: 0,
    left: 0,
    width: `${100 / scale}%`,
    height: `${100 / scale}%`,
    transform: `scale(${scale})`,
  };
}

interface ScrollAnchor {
  content: HTMLElement;
  px: number;
  py: number;
  left: number;
  top: number;
  ratio: number;
  from: number;
  to: number;
  /** The document the pane shows and where it stood before the resize (a
   *  resize that grows the view clamps it at the end of the page). */
  place: DocumentPlace | null;
}

type DocumentPlace = { frame: HTMLIFrameElement; x: number; y: number } | { pages: HTMLElement; y: number };

/** Each page frame's document scroll, as its page reported it at the view
 *  height it has now, or as the zoom last put it. */
const pageScrolls = new WeakMap<Window, { x: number; y: number }>();

/** Takes a page's scroll report, unless it was read at another view height
 *  (before a zoom step that came after it). */
function notePageScroll(panel: HTMLElement, event: MessageEvent): void {
  const message = visualizeFeedbackPageMessage(event.data);
  if (message?.type !== 'scrolled' || !event.source) return;
  for (const frame of panel.querySelectorAll('iframe')) {
    const view = frame.contentWindow;
    if (view !== event.source) continue;
    if (Math.abs(message.height - frame.clientHeight) <= 1) pageScrolls.set(view, { x: message.x, y: message.y });
    return;
  }
}

/** The document a pane shows (its page frame, or a remote document's page list) and its place now. */
function paneDocumentPlace(content: HTMLElement): DocumentPlace | null {
  const frame = content.querySelector<HTMLIFrameElement>('.visualize-zoom-layer iframe');
  if (frame) {
    const known = frame.contentWindow ? pageScrolls.get(frame.contentWindow) : undefined;
    return { frame, x: known?.x ?? 0, y: known?.y ?? 0 };
  }
  const pages = content.querySelector<HTMLElement>('.visualize-zoom-layer .visualize-document-pages');
  return pages ? { pages, y: pages.scrollTop } : null;
}

/** Puts the document `dy` of its own px from where it stood before the resize. */
function placePaneDocument(place: DocumentPlace, dy: number): void {
  const y = place.y + dy;
  if ('pages' in place) {
    place.pages.scrollTop = y;
    return;
  }
  postToPage(place.frame, { type: 'scroll-to', x: place.x, y });
  if (place.frame.contentWindow) pageScrolls.set(place.frame.contentWindow, { x: place.x, y });
}

/** The zoom each tab is at, shown or kept, by its scope key; one at 1 has none. */
const leftScales = new Map<string, number>();
function leaveScale(key: string, scale: number): void {
  if (scale === 1) leftScales.delete(key);
  else leftScales.set(key, scale);
}

export const visualizeZoomKey = (sessionId: string, tabId: string): string => `${sessionId}\0${tabId}`;

export const visualizeZoomLeft = (sessionId: string, tabId: string): number =>
  leftScales.get(visualizeZoomKey(sessionId, tabId)) ?? 1;

/** The zoom of a session's closed tabs is forgotten. */
export function pruneVisualizeZoom(sessionId: string, tabs: readonly { id: string }[]): void {
  const open = new Set(tabs.map(({ id }) => visualizeZoomKey(sessionId, id)));
  for (const key of [...leftScales.keys()])
    if (key.startsWith(visualizeZoomKey(sessionId, '')) && !open.has(key)) leftScales.delete(key);
}

/** How far the zoom goes now, and whether what it zooms opened at the pane's width. */
interface ZoomReach {
  range: ZoomRange;
  byWidth: boolean;
}

const SHOWN_PICTURES =
  '[data-visualize-body] > .visualize-pane-cell:not([data-unseen]) > .visualize-pane-content > .visualize-zoom-layer > img';

/** The reach of `panel` as its shown pictures are laid out. `scale` is always in it: a kept zoom stands, though its pane or
 *  its picture has another size by now. */
function zoomReach(panel: HTMLElement | null, scale: number): ZoomReach {
  let { min, max } = PREVIEW_ZOOM_RANGE;
  let byWidth = false;
  for (const [index, image] of [...(panel?.querySelectorAll<HTMLImageElement>(SHOWN_PICTURES) ?? [])].entries()) {
    const natural = naturalSize(image);
    const pane = image.closest<HTMLElement>('.visualize-pane-content');
    if (!pane) continue;
    const limits = pictureZoomLimits({ width: pane.clientWidth, height: pane.clientHeight }, natural);
    min = Math.min(min, limits.min);
    max = Math.max(max, limits.max);
    byWidth = tallPicture(natural) && (index === 0 || byWidth);
  }
  return { range: { ...PREVIEW_ZOOM_RANGE, min: Math.min(min, scale), max: Math.max(max, scale) }, byWidth };
}

export function useVisualizeZoom({
  panel,
  scopeKey,
  enabled,
  initial,
}: {
  panel: HTMLElement | null;
  /** Another key (session, tab) starts where it was left. */
  scopeKey: string;
  enabled: boolean;
  /** What the panel starts with, its tab perhaps not there yet. */
  initial?: { key: string; scale: number };
}) {
  useState(() => initial && leaveScale(initial.key, initial.scale));
  const [, redraw] = useReducer((count: number) => count + 1, 0);
  const scale = leftScales.get(scopeKey) ?? 1;
  const live = useRef({ scale, scopeKey });
  live.current = { scale, scopeKey };
  const anchors = useRef<ScrollAnchor[]>([]);
  const reach = useCallback(() => zoomReach(panel, live.current.scale), [panel]);

  /** Sets the scale keeping the content point under `at` (window CSS px; the
   *  centre of each pane when omitted) fixed. Synchronous, so a burst of wheel
   *  events chains from the scale the previous one produced. */
  const setScale = useCallback(
    (value: number, at?: ZoomPoint) => {
      const next = clampZoom(value, reach().range);
      const ratio = next / live.current.scale;
      anchors.current =
        panel && Math.abs(ratio - 1) > 1e-9
          ? // A kept tab has a zoom of its own.
            [...panel.querySelectorAll<HTMLElement>('[data-visualize-body] .visualize-pane-content')].map((content) => {
              const box = content.getBoundingClientRect();
              const within = (offset: number, size: number) => Math.min(size, Math.max(0, offset));
              // A pane behind the one shown alone is not where the pointer is.
              const by = content.closest('[data-unseen]') ? undefined : at;
              return {
                content,
                px: within(by ? by.x - box.left - content.clientLeft : content.clientWidth / 2, content.clientWidth),
                py: within(by ? by.y - box.top - content.clientTop : content.clientHeight / 2, content.clientHeight),
                left: content.scrollLeft,
                top: content.scrollTop,
                ratio,
                from: live.current.scale,
                to: next,
                place: live.current.scale >= 1 && next >= 1 ? paneDocumentPlace(content) : null,
              };
            })
          : [];
      live.current = { ...live.current, scale: next };
      leaveScale(live.current.scopeKey, next);
      flushSync(redraw);
    },
    [panel, reach]
  );

  const exact = useRef(1);
  /** Multiplies the scale by a pinch step's `ratio` about `at`. */
  const pinchBy = useCallback(
    (ratio: number, at?: ZoomPoint) => {
      const { range } = reach();
      const from = clampZoom(exact.current, range) === live.current.scale ? exact.current : live.current.scale;
      const next = Math.min(range.max, Math.max(range.min, from * ratio));
      setScale(next, at);
      exact.current = next;
    },
    [setScale, reach]
  );

  // Once the new scale has laid out, put the anchored point back under the pointer.
  // biome-ignore lint/correctness/useExhaustiveDependencies: the scale is the trigger; the anchors ride in a ref
  useLayoutEffect(() => {
    for (const { content, px, py, left, top, ratio, from, to, place } of anchors.current) {
      content.scrollLeft = anchoredScroll(left, px, ratio);
      content.scrollTop = anchoredScroll(top, py, ratio);
      // At 1x and above a page or document scrolls itself up and down, at an unchanged layout width.
      if (place) placePaneDocument(place, py / from - py / to);
    }
    anchors.current = [];
  }, [scale]);

  useEffect(() => {
    if (!panel) return undefined;
    const onMessage = (event: MessageEvent) => notePageScroll(panel, event);
    window.addEventListener('message', onMessage);
    return () => window.removeEventListener('message', onMessage);
  }, [panel]);

  useEffect(() => {
    if (!panel || !enabled) return undefined;
    return watchPanelZoom(panel, { scale: () => live.current.scale, reach, setScale, pinchBy });
  }, [panel, enabled, reach, setScale, pinchBy]);

  return { scale, setScale, pinchBy, reach };
}

/** `reach` as the zoom pill shows it: read again as the panel draws anew and as a picture in it loads. */
export function useZoomReach(panel: HTMLElement | null, reach: () => ZoomReach): ZoomReach {
  const [shown, setShown] = useState(reach);
  const refresh = useCallback(
    () =>
      setShown((current) => {
        const next = reach();
        const same =
          next.byWidth === current.byWidth &&
          next.range.min === current.range.min &&
          next.range.max === current.range.max;
        return same ? current : next;
      }),
    [reach]
  );
  useLayoutEffect(refresh);
  useEffect(() => {
    panel?.addEventListener('load', refresh, true);
    return () => panel?.removeEventListener('load', refresh, true);
  }, [panel, refresh]);
  return shown;
}

/** Routes the panel's zoom input (commands, Ctrl+wheel, pinch) to the zoom;
 *  returns the teardown. */
function watchPanelZoom(
  panel: HTMLElement,
  zoom: {
    scale(): number;
    reach(): ZoomReach;
    setScale(value: number, at?: ZoomPoint): void;
    pinchBy(ratio: number, at?: ZoomPoint): void;
  }
): () => void {
  const { setScale, pinchBy } = zoom;
  let over = false;
  const unregister = registerZoomTarget({
    element: panel,
    enabled: () => true,
    hovered: () => over || panel.matches(':hover'),
    command(input, point, wheel, pinch) {
      if (input === 'reset') setScale(1, point);
      else if (pinch) pinchBy(pinch, point);
      else if (wheel) setScale(wheelZoomScale(zoom.scale(), wheel.deltaY, wheel.deltaMode, panel.clientHeight), point);
      else setScale(stepSnapped(zoom.scale(), input === 'in' ? 1 : -1, zoom.reach().range), point);
    },
  });
  const onWheel = (event: WheelEvent) => {
    if (!event.ctrlKey) return;
    event.preventDefault();
    setScale(wheelZoomScale(zoom.scale(), event.deltaY, event.deltaMode, panel.clientHeight), {
      x: event.clientX,
      y: event.clientY,
    });
  };
  // A non-passive wheel listener makes Chromium hold every wheel over the element, frames included, until this main thread answers; it is attached only over the panel's own content.
  let listening = false;
  const listen = (wanted: boolean) => {
    if (wanted === listening) return;
    listening = wanted;
    if (wanted) panel.addEventListener('wheel', onWheel, { passive: false });
    else panel.removeEventListener('wheel', onWheel);
  };
  const onOver = (event: Event) => listen((event.target as Node | null)?.nodeName !== 'IFRAME');
  const enter = () => {
    over = true;
  };
  const leave = () => {
    over = false;
  };
  // A pinch over the panel itself (a remote document's pages, an inline
  // render); an image pane takes its own touches (VisualizePane), and one
  // inside a pane frame arrives through dispatchZoomAt instead.
  const unpinch = watchTouchZoom(panel, { pinch: pinchBy });
  listen(true);
  panel.addEventListener('pointerover', onOver);
  panel.addEventListener('pointerenter', enter);
  panel.addEventListener('pointerleave', leave);
  return () => {
    unregister();
    unpinch();
    panel.removeEventListener('wheel', onWheel);
    panel.removeEventListener('pointerover', onOver);
    panel.removeEventListener('pointerenter', enter);
    panel.removeEventListener('pointerleave', leave);
  };
}

/** Claims the zoom gestures made over a document viewer pane (`content`):
 *  Chromium's viewer zooms itself, so a wheel over it never scales the
 *  neighbouring panes, and a key with no focused zoom target, the pointer
 *  over it, does not fall through to the window's UI scale. */
export function useViewerZoomOwner(content: HTMLElement | null, enabled: boolean): void {
  useEffect(() => {
    if (!content || !enabled) return undefined;
    // Each element the pointer enters in this document (a pane frame stands
    // for its inside) says whether it is over the viewer, so a pointer that
    // left the window from inside the frame is set right where it comes back.
    let over = false;
    const enter = (event: Event) => {
      over = content.contains(event.target as Node | null);
    };
    const leave = () => {
      over = false;
    };
    const unregister = registerZoomTarget({
      element: content,
      enabled: () => true,
      hovered: () => over,
      command() {},
    });
    document.addEventListener('pointerover', enter, true);
    content.addEventListener('pointerleave', leave);
    return () => {
      unregister();
      document.removeEventListener('pointerover', enter, true);
      content.removeEventListener('pointerleave', leave);
    };
  }, [content, enabled]);
}

/** Marks a picture pane (`content`) while there is something to move in it, and tells the Comment layer how large the
 *  picture is drawn then, for it to cover all of it. */
export function useImagePaneExtent(content: HTMLElement | null, enabled: boolean): void {
  useEffect(() => {
    const layer = content?.querySelector<HTMLElement>(':scope > .visualize-zoom-layer');
    if (!content || !layer || !enabled) return undefined;
    const set = (box: { width: number; height: number } | null) => {
      content.toggleAttribute('data-pannable', box !== null);
      for (const side of ['width', 'height'] as const) {
        if (box) content.style.setProperty(`--visualize-picture-${side}`, `${box[side]}px`);
        else content.style.removeProperty(`--visualize-picture-${side}`);
      }
    };
    const observer = new ResizeObserver(() => {
      const box = layer.getBoundingClientRect();
      const larger = box.width > content.clientWidth + 1 || box.height > content.clientHeight + 1;
      set(larger ? box : null);
    });
    observer.observe(content);
    observer.observe(layer);
    return () => {
      observer.disconnect();
      set(null);
    };
  }, [content, enabled]);
}

export function useImagePaneTouch(
  content: HTMLElement | null,
  enabled: boolean,
  zoom: Pick<ReturnType<typeof useVisualizeZoom>, 'scale' | 'setScale' | 'pinchBy'>
): void {
  const latest = useRef(zoom);
  latest.current = zoom;
  useEffect(() => {
    if (!content || !enabled) return undefined;
    return watchTouchZoom(content, {
      pinch: (ratio, at) => latest.current.pinchBy(ratio, at),
      pan: (dx, dy) => {
        content.scrollLeft -= dx;
        content.scrollTop -= dy;
      },
      doubleTap: (at) => {
        const { scale, setScale } = latest.current;
        const image = content.querySelector('img');
        const natural = image ? naturalSize(image).width : 0;
        if (scale !== 1 || !image || !natural) {
          setScale(1, at);
          return;
        }
        // Drawn CSS px per natural image px, at fit.
        const fit = image.getBoundingClientRect().width / natural;
        const target = clickZoomTarget(true, fit);
        if (target.mode === 'fixed' && fit > 0) setScale(target.scale / fit, at);
      },
    });
  }, [content, enabled]);
}
