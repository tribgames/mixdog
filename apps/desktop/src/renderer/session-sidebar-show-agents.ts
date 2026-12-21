const SHOW_AGENTS_KEY = 'mixdog:session-sidebar-show-agents';

/** Whether the session lists include agent sessions (persisted; Lead sessions
 *  only by default). */
export function readShowAgents(): boolean {
  try {
    return window.localStorage.getItem(SHOW_AGENTS_KEY) === 'true';
  } catch {
    return false;
  }
}

export function writeShowAgents(value: boolean): void {
  try {
    window.localStorage.setItem(SHOW_AGENTS_KEY, String(value));
  } catch {
    /* The current view still changes when persistence is unavailable. */
  }
}
