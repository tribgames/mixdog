// "Open in main tab" crosses two owners that never meet: the side browser pane
// (its own React root, owner of the page) asks, and the app shell (owner of the
// pane workspace) opens the main browser tab and folds the side panel.

import { AUTH_SETTINGS_MESSAGE, openAuthSettings } from './open-auth-settings-event';

export interface BrowserMainRequest {
  /** The conversation session whose side browser the page came from. */
  sessionId: string;
  url: string;
  title?: string;
}

/** What the browser in a window of its own asks of the main one, by `SeparateMessage`. */
const OPEN_IN_MAIN = 'browser-open-in-main';

type Listener = (request: BrowserMainRequest) => void;

const listeners = new Set<Listener>();

export function requestBrowserInMain(request: BrowserMainRequest): void {
  if (!request.sessionId || !request.url) return;
  const apart = window.mixdogDesktop?.separate?.self;
  if (apart) apart.tell({ name: OPEN_IN_MAIN, detail: request, raise: true });
  else for (const listener of listeners) listener(request);
}

export function onBrowserMainRequested(listener: Listener): () => void {
  listeners.add(listener);
  const stop = window.mixdogDesktop?.separate?.on((event) => {
    if (event.type !== 'message') return;
    if (event.message.name === OPEN_IN_MAIN) listener(event.message.detail as BrowserMainRequest);
    else if (event.message.name === AUTH_SETTINGS_MESSAGE) openAuthSettings();
  });
  return () => {
    listeners.delete(listener);
    stop?.();
  };
}
