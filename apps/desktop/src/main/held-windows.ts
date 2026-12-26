import type { BrowserWindow } from 'electron';

/** On Windows `maximize` and `restore` bring a hidden window up, too. */
const SHOWING = ['show', 'showInactive', 'focus', 'maximize', 'restore'] as const;

/** `Window` whose windows never come to the display, whichever code makes or shows them. One that is not made hidden shows
 *  before anything can hold it. */
export function heldWindows(Window: typeof BrowserWindow): typeof BrowserWindow {
  return new Proxy(Window, {
    construct(made, [options]: [Electron.BrowserWindowConstructorOptions?]) {
      const window = new made({ ...options, show: false });
      for (const name of SHOWING) window[name] = () => {};
      return window;
    },
  });
}
