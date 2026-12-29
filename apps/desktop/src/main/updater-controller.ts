import type { DesktopUpdaterState } from '../shared/contract';

type UpdaterState = DesktopUpdaterState;

export type UpdaterReadyRecord = { version: string };
export type AutoUpdatePreference = boolean | undefined;

type UpdaterService = {
  checkForUpdates(): Promise<{ isUpdateAvailable?: boolean; updateInfo?: { version?: string } } | null | undefined>;
  downloadUpdate(): Promise<unknown>;
  quitAndInstall(): void;
};

type UpdaterPersistence = {
  get(): UpdaterReadyRecord | undefined | Promise<UpdaterReadyRecord | undefined>;
  set(value: UpdaterReadyRecord): void | Promise<void>;
  clear(): void | Promise<void>;
};

type UpdaterController = ReturnType<typeof createUpdaterController>;

/** Unattended installs (the packaged dev loop): installs once the update
 *  first becomes ready, never confirmed. Only that first readiness starts an
 *  install: a return to `ready` from a failed install attempt (teardown or
 *  launch error) does not, so a failure is reported once and not looped. A
 *  hold for running or unknown work retries on a timer until the desktop's
 *  view of the current daemon connection reports idle, then installs once.
 *  The returned function stops it and cancels a pending retry. */
export function startUnattendedInstall(
  controller: UpdaterController,
  options: {
    retryMs?: number;
    /** Runs `retry` after `ms`; returns the cancel. */
    schedule?: (retry: () => void, ms: number) => () => void;
    allowed?: () => Promise<AutoUpdatePreference>;
    log?: (message: string, data?: object) => void;
  } = {}
): () => void {
  const retryMs = options.retryMs ?? 5_000;
  const schedule =
    options.schedule ??
    ((retry: () => void, ms: number) => {
      const timer = setTimeout(retry, ms);
      timer.unref?.();
      return () => clearTimeout(timer);
    });
  let running = false;
  let stopped = false;
  let cancelRetry: (() => void) | null = null;
  let previous: UpdaterState['status'] | undefined;
  const attempt = (): void => {
    cancelRetry = null;
    if (stopped || running || controller.getState().status !== 'ready') return;
    running = true;
    void (async () => {
      if (options.allowed && (await options.allowed()) !== true) return false;
      if (stopped || controller.getState().status !== 'ready') return false;
      await controller.install();
      return true;
    })()
      .then((attempted) => {
        const after = controller.getState();
        if (attempted && !stopped && after.status === 'ready' && after.busyTasks !== undefined) {
          cancelRetry = schedule(attempt, retryMs);
        }
      })
      .catch((error: unknown) => {
        options.log?.('updater unattended install failed', {
          message: error instanceof Error ? error.message : String(error),
        });
      })
      .finally(() => {
        running = false;
      });
  };
  const unsubscribe = controller.subscribe((next) => {
    const first =
      next.status === 'ready' && next.busyTasks === undefined && previous !== 'ready' && previous !== 'installing';
    previous = next.status;
    if (first) attempt();
  });
  return () => {
    stopped = true;
    cancelRetry?.();
    cancelRetry = null;
    unsubscribe();
  };
}

/** At once and every `everyMs`: `look`, whatever the updates are set to or come to, and a check for an update. */
export function startRounds(
  controller: Pick<UpdaterController, 'check' | 'start'>,
  { everyMs, look }: { everyMs: number; look?: () => void }
): { started: Promise<UpdaterState>; stop: () => void } {
  look?.();
  const timer = setInterval(() => {
    look?.();
    void controller.check(true);
  }, everyMs);
  timer.unref();
  return { started: controller.start(), stop: () => clearInterval(timer) };
}

