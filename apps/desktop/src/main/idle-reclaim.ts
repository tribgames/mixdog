import type { BrowserWindow } from 'electron';

export const IDLE_RECLAIM_EVENT = 'mixdog:idle-reclaim';
const IDLE_RECLAIM_DELAY_MS = 5 * 60_000;
const IDLE_RECLAIM_POLL_MS = 30_000;

/** One reclaim. The user coming back, or the window closing, ends it. */
export interface IdleReclaimRun {
  /** Asks for the page release alone, which a reply streaming on screen had put off. */
  readonly again: boolean;
  /** Aborted when the quiet stretch this run belongs to is over, be it after the run's answer. */
  readonly signal: AbortSignal;
  /** For each step to ask first: whether the user is still away. */
  wanted(): boolean;
}

interface IdleReclaimHooks {
  isFocused(): boolean;
  /** One at a time. An answer of `false`, awaited: a reply streaming on screen put off the page release, and the polls of
   *  the same quiet stretch ask `again`. */
  reclaim(run: IdleReclaimRun): unknown;
  delayMs?: number;
  /** Milliseconds since the user last touched the machine's keyboard or mouse.
   *  Covers a window that stayed focused (or never blurred) while the user left. */
  systemIdleMs?(): number;
  pollMs?: number;
}

export interface IdleReclaim {
  onFocus(): void;
  onBlur(): void;
  dispose(): void;
}

export function createIdleReclaim(hooks: IdleReclaimHooks): IdleReclaim {
  const delayMs = hooks.delayMs ?? IDLE_RECLAIM_DELAY_MS;
  const pollMs = hooks.pollMs ?? IDLE_RECLAIM_POLL_MS;
  let timer: ReturnType<typeof setTimeout> | null = null;
  let poller: ReturnType<typeof setTimeout> | null = null;
  let released = false;
  let releasedAt = 0;
  let owed = false;
  let away = false;
  let running = false;
  let stretch = new AbortController();
  let disposed = false;

  // A destroyed or unreadable window counts as focused: the reclaim is an
  // optimization, and skipping it is always the safe answer.
  const focused = () => {
    try {
      return hooks.isFocused();
    } catch {
      return true;
    }
  };
  const idleFor = () => {
    try {
      return hooks.systemIdleMs?.() ?? 0;
    } catch {
      /* unreadable idle time counts as present */
      return 0;
    }
  };
  /** The window has gone unused for the full wait: unfocused for that long, or the machine untouched. */
  const quiet = () => (away && !focused()) || idleFor() >= delayMs;
  // Only input newer than the release ends its quiet stretch; a short idle
  // reading alone does not, or a release by the blur timer would be
  // repeated by the poll moments later.
  const touchedSinceRelease = () => released && idleFor() < Date.now() - releasedAt;
  const end = () => {
    owed = false;
    running = false;
    stretch.abort();
  };
  const cancel = () => {
    if (!timer) return;
    clearTimeout(timer);
    timer = null;
  };
  const run = (again: boolean) => {
    if (running) return;
    running = true;
    owed = false;
    if (!again) {
      released = true;
      releasedAt = Date.now();
    }
    const mine = new AbortController();
    stretch = mine;
    const settle = (putOff: boolean) => {
      if (mine.signal.aborted) return;
      running = false;
      owed = putOff;
    };
    const wanted = () => {
      if (!mine.signal.aborted && !quiet()) end();
      return !mine.signal.aborted;
    };
    void Promise.resolve(hooks.reclaim({ again, signal: mine.signal, wanted })).then(
      (done) => settle(done === false),
      () => settle(false)
    );
  };
  // Background turns deliberately do not gate or reset this: they kept the
  // idle clock from ever completing while nobody was at the PC. Only the user
  // (focus, input) ends a quiet stretch.
  const poll = () => {
    poller = null;
    if (disposed) return;
    if (touchedSinceRelease()) released = false;
    if (!released && idleFor() >= delayMs) run(false);
    else if (!quiet()) end();
    else if (owed) run(true);
    poller = setTimeout(poll, pollMs);
    poller.unref?.();
  };
  if (hooks.systemIdleMs) {
    poller = setTimeout(poll, pollMs);
    poller.unref?.();
  }
  const arm = () => {
    if (disposed || timer || focused()) return;
    away = false;
    const due = !released;
    timer = setTimeout(() => {
      timer = null;
      if (disposed || focused()) return;
      away = true;
      if (due && !released) run(false);
    }, delayMs);
    timer.unref?.();
  };

  return {
    onFocus() {
      // Touching the window refills what was dropped; the next background
      // stretch earns its own release.
      released = false;
      away = false;
      end();
      cancel();
    },
    onBlur() {
      // Input into a window that never lost the focus ends the stretch with no focus event.
      if (hooks.systemIdleMs && touchedSinceRelease()) {
        released = false;
        end();
      }
      arm();
    },
    dispose() {
      disposed = true;
      end();
      cancel();
      if (poller) clearTimeout(poller);
      poller = null;
    },
  };
}

type IdleReclaimWindow = Pick<BrowserWindow, 'on' | 'once' | 'isDestroyed' | 'isFocused'>;
type WindowIdleReclaimHooks = Pick<IdleReclaimHooks, 'reclaim' | 'delayMs' | 'systemIdleMs' | 'pollMs'>;

export function attachWindowIdleReclaim(window: IdleReclaimWindow, hooks: WindowIdleReclaimHooks): IdleReclaim {
  const controller = createIdleReclaim({
    ...hooks,
    isFocused: () => window.isDestroyed() || window.isFocused(),
  });
  window.on('focus', controller.onFocus);
  window.on('blur', controller.onBlur);
  window.once('closed', controller.dispose);
  return controller;
}

/** One controller per attached window, each retired with its window; `dispose` retires the rest at quit. */
export function createWindowIdleReclaims<W extends IdleReclaimWindow>(
  hooksFor: (window: W) => WindowIdleReclaimHooks
): { attach(window: W): IdleReclaim; dispose(): void } {
  const live = new Set<IdleReclaim>();
  return {
    attach(window) {
      const controller = attachWindowIdleReclaim(window, hooksFor(window));
      live.add(controller);
      window.once('closed', () => live.delete(controller));
      return controller;
    },
    dispose() {
      for (const controller of live) controller.dispose();
      live.clear();
    },
  };
}

/** The subset of Electron's WebContents this module drives. */
interface IdleReclaimTarget {
  isDestroyed(): boolean;
  executeJavaScript(code: string): Promise<unknown>;
}

/** Drops the renderer's recomputable caches, and returns once the page has let go of them: React unmounts what the event
 *  freed in a task of its own. Never use the debugger: CDP Memory.forciblyPurgeJavaScriptMemory
 *  simulates an OomIntervention and crashed the renderer with ACCESS_VIOLATION. */
export async function purgeRendererMemory(contents: IdleReclaimTarget): Promise<void> {
  if (contents.isDestroyed()) return;
  await contents
    .executeJavaScript(
      `window.dispatchEvent(new Event(${JSON.stringify(IDLE_RECLAIM_EVENT)}));new Promise((done) => setTimeout(done, 0, true))`
    )
    .catch(() => {
      /* the document is gone or mid-navigation */
    });
}
