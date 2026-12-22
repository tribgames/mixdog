const PROMPT_RAIL_KEY = 'mixdog.desktop.prompt-rail.v1';
const CHANGE_EVENT = 'mixdog:prompt-rail-changed';
let fallbackEnabled = true;

export function getPromptRail(): boolean {
  try {
    const stored = window.localStorage.getItem(PROMPT_RAIL_KEY);
    if (stored === 'on' || stored === 'off') fallbackEnabled = stored === 'on';
  } catch {
    // Desktop-local preferences degrade to the in-memory value.
  }
  return fallbackEnabled;
}

export function setPromptRail(enabled: boolean): boolean {
  fallbackEnabled = enabled;
  let persisted = false;
  try {
    window.localStorage.setItem(PROMPT_RAIL_KEY, enabled ? 'on' : 'off');
    persisted = true;
  } catch {
    // The current renderer still applies the in-memory preference.
  }
  window.dispatchEvent(new window.Event(CHANGE_EVENT));
  return persisted;
}

export function subscribePromptRail(listener: () => void): () => void {
  // Another window of the app changed the choice.
  const onStorage = (event: StorageEvent) => {
    if (event.key === PROMPT_RAIL_KEY) listener();
  };
  window.addEventListener(CHANGE_EVENT, listener);
  window.addEventListener('storage', onStorage);
  return () => {
    window.removeEventListener(CHANGE_EVENT, listener);
    window.removeEventListener('storage', onStorage);
  };
}
