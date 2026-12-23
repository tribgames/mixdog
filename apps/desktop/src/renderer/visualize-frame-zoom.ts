// A remote page runs in an opaque-origin frame (page-fetch-bridge.ts), as a moving picture does (VisualizeInline.tsx): the
// zoom gestures made in it come as the messages of the script in it (frame-zoom-script.ts).
import { FRAME_ZOOM_REQUEST, frameZoomBridgeScript } from '../shared/frame-zoom-script';
import { withHeadScript } from '../shared/sandbox-storage-shim';
import { pinchGeometry } from './touch-zoom';
import { framePointInWindow } from './visualize-zoom';
import { dispatchZoomAt, dispatchZoomKey, type ZoomKey, type ZoomPoint } from './zoom-target';

/** `html` with the bridge in its head. */
export function withFrameZoomBridge(html: string): string {
  return withHeadScript(html, frameZoomBridgeScript());
}

const finite = (value: unknown): value is number => typeof value === 'number' && Number.isFinite(value);
const isZoomKey = (value: unknown): value is ZoomKey => value === 'in' || value === 'out' || value === 'reset';

/** The spread and midpoint of the two fingers a message gives as `keys`; null when it gives no such places. */
function fingersOf(
  data: Record<string, unknown>,
  keys: readonly [string, string, string, string],
  toWindow: Parameters<typeof pinchGeometry>[0] = (point) => point
): ReturnType<typeof pinchGeometry> | null {
  const places = keys.map((key) => data[key]);
  if (!places.every(finite)) return null;
  const [x1, y1, x2, y2] = places;
  const fingers = pinchGeometry(toWindow, { clientX: x1, clientY: y1 }, { clientX: x2, clientY: y2 });
  return fingers.spread > 0 ? fingers : null;
}

/** Applies `frame`'s relayed zoom gestures. A wheel's place is in the frame's
 *  own pixels; the panel may draw the frame scaled (its zoom), so the place is
 *  mapped through the frame's drawn size. Returns the cleanup. */
export function serveFrameZoom(frame: HTMLIFrameElement): () => void {
  /** The pinch in progress: the fingers' last spread on the screen, and which place of the window the screen's `middle` is,
   *  `scale` window px a screen px. A frame in a process of its own places its touches by a drawn size some frames old, so
   *  once the pinch has zoomed the panel only the screen's places hold. */
  let pinch: { spread: number; middle: ZoomPoint; at: ZoomPoint; scale: number } | null = null;
  const onPinch = (data: Record<string, unknown>): void => {
    const screen = fingersOf(data, ['sx1', 'sy1', 'sx2', 'sy2']);
    if (data.pinch === 'start' || !pinch) {
      const shown = fingersOf(data, ['x1', 'y1', 'x2', 'y2'], (point) => framePointInWindow(frame, point));
      pinch =
        screen && shown
          ? { spread: screen.spread, middle: screen.at, at: shown.at, scale: shown.spread / screen.spread }
          : null;
      return;
    }
    if (!screen) return;
    const ratio = screen.spread / pinch.spread;
    // Slower than a step (touch-zoom.ts): it waits for the next ones and adds up.
    if (Math.abs(ratio - 1) <= 0.002) return;
    pinch.spread = screen.spread;
    // A step is a bounded factor: a page cannot zoom by more per message.
    if (ratio <= 0.5 || ratio >= 2) return;
    const { middle, at, scale } = pinch;
    const place = { x: at.x + (screen.at.x - middle.x) * scale, y: at.y + (screen.at.y - middle.y) * scale };
    dispatchZoomAt(ratio > 1 ? 'in' : 'out', place, undefined, ratio);
  };
  const onMessage = (event: MessageEvent): void => {
    const target = frame.contentWindow;
    if (!target || event.source !== target) return;
    const data = event.data as Record<string, unknown> | null;
    if (!data || typeof data !== 'object' || data.type !== FRAME_ZOOM_REQUEST || !isZoomKey(data.zoom)) return;
    if (data.pinch === 'start' || data.pinch === 'move') {
      onPinch(data);
      return;
    }
    if (!finite(data.x) || !finite(data.y)) {
      dispatchZoomKey(data.zoom);
      return;
    }
    const wheel =
      finite(data.deltaY) && finite(data.deltaMode) ? { deltaY: data.deltaY, deltaMode: data.deltaMode } : undefined;
    dispatchZoomAt(data.zoom, framePointInWindow(frame, { x: data.x, y: data.y }), wheel);
  };
  window.addEventListener('message', onMessage);
  return () => window.removeEventListener('message', onMessage);
}