export function createUpdaterController(input: {
  enabled: boolean;
  currentVersion: string;
  service: UpdaterService;
  persistence: UpdaterPersistence;
  stop: () => Promise<void>;
  automaticAllowed?: () => Promise<AutoUpdatePreference>;
  /** The local core (LR §5.4). `running` is the work running now; `hold`
   *  defers new work and reports what runs in one step (0 = idle, the hold
   *  stays; a count = busy, the hold is released); `release` undoes a hold or
   *  an unfinished wind-down; `stop` winds the core down and waits for its
   *  process to exit — the installer replaces its files only after that. Any
   *  call that throws counts as unknown work. */
  core?: {
    running(): Promise<number>;
    hold(): Promise<number>;
    release(): Promise<void>;
    stop(options: { abort: boolean; version: string }): Promise<void>;
  };
  /** Settles once every window has written its editors' pending backups (or is gone): those writes need the core, so the
   *  install waits for them before it stops the core. */
  flushEditorBackups?: () => Promise<void>;
  /** Runs when the install fails after the core was stopped and the app's own resources were disposed: neither can
   *  serve again in this process, so the app starts over (its next launch starts the core). */
  restartApp?: () => void;
  scheduleInstall?: (install: () => void) => void;
  log?: (message: string, data?: object) => void;
}) {
  let state: UpdaterState = input.enabled ? { status: 'idle' } : { status: 'disabled' };
  let pending: Promise<UpdaterState> | undefined;
  let manualRequested = false;
  let installing = false;
  const listeners = new Set<(state: UpdaterState) => void>();
  const scheduleInstall =
    input.scheduleInstall ??
    ((install: () => void) => {
      setImmediate(install);
    });

  const transition = (next: UpdaterState): UpdaterState => {
    input.log?.('updater state changed', { from: state.status, to: next.status });
    state = next;
    listeners.forEach((listener) => {
      listener(state);
    });
    return state;
  };

  /** What every window and paired phone already shows is not told again. */
  const settle = (next: { status: 'up-to-date' } | { status: 'error'; message: string }): UpdaterState => {
    const same =
      state.status === next.status &&
      (state.status !== 'error' || next.status !== 'error' || state.message === next.message);
    return same ? state : transition(next);
  };

  const check = (automatic = false): Promise<UpdaterState> => {
    if (!input.enabled || installing) return Promise.resolve(state);
    if (!automatic) manualRequested = true;
    if (pending) {
      if (!automatic && (state.status === 'up-to-date' || state.status === 'error')) transition({ status: 'checking' });
      return pending;
    }
    const before = state;
    const readyAtStart = before.status === 'ready' ? before : undefined;
    let replacing = false;
    const preference = async (): Promise<AutoUpdatePreference> => {
      if (manualRequested || !input.automaticAllowed) return true;
      const saved = await input.automaticAllowed();
      // A manual check can join while the automatic preference read is pending.
      return manualRequested ? true : saved;
    };
    const pendingVersion = async () => {
      const record = await input.persistence.get();
      return record?.version !== input.currentVersion ? record?.version : undefined;
    };

    pending = Promise.resolve()
      .then(async () => {
        const initial = await preference();
        if (!manualRequested && initial === false) return state;
        if (!manualRequested && initial === undefined && (readyAtStart || !(await pendingVersion()))) {
          if (!manualRequested) return state;
        }
        if (installing) return state;
        // A downloaded target can become stale while the app stays open across
        // rapid releases. Keep it installable during the recheck, then replace
        // it only when the feed points at a different version.
        // An automatic recheck is shown only by what it finds.
        if (!readyAtStart && state.status !== 'checking' && (manualRequested || state.status === 'idle')) {
          transition({ status: 'checking' });
        }
        const result = await input.service.checkForUpdates();
        if (installing) return state;
        const version = result?.isUpdateAvailable ? result.updateInfo?.version : undefined;
        if (version && readyAtStart?.version === version) return state;

        // A missing preference may recover an already recorded download, but cannot
        // authorize replacing it with another release or clearing the record.
        const current = await preference();
        const recover =
          current === undefined && !readyAtStart && version !== undefined && version === (await pendingVersion());
        if (installing) return state;
        if (!manualRequested && current !== true && !recover) {
          return state.status === 'checking' ? transition(before) : state;
        }
        if (!version || version === input.currentVersion) {
          await input.persistence.clear();
          return settle({ status: 'up-to-date' });
        }

        replacing = true;
        transition({ status: 'downloading', version });
        await input.service.downloadUpdate();
        await input.persistence.set({ version });
        return transition({ status: 'ready', version });
      })
      .catch((error: unknown) => {
        if (readyAtStart && !replacing) {
          input.log?.('updater ready recheck failed', {
            message: error instanceof Error ? error.message : String(error),
          });
          return readyAtStart;
        }
        return settle({ status: 'error', message: error instanceof Error ? error.message : String(error) });
      })
      .finally(() => {
        pending = undefined;
        manualRequested = false;
      });
    return pending;
  };

  /** The ready state of a held-back install: `busyTasks` (null = unknown) is
   *  what the UI shows. Unchanged counts publish nothing, so a retrying
   *  caller does not re-notify every subscriber. */
  const hold = (version: string, tasks: number | null): void => {
    if (state.status === 'ready' && state.busyTasks === tasks) return;
    transition({ status: 'ready', version, busyTasks: tasks });
  };

  /** Tasks that hold the install back, from the core's own view; undefined
   *  when none. Unreadable counts as unknown (null). */
  const viewTasks = async (): Promise<number | null | undefined> => {
    if (!input.core) return undefined;
    let tasks: number | null;
    try {
      tasks = await input.core.running();
    } catch {
      tasks = null;
    }
    return tasks === 0 ? undefined : tasks;
  };

  /** The core's own answer, with new work deferred in the same step when idle
   *  (the caller keeps the hold until the core stops or `releaseBarrier`).
   *  Busy leaves the hold released; unknown releases whatever was taken. */
  const barrierTasks = async (): Promise<number | null | undefined> => {
    if (!input.core) return undefined;
    let tasks: number | null;
    try {
      tasks = await input.core.hold();
    } catch {
      tasks = null;
    }
    if (tasks === 0) return undefined;
    if (tasks === null) await releaseBarrier();
    return tasks;
  };

  const releaseBarrier = async (): Promise<void> => {
    try {
      await input.core?.release();
    } catch (error) {
      input.log?.('updater barrier release failed', {
        message: error instanceof Error ? error.message : String(error),
      });
    }
  };

  /** True when the install must wait for the user's confirmation: agent tasks
   *  are running, or their count could not be read. Then the ready state
   *  carries `busyTasks` for the UI to show. */
  const confirmBusy = async (version = state.status === 'ready' ? state.version : ''): Promise<boolean> => {
    if (!version) return false;
    const tasks = await viewTasks();
    if (tasks === undefined) return false;
    hold(version, tasks);
    return true;
  };

  return {
    getState: (): UpdaterState => state,
    subscribe(listener: (state: UpdaterState) => void): () => void {
      listeners.add(listener);
      listener(state);
      return () => listeners.delete(listener);
    },
    async start(): Promise<UpdaterState> {
      const ready = await input.persistence.get();
      if (ready?.version === input.currentVersion) await input.persistence.clear();
      return check(true);
    },
    check,
    confirmBusy,
    async install(options: { confirmed?: boolean } = {}): Promise<void> {
      if (state.status !== 'ready') throw new Error('Update is not ready to install');
      if (installing) throw new Error('Update install is already in progress');
      const version = state.version;
      installing = true;
      if (!options.confirmed) {
        // null means unknown, so only undefined falls through to the hold.
        let tasks = await viewTasks();
        if (tasks === undefined) tasks = await barrierTasks();
        if (tasks !== undefined) {
          installing = false;
          hold(version, tasks);
          return;
        }
      }
      transition({ status: 'installing', version });
      let coreStopped = false;
      try {
        await input.flushEditorBackups?.();
        await input.core?.stop({ abort: options.confirmed === true, version });
        coreStopped = true;
        await input.stop();
        // ipcRenderer.invoke() must receive its acknowledgement before
        // electron-updater destroys the renderer during quitAndInstall().
        // Launching on the next event-loop turn keeps a successful install
        // from surfacing as "Object has been destroyed" in the UI.
        scheduleInstall(() => {
          try {
            input.service.quitAndInstall();
          } catch (error) {
            installing = false;
            transition({ status: 'ready', version });
            input.log?.('updater install launch failed', {
              message: error instanceof Error ? error.message : String(error),
            });
            if (input.restartApp) input.restartApp();
            else void releaseBarrier();
          }
        });
      } catch (error) {
        installing = false;
        transition({ status: 'ready', version });
        if (coreStopped && input.restartApp) input.restartApp();
        else await releaseBarrier();
        throw error;
      }
    },
  };
}
