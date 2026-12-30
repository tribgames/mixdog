import * as os from 'node:os';

interface PriorityWindow {
  isDestroyed(): boolean;
  isVisible(): boolean;
  isMinimized(): boolean;
  webContents: { getOSProcessId(): number };
}

type Priorities = Pick<typeof os, 'getPriority' | 'setPriority'>;

const { PRIORITY_ABOVE_NORMAL, PRIORITY_NORMAL } = os.constants.priority;

/** Puts the renderers of the windows on screen one step above ordinary programs; children of these processes
 *  and of main still start at normal on Windows. */
export function raiseVisibleWindows(windows: readonly PriorityWindow[], priorities: Priorities = os): void {
  const shown = new Set<number>();
  const hidden = new Set<number>();
  for (const window of windows) {
    if (window.isDestroyed()) continue;
    const pid = window.webContents.getOSProcessId();
    // 0 is a renderer that is gone, and would name this process.
    if (pid) (window.isVisible() && !window.isMinimized() ? shown : hidden).add(pid);
  }
  for (const pid of new Set([...shown, ...hidden])) {
    try {
      const current = priorities.getPriority(pid);
      if (shown.has(pid)) {
        if (current !== PRIORITY_ABOVE_NORMAL) priorities.setPriority(pid, PRIORITY_ABOVE_NORMAL);
      } else if (current === PRIORITY_ABOVE_NORMAL) {
        // A class Chromium lowered stays as it set it.
        priorities.setPriority(pid, PRIORITY_NORMAL);
      }
    } catch {
      // Refused, or the renderer ended meanwhile.
    }
  }
}

/** Windows only: raising needs a privilege elsewhere. */
export function raiseForegroundPriority(windows: () => readonly PriorityWindow[]): void {
  try {
    os.setPriority(0, PRIORITY_ABOVE_NORMAL);
  } catch (error) {
    console.warn('Mixdog desktop main could not raise its process priority:', error);
  }
  // Chromium sets a renderer's class on show, reload and replacement without telling anyone.
  setInterval(() => raiseVisibleWindows(windows()), 1_000).unref();
}
