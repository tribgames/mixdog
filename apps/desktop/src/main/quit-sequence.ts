import { IN_TREE_DAEMON_STOP_GRACE_MS } from '../shared/core-src/standalone/daemon-stop-budget.mjs';
import { flushEditorBackups } from './editor-backup-flush';

/** A healthy daemon shutdown (PostgreSQL stop included) measures ~0.6 s. The daemon arms its forced PostgreSQL stop at
 *  this constant less the stop's signal margin (`daemon-stop-budget.mjs` PG_FORCED_STOP_AT_MS, mirrored by the core's
 *  `PG_FORCED_STOP_AT`); its release backstop is due only once every release step has had its own budget (`release_bound`). */
export const DESKTOP_DAEMON_STOP_TIMEOUT_MS = IN_TREE_DAEMON_STOP_GRACE_MS;

/** What a quit's stop of its core came to: the request (see `CoreStopRequest`), whether the core had exited when the wait
 *  ended, and the times. Written to the desktop diagnostics as `desktop-daemon-stop`, the line 1.4.5 wrote. */
export interface CoreStopOutcome {
  request: 'none' | 'not-ours' | 'sent' | 'refused' | 'unanswered';
  error: string | null;
  /** How long the request took to be answered. */
  requestMs: number;
  /** The core's process had ended when the wait did (or there was none to wait for). */
  exited: boolean;
  /** From the quit's stop beginning to the core's exit or the wait giving up. */
  elapsedMs: number;
  timeoutMs: number;
}

export interface CoreStopQuitOptions {
  request(timeoutMs: number): Promise<{ request: CoreStopOutcome['request']; error: string | null; elapsedMs: number }>;
  /** Resolves true once the core has exited, false after `remainingMs`. */
  exit(remainingMs: number): Promise<boolean>;
  record(outcome: CoreStopOutcome): void | Promise<void>;
  timeoutMs?: number;
  now?(): number;
}

/** The core's end at a quit, as 1.4.5's `stopInTreeDaemon` did it: ask it to stop with its running work aborted, wait for
 *  its own exit within `timeoutMs` (the request counts against it), and record what happened. The app exits after this;
 *  a core that did not leave in time is ended by the caller (`forceEndCore`). */
export async function stopCoreForQuit(options: CoreStopQuitOptions): Promise<CoreStopOutcome> {
  const timeoutMs = options.timeoutMs ?? DESKTOP_DAEMON_STOP_TIMEOUT_MS;
  const now = options.now ?? Date.now;
  const began = now();
  const asked = await options.request(timeoutMs);
  const exited = await options.exit(Math.max(0, timeoutMs - (now() - began)));
  const outcome: CoreStopOutcome = {
    request: asked.request,
    error: asked.error,
    requestMs: asked.elapsedMs,
    exited,
    elapsedMs: now() - began,
    timeoutMs,
  };
  await options.record(outcome);
  return outcome;
}

export interface QuitWindow {
  isDestroyed(): boolean;
  hide(): void;
}

export interface DesktopQuitSequenceOptions {
  windows(): readonly QuitWindow[];
  /** Settles once every window has written its editors' pending backups (or is gone); the teardown that stops the core
   *  waits for it. Default: the windows joined to `flushEditorBackups`. */
  flushEditorBackups?(): Promise<void>;
  teardown(): Promise<void>;
  /** Let the quit proceed for real (the next before-quit is not intercepted). */
  exit(): void;
  /** Start a fresh instance once this one exits (Electron app.relaunch), opening `sessionId` when a launch during the
   *  quit asked for one. Called at most once: each app.relaunch call starts another instance. */
  relaunch(sessionId: string | null): void;
  onError?(error: unknown): void;
  /** Bound on the backup flush and the whole teardown: past it the app exits anyway (`onTeardownTimeout` first), so a step
   *  that never settles cannot leave a quitting app running with its core and the single-instance lock held. None:
   *  unbounded. */
  teardownTimeoutMs?: number;
  onTeardownTimeout?(): void | Promise<void>;
}

export interface DesktopQuitSequence {
  readonly quitting: boolean;
  /** Hide every window now, then flush the editor backups, tear down and exit. Idempotent. */
  begin(): Promise<void>;
  /** A second launch: false while running (activate as usual); during a
   *  quit it schedules a relaunch, opening the session the launch named (the
   *  latest such launch wins), and returns true. */
  secondInstance(sessionId?: string | null): boolean;
}

export function createDesktopQuitSequence(options: DesktopQuitSequenceOptions): DesktopQuitSequence {
  let running: Promise<void> | null = null;
  let relaunchRequested = false;
  let relaunchSessionId: string | null = null;
  let relaunched = false;
  let exiting = false;
  const relaunch = () => {
    relaunched = true;
    options.relaunch(relaunchSessionId);
  };
  return {
    get quitting() {
      return running !== null;
    },
    begin() {
      if (running) return running;
      for (const window of options.windows()) {
        try {
          if (!window.isDestroyed()) window.hide();
        } catch (error) {
          options.onError?.(error);
        }
      }
      const teardown = Promise.resolve()
        .then(() => (options.flushEditorBackups ?? flushEditorBackups)())
        .then(() => options.teardown())
        .catch((error: unknown) => options.onError?.(error));
      const bound = options.teardownTimeoutMs;
      let timer: ReturnType<typeof setTimeout> | null = null;
      let timeoutHook: Promise<void> | null = null;
      const deadline =
        bound === undefined
          ? null
          : new Promise<void>((resolve) => {
              timer = setTimeout(() => {
                timeoutHook = Promise.resolve()
                  .then(() => options.onTeardownTimeout?.())
                  .catch((error: unknown) => options.onError?.(error));
                void timeoutHook.finally(resolve);
              }, bound);
            });
      running = (deadline ? Promise.race([teardown, deadline]) : teardown)
        .then(() => timeoutHook ?? undefined)
        .finally(() => {
          if (timer) clearTimeout(timer);
          exiting = true;
          if (relaunchRequested) relaunch();
          options.exit();
        });
      return running;
    },
    secondInstance(sessionId = null) {
      if (!running) return false;
      if (relaunched) return true;
      relaunchRequested = true;
      if (sessionId) relaunchSessionId = sessionId;
      // Past the teardown the process may end at any moment: no later point is left to wait for.
      if (exiting) relaunch();
      return true;
    },
  };
}
