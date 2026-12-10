import { useSyncExternalStore } from 'react';

const MESSAGE_TIME_KEY = 'mixdog.desktop.message-time.v1';
const CHANGE_EVENT = 'mixdog:message-time-changed';
let fallbackEnabled = true;

export function getShowMessageTime(): boolean {
  try {
    const stored = window.localStorage.getItem(MESSAGE_TIME_KEY);
    if (stored === 'on' || stored === 'off') fallbackEnabled = stored === 'on';
  } catch {
    // Desktop-local preferences degrade to the in-memory value.
  }
  return fallbackEnabled;
}

export function setShowMessageTime(enabled: boolean): boolean {
  fallbackEnabled = enabled;
  let persisted = false;
  try {
    window.localStorage.setItem(MESSAGE_TIME_KEY, enabled ? 'on' : 'off');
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

export function subscribeShowMessageTime(listener: () => void): () => void {
  if (typeof window === 'undefined') return () => {};
  const onChange = () => listener();
  window.addEventListener(CHANGE_EVENT, onChange);
  return () => window.removeEventListener(CHANGE_EVENT, onChange);
}

export function useShowMessageTime(): boolean {
  return useSyncExternalStore(subscribeShowMessageTime, getShowMessageTime, getShowMessageTime);
}
