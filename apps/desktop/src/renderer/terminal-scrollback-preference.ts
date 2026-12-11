// "Scrollback" (Settings → General → Terminal): lines of output each terminal
// tab keeps to scroll back through. Stored on this device and applied to open
// terminals at once.
export const TERMINAL_SCROLLBACK_CHOICES = [1_000, 5_000, 10_000, 50_000, 100_000] as const;
export const DEFAULT_TERMINAL_SCROLLBACK = 10_000;

const SCROLLBACK_KEY = 'mixdog.desktop.terminal-scrollback.v1';
const CHANGE_EVENT = 'mixdog:terminal-scrollback-changed';

const isChoice = (value: number): boolean => (TERMINAL_SCROLLBACK_CHOICES as readonly number[]).includes(value);

export function getTerminalScrollback(): number {
  try {
    const stored = Number(window.localStorage.getItem(SCROLLBACK_KEY));
    if (isChoice(stored)) return stored;
  } catch {
    // Without storage the default applies.
  }
  return DEFAULT_TERMINAL_SCROLLBACK;
}

/** False when the choice could not be stored; the previous value then stays. */
export function setTerminalScrollback(lines: number): boolean {
  if (!isChoice(lines)) return false;
  try {
    window.localStorage.setItem(SCROLLBACK_KEY, String(lines));
  } catch {
    return false;
  }
  window.dispatchEvent(new window.Event(CHANGE_EVENT));
  return true;
}

export function subscribeTerminalScrollback(listener: () => void): () => void {
  // Another window of the app changed the choice.
  const onStorage = (event: StorageEvent) => {
    if (event.key === SCROLLBACK_KEY || event.key === null) listener();
  };
  window.addEventListener(CHANGE_EVENT, listener);
  window.addEventListener('storage', onStorage);
  return () => {
    window.removeEventListener(CHANGE_EVENT, listener);
    window.removeEventListener('storage', onStorage);
  };
}
