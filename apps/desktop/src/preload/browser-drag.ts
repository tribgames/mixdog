import type { IpcRenderer } from 'electron';

import { BROWSER_DRAG_CHANNEL, type BrowserPageDrag } from '../shared/browser-drag';

/** Tells the host of drags in this document. A page shown natively takes every drag over it: what is dragged from the app
 *  or the system is the app's, and only the page knows that it is there. */
export function watchPageDrags(ipc: Pick<IpcRenderer, 'send'>): void {
  let own = false;
  const tell = (drag: BrowserPageDrag) => ipc.send(BROWSER_DRAG_CHANNEL, drag);
  const on = (types: string[], hear: (event: DragEvent) => void) => {
    for (const type of types)
      window.addEventListener(type, (event) => event.isTrusted && hear(event as DragEvent), { capture: true });
  };
  on(['dragstart'], () => {
    own = true;
    tell('own');
  });
  // One whose element left the document has no dragend, but no pointer event comes during a drag either.
  on(['dragend', 'pointermove', 'pointerdown', 'pagehide'], () => {
    if (own) tell('end');
    own = false;
  });
  on(['dragenter'], (event) => {
    if (!own && !event.relatedTarget) tell('over');
  });
}
