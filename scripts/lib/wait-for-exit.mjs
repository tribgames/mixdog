// Resolves when no process has `pid`: one that was killed keeps it for a moment.
import { setTimeout as delay } from 'node:timers/promises';

export async function waitForExit(pid) {
  for (;;) {
    try {
      process.kill(pid, 0);
    } catch {
      return;
    }
    await delay(50);
  }
}
