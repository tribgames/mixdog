// A pane's own frame takes the wheel and keyboard, so zoom gestures in it never
// reach the panel's document; the main window's webContents still sees them.
import * as electron from 'electron';
import type { Input, WebContents, WebFrameMain } from 'electron';

import { DESKTOP_IPC } from '../../shared/contract';
import type { DesktopVisualizeEvent, VisualizeZoomInput } from '../../shared/visualize';
import { FILE_PREVIEW_SCHEME } from '../file-preview';

/** The zoom a keyboard event asks for: Ctrl/Cmd + = / + / − / _ / 0. */
export function visualizeZoomKey(
  input: Pick<Input, 'type' | 'key' | 'control' | 'meta' | 'alt'>
): VisualizeZoomInput | null {
  if (input.type !== 'keyDown' || !(input.control || input.meta) || input.alt) return null;
  if (input.key === '=' || input.key === '+') return 'in';
  if (input.key === '-' || input.key === '_') return 'out';
  if (input.key === '0') return 'reset';
  return null;
}

const watched = new WeakSet<WebContents>();

/** Whether `frame` lies in a pane's document viewer: the pane frame under
 *  `main` loads a `mixdog-media:` preview (a PDF or converted Office file),
 *  which Chromium's own viewer shows and zooms. */
function inDocumentViewer(frame: WebFrameMain, main: WebFrameMain): boolean {
  let pane = frame;
  while (pane.parent && pane.parent !== main) pane = pane.parent;
  return pane.url.startsWith(`${FILE_PREVIEW_SCHEME}://preview/`);
}

type Point = { x: number; y: number };

/** A screen point in the page's CSS px: relative to the content origin, then
 *  divided by the page zoom factor (a zoomed page draws `zoom` device px per
 *  CSS px). */
export function pagePoint(cursor: Point, origin: Point, zoom: number): Point {
  const factor = zoom > 0 ? zoom : 1;
  return { x: (cursor.x - origin.x) / factor, y: (cursor.y - origin.y) / factor };
}

/** The mouse pointer in contents' page coordinates. An input-event carries
 *  no position for a wheel, so it is read from the cursor and the window. */
function cursorInPage(contents: WebContents): Point | undefined {
  const window = electron.BrowserWindow.fromWebContents(contents);
  if (!window) return undefined;
  return pagePoint(electron.screen.getCursorScreenPoint(), window.getContentBounds(), contents.getZoomFactor());
}

/** Forwards the zoom gestures of `contents`' subframes once per webContents.
 *  Ctrl+wheel that the page did not take arrives as `zoom-changed` (carrying
 *  no position, so it goes out with where the pointer is, `pointerOf`);
 *  keys count only while a subframe holds focus (the panel's own document
 *  handles the rest itself, so nothing is applied twice), and never in a
 *  document viewer, which zooms itself. */
export function watchVisualizeZoomInput(
  contents: WebContents,
  pointerOf: (contents: WebContents) => Point | undefined = cursorInPage
): void {
  if (watched.has(contents)) return;
  watched.add(contents);
  const forward = (zoom: VisualizeZoomInput, point?: Point) => {
    if (contents.isDestroyed()) return;
    const event: DesktopVisualizeEvent = { sessionId: '', zoom, ...(point ? { point } : {}) };
    contents.send(DESKTOP_IPC.visualizeChanged, event);
  };
  contents.on('zoom-changed', (_event, direction) => forward(direction, pointerOf(contents)));
  contents.on('before-input-event', (event, input) => {
    const focused = contents.focusedFrame;
    if (!focused || focused === contents.mainFrame || inDocumentViewer(focused, contents.mainFrame)) return;
    const zoom = visualizeZoomKey(input);
    if (!zoom) return;
    // The frame must not also act on the key.
    event.preventDefault();
    forward(zoom);
  });
}
