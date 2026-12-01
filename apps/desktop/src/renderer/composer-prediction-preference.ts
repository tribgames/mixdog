const STORAGE_KEY = 'mixdog.desktop.composer-predictions.v1';
const CHANGE_EVENT = 'mixdog:composer-predictions-changed';
let fallbackEnabled = false;
let memoryOnly = false;

/** Per-device opt-in: only this renderer decides to spend a request on a suggestion. */
export function getComposerPredictions(): boolean {
  if (memoryOnly) return fallbackEnabled;
  try {
    fallbackEnabled = window.localStorage.getItem(STORAGE_KEY) === 'on';
  } catch {
    // A storage-less renderer can still use its in-memory choice.
  }
  return fallbackEnabled;
}

export function setComposerPredictions(enabled: boolean): boolean {
  fallbackEnabled = enabled;
  let persisted = false;
  try {
    window.localStorage.setItem(STORAGE_KEY, enabled ? 'on' : 'off');
    memoryOnly = false;
    persisted = true;
  } catch {
    // Apply the choice in this renderer even if it cannot survive a restart.
    memoryOnly = true;
  }
  window.dispatchEvent(new window.Event(CHANGE_EVENT));
  return persisted;
}

export function subscribeComposerPredictions(listener: () => void): () => void {
  const target = window;
  const storageChanged = (event: StorageEvent) => {
    if (event.key === STORAGE_KEY || event.key === null) {
      memoryOnly = false;
      listener();
    }
  };
  target.addEventListener(CHANGE_EVENT, listener);
  target.addEventListener('storage', storageChanged);
  return () => {
    target.removeEventListener(CHANGE_EVENT, listener);
    target.removeEventListener('storage', storageChanged);
  };
}
