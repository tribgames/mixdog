import type { App, BrowserWindow } from 'electron';

/** On Windows `maximize` and `restore` bring a hidden window up, too. */
const SHOWING = ['show', 'showInactive', 'focus', 'maximize', 'restore'] as const;

/** Keeps every window of this run off the display, whichever code opens it: the main one, Settings, a conversation's own. */
export function holdWindowsHidden(app: Pick<App, 'on'>): void {
  app.on('browser-window-created', (_event, window: BrowserWindow) => {
    for (const name of SHOWING) window[name] = () => {};
  });
}
