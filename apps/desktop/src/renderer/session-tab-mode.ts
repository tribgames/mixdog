import { useSyncExternalStore } from 'react';
import { isMobileRemoteSurface, subscribeMobileSurface } from './mobile-surface';

/** How a pane's header shows its conversations: every open one as a tab, or
 *  only the one it shows, which the next opened session replaces in place.
 *  Only the presentation and where an open lands change: the panes keep every
 *  tab they hold, so switching loses nothing. */
export type SessionTabMode = 'multiple' | 'single';

/** A main tab that shows no conversation and that nothing leads back to with a single tab (Studio has its rail
 *  entry): it stays open only while it is in front, and the close shortcut closes it. */
export function isSingleTabView(kind: string): boolean {
  return ['file', 'diff', 'pull-request', 'browser', 'terminal'].includes(kind);
}

const SESSION_TAB_MODE_KEY = 'mixdog.desktop.session-tab-mode.v1';
const CHANGE_EVENT = 'mixdog:session-tab-mode-changed';
const DEFAULT_MODE: SessionTabMode = 'single';
let fallbackMode: SessionTabMode = DEFAULT_MODE;

/** Unknown or missing stored values take the default. */
function normalizeSessionTabMode(value: unknown): SessionTabMode {
  return value === 'multiple' ? 'multiple' : DEFAULT_MODE;
}

/** The phone keeps its own header (one pill and a +) whatever the setting says. */
export function getSessionTabMode(): SessionTabMode {
  try {
    fallbackMode = normalizeSessionTabMode(window.localStorage.getItem(SESSION_TAB_MODE_KEY));
  } catch {
    // Desktop-local layout preferences degrade to the in-memory value.
  }
  return isMobileRemoteSurface() ? 'multiple' : fallbackMode;
}

export function setSessionTabMode(mode: SessionTabMode): boolean {
  fallbackMode = normalizeSessionTabMode(mode);
  let persisted = false;
  try {
    window.localStorage.setItem(SESSION_TAB_MODE_KEY, fallbackMode);
    persisted = true;
  } catch {
    // The current renderer still applies the in-memory preference.
  }
  try {
    window.dispatchEvent(new window.Event(CHANGE_EVENT));
  } catch {
    // Non-browser imports keep the in-memory preference only.
  }
  return persisted;
}

function subscribeSessionTabMode(listener: () => void): () => void {
  const onChange = () => listener();
  // Another window of the app changed the choice.
  const onStorage = (event: StorageEvent) => {
    if (event.key === SESSION_TAB_MODE_KEY || event.key === null) listener();
  };
  window.addEventListener(CHANGE_EVENT, onChange);
  window.addEventListener('storage', onStorage);
  const unsubscribeSurface = subscribeMobileSurface(onChange);
  return () => {
    window.removeEventListener(CHANGE_EVENT, onChange);
    window.removeEventListener('storage', onStorage);
    unsubscribeSurface();
  };
}

export function useSessionTabMode(): SessionTabMode {
  return useSyncExternalStore(subscribeSessionTabMode, getSessionTabMode, () => DEFAULT_MODE);
}
