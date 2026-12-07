import { visualizeThumbnail } from '../../shared/visualize';
import type { VisualizeServiceContext } from './context';
import type { VisualizeThumbnailResult } from './service';
import { shownLayout, type TabState, view } from './tab-state';
import { joinPicture, showsTab } from './turn-hold';
import { keepVersionThumbnail, shownVersionOf } from './version-thumbnails';

/** How long a turn's end waits for its cards' pictures; a card whose picture
 *  is not ready by then shows its kind placeholder. */
export const TURN_END_THUMBNAIL_MS = 1500;

const pngThumbnail = (png: Buffer | null | undefined): string =>
  png?.length ? visualizeThumbnail(`data:image/png;base64,${png.toString('base64')}`) : '';

function normalizeThumbnailResult(result: VisualizeThumbnailResult | undefined): {
  png: Buffer | null;
  refused: boolean;
  fallbackOffscreen: boolean;
  provisional: boolean;
} {
  if (!result) return { png: null, refused: false, fallbackOffscreen: false, provisional: false };
  if (Buffer.isBuffer(result)) return { png: result, refused: false, fallbackOffscreen: false, provisional: false };
  return {
    png: result.png ?? null,
    refused: result.refused === true,
    fallbackOffscreen: result.fallbackOffscreen === true,
    provisional: result.provisional === true,
  };
}

export function createThumbnails(
  ctx: Pick<VisualizeServiceContext, 'deps' | 'sessions' | 'pendingReloads' | 'publish' | 'holds' | 'versions'>
) {
  /** The in-flight chat-card picture of each tab: at most one per tab. */
  const thumbnailJobs = new WeakMap<TabState, { revision: number; controller: AbortController }>();
  /** The revision at which the tab's current thumbnail was taken (disambiguates unversioned reloads). */
  const thumbnailRevisions = new WeakMap<TabState, number>();
  /** Revisions deliberately refused (password field or failed privacy check): never retried. */
  const refusedRevisions = new WeakMap<TabState, number>();
  /** Revisions whose stored picture shows a page still loading or moving: shown meanwhile, taken again when next due. */
  const provisionalRevisions = new WeakMap<TabState, number>();
  /** Latest revision for which the renderer reported its buffered frame(s) ready. */
  const readyRevisions = new WeakMap<TabState, number>();
  /** Waiters awaiting a revision-scoped `ready` report for a tab. */
  const readyWaiters = new WeakMap<TabState, Set<{ revision: number; resolve(ready: boolean): void }>>();
  /** Serializes every off-screen thumbnail capture across all sessions and triggers (one hidden window at a time). */
  let offscreenChain: Promise<void> = Promise.resolve();

  const notifyReadyWaiters = (tab: TabState, revision: number, ready: boolean): void => {
    const waiters = readyWaiters.get(tab);
    if (!waiters?.size) return;
    for (const waiter of [...waiters]) {
      if (ready ? waiter.revision === revision : waiter.revision !== revision) {
        waiters.delete(waiter);
        waiter.resolve(ready);
      }
    }
    if (!waiters.size) readyWaiters.delete(tab);
  };

  const runOffscreenSerialized = <T>(signal: AbortSignal, work: () => Promise<T>): Promise<T | null> => {
    if (signal.aborted) return Promise.resolve(null);
    const previous = offscreenChain;
    let release!: () => void;
    let released = false;
    const releaseOnce = () => {
      if (released) return;
      released = true;
      release();
    };
    offscreenChain = new Promise<void>((resolve) => {
      release = resolve;
    });
    let started = false;
    let onAbort: (() => void) | undefined;
    const aborted = new Promise<null>((resolve) => {
      onAbort = () => {
        // Release immediately if this job already holds the slot so queued
        // turn-end captures are not starved by a slow unabortable render.
        if (started) releaseOnce();
        resolve(null);
      };
      signal.addEventListener('abort', onAbort, { once: true });
    });
    const run = (async (): Promise<T | null> => {
      try {
        await previous;
        if (signal.aborted) return null;
        started = true;
        const pending = work();
        pending.catch(() => {});
        return await Promise.race([pending, aborted]);
      } finally {
        releaseOnce();
      }
    })();
    run.catch(() => {});
    return Promise.race([run, aborted]).finally(() => {
      if (onAbort) signal.removeEventListener('abort', onAbort);
    });
  };

  const hasCurrentThumbnail = (tab: TabState): boolean => {
    if (!tab.thumbnail) return false;
    const n = shownVersionOf(tab);
    if ((tab.thumbnailVersion ?? 0) !== n) return false;
    if (thumbnailRevisions.has(tab) && thumbnailRevisions.get(tab) !== tab.revision) return false;
    return provisionalRevisions.get(tab) !== tab.revision;
  };

  const cancel = (tab: TabState): void => {
    thumbnailJobs.get(tab)?.controller.abort();
    thumbnailJobs.delete(tab);
  };

  const canCaptureNow = (sessionId: string, tab: TabState): boolean => {
    const hold = ctx.holds.get(sessionId);
    return !tab.url && !tab.verify && !tab.compare && !(hold && (hold.flushing || !showsTab(hold, tab)));
  };

  const commitThumbnail = (
    sessionId: string,
    tab: TabState,
    revision: number,
    thumbnail: string,
    provisional: boolean
  ): void => {
    if (provisional) provisionalRevisions.set(tab, revision);
    else provisionalRevisions.delete(tab);
    const n = shownVersionOf(tab);
    if (thumbnail === tab.thumbnail && tab.thumbnailVersion === n) {
      thumbnailRevisions.set(tab, revision);
      return;
    }
    keepVersionThumbnail(ctx, sessionId, tab, n, thumbnail);
    thumbnailRevisions.set(tab, revision);
    // A turn that started meanwhile keeps its own work back, not this picture of what the session shows.
    const held = ctx.holds.get(sessionId);
    if (held) joinPicture(held, tab);
    ctx.publish(sessionId);
  };

  /** Resolves when the capture it started has ended (undefined: none was started). */
  const refreshOffscreen = (sessionId: string, tab: TabState): Promise<void> | undefined => {
    const take = ctx.deps.thumbnailOffscreen;
    if (!take || !canCaptureNow(sessionId, tab)) return undefined;
    if (refusedRevisions.get(tab) === tab.revision) return undefined;
    cancel(tab);
    const revision = tab.revision;
    const job = { revision, controller: new AbortController() };
    thumbnailJobs.set(tab, job);
    const { signal } = job.controller;
    const current = () =>
      !signal.aborted &&
      !tab.compare &&
      ctx.sessions.get(sessionId)?.tabs.includes(tab) === true &&
      tab.revision === revision;
    const files = shownLayout(tab, tab.shown?.targets ?? [], tab.targets).map((file) => file.path);
    const run = (async () => {
      const raw = await runOffscreenSerialized(signal, async () => {
        if (!current()) return null;
        return take(sessionId, view(tab), files, signal).catch((error: unknown) => {
          if (!signal.aborted) console.warn('visualize card picture failed:', (error as Error).message);
          return null;
        });
      });
      if (!current()) return;
      const outcome = normalizeThumbnailResult(raw);
      if (outcome.refused) {
        refusedRevisions.set(tab, revision);
        return;
      }
      const thumbnail = pngThumbnail(outcome.png);
      if (!thumbnail) return;
      commitThumbnail(sessionId, tab, revision, thumbnail, outcome.provisional);
    })()
      .catch((error: unknown) => {
        console.warn('visualize card picture failed:', (error as Error).message);
      })
      .finally(() => {
        if (thumbnailJobs.get(tab) === job) thumbnailJobs.delete(tab);
      });
    ctx.pendingReloads.add(run);
    void run.then(() => ctx.pendingReloads.delete(run));
    return run;
  };

  const refresh = (sessionId: string, tab: TabState, options: { fallbackOffscreen?: boolean } = {}): void => {
    const take = ctx.deps.thumbnail;
    // A running turn's work is never captured (no window draws it), nor a tab during a turn's end, which takes its own.
    if (!take || !canCaptureNow(sessionId, tab)) return;
    if (refusedRevisions.get(tab) === tab.revision) return;
    if (thumbnailJobs.get(tab)?.revision === tab.revision) return;
    cancel(tab);
    const revision = tab.revision;
    const job = { revision, controller: new AbortController() };
    thumbnailJobs.set(tab, job);
    const { signal } = job.controller;
    const current = () =>
      !signal.aborted &&
      !tab.compare &&
      ctx.sessions.get(sessionId)?.tabs.includes(tab) === true &&
      tab.revision === revision;
    let fallbackToOffscreen = false;
    const run = (async () => {
      const raw = await take(sessionId, view(tab), tab.shown ? tab.shown.targets : tab.targets, signal).catch(
        (error: unknown) => {
          if (!signal.aborted) console.warn('visualize thumbnail failed:', (error as Error).message);
          return null;
        }
      );
      if (!current()) return;
      const outcome = normalizeThumbnailResult(raw);
      if (outcome.refused) {
        refusedRevisions.set(tab, revision);
        return;
      }
      const thumbnail = pngThumbnail(outcome.png);
      if (!thumbnail) {
        if ((options.fallbackOffscreen || outcome.fallbackOffscreen) && ctx.deps.thumbnailOffscreen)
          fallbackToOffscreen = true;
        return;
      }
      commitThumbnail(sessionId, tab, revision, thumbnail, outcome.provisional);
    })()
      .catch((error: unknown) => {
        console.warn('visualize thumbnail failed:', (error as Error).message);
      })
      .finally(() => {
        if (thumbnailJobs.get(tab) === job) thumbnailJobs.delete(tab);
        if (fallbackToOffscreen && !signal.aborted && tab.revision === revision) whenMissingOffscreen(sessionId, tab);
      });
    ctx.pendingReloads.add(run);
    void run.then(() => ctx.pendingReloads.delete(run));
  };

  const takeAtTurnEnd = async (sessionId: string, tabs: readonly TabState[]): Promise<void> => {
    const take = ctx.deps.thumbnailOffscreen;
    const controller = new AbortController();
    const timer = setTimeout(() => controller.abort(), TURN_END_THUMBNAIL_MS);
    const timedOut = new Promise<null>((resolve) =>
      controller.signal.addEventListener('abort', () => resolve(null), { once: true })
    );
    try {
      for (const tab of tabs) {
        if (tab.url || tab.compare) continue;
        const n = shownVersionOf(tab);
        // (Without kept versions the number does not tell what changed.)
        if (n && !tab.historyFull && !tab.liveUnkept && tab.thumbnail && tab.thumbnailVersion === n) {
          thumbnailRevisions.set(tab, tab.revision);
          continue;
        }
        cancel(tab);
        if (controller.signal.aborted) {
          tab.thumbnail = undefined;
          tab.thumbnailVersion = undefined;
          continue;
        }
        const files = shownLayout(tab, tab.shown?.targets ?? [], tab.targets).map((file) => file.path);
        const taken = take
          ? runOffscreenSerialized(controller.signal, () =>
              take(sessionId, view(tab), files, controller.signal).catch((error: unknown) => {
                if (!controller.signal.aborted)
                  console.warn('visualize card picture failed:', (error as Error).message);
                return null;
              })
            )
          : null;
        const raw = taken ? await Promise.race([taken, timedOut]) : null;
        if (tab.compare) continue;
        if (controller.signal.aborted && !raw && taken) {
          console.warn(`visualize card picture of tab ${tab.id} was not ready within ${TURN_END_THUMBNAIL_MS} ms`);
        }
        const outcome = normalizeThumbnailResult(raw);
        if (outcome.refused) {
          refusedRevisions.set(tab, tab.revision);
          tab.thumbnail = undefined;
          tab.thumbnailVersion = undefined;
          continue;
        }
        const thumbnail = pngThumbnail(outcome.png);
        if (thumbnail) {
          keepVersionThumbnail(ctx, sessionId, tab, n, thumbnail);
          thumbnailRevisions.set(tab, tab.revision);
          if (outcome.provisional) provisionalRevisions.set(tab, tab.revision);
          else provisionalRevisions.delete(tab);
        } else {
          // Never the picture of an earlier version on this one's card.
          tab.thumbnail = undefined;
          tab.thumbnailVersion = undefined;
        }
      }
    } finally {
      clearTimeout(timer);
      controller.abort();
    }
  };

  const whenMissing = (sessionId: string, tab: TabState, options: { fallbackOffscreen?: boolean } = {}): void => {
    if (tab.url || tab.verify || tab.compare) return;
    if (refusedRevisions.get(tab) === tab.revision) return;
    if (hasCurrentThumbnail(tab)) return;
    if (thumbnailJobs.get(tab)?.revision === tab.revision) return;
    refresh(sessionId, tab, options);
  };

  const whenMissingOffscreen = (sessionId: string, tab: TabState): Promise<void> | undefined => {
    if (tab.url || tab.verify || tab.compare) return undefined;
    if (refusedRevisions.get(tab) === tab.revision) return undefined;
    if (hasCurrentThumbnail(tab)) return undefined;
    if (thumbnailJobs.get(tab)?.revision === tab.revision) return undefined;
    return refreshOffscreen(sessionId, tab);
  };

  return {
    cancel,
    refresh,
    takeAtTurnEnd,
    /** The tab's view changes: a newer revision, and its old picture stops now,
     *  not at the next publish (snapshot I/O may come first). */
    invalidate(tab: TabState): void {
      tab.revision += 1;
      cancel(tab);
      notifyReadyWaiters(tab, tab.revision, false);
    },
    /** A tab that has no picture for its currently shown version/revision
     *  (not on screen when due, or turn-end capture timed out) gets it once
     *  shown; never a second job while one for its revision is still running. */
    whenMissing,
    /** Background off-screen fallback for a shown tile's tab that is not the
     *  active panel tab (e.g. a second tab that missed the turn-end deadline). */
    whenMissingOffscreen,
    /** The tab is gone: nothing waits on its frames any more. */
    closed(tab: TabState): void {
      const waiters = readyWaiters.get(tab);
      if (!waiters) return;
      readyWaiters.delete(tab);
      for (const waiter of waiters) waiter.resolve(false);
    },
    /** Whether the renderer has already reported `revision` ready for `tab`. */
    isReady(tab: TabState, revision: number): boolean {
      return readyRevisions.get(tab) === revision;
    },
    /** Clears a tab's cached ready state when switching it into view so
     *  `waitForReady` waits for the newly active (or remounted) frame. */
    clearReady(tab: TabState): void {
      readyRevisions.delete(tab);
    },
    /** Resolves `true` once `revision` is reported ready for `tab`, or `false`
     *  if `tab` moves to another revision or `signal` aborts. */
    waitForReady(tab: TabState, revision: number, signal?: AbortSignal): Promise<boolean> {
      if (readyRevisions.get(tab) === revision) return Promise.resolve(true);
      if (tab.revision !== revision || signal?.aborted) return Promise.resolve(false);
      return new Promise<boolean>((resolve) => {
        let waiters = readyWaiters.get(tab);
        if (!waiters) {
          waiters = new Set();
          readyWaiters.set(tab, waiters);
        }
        const entry = {
          revision,
          resolve: (ready: boolean) => {
            signal?.removeEventListener('abort', onAbort);
            resolve(ready);
          },
        };
        const onAbort = () => {
          waiters?.delete(entry);
          if (waiters && !waiters.size) readyWaiters.delete(tab);
          resolve(false);
        };
        waiters.add(entry);
        signal?.addEventListener('abort', onAbort, { once: true });
      });
    },
    /** The tab's buffered frame(s) finished loading or swapping for `revision`:
     *  wakes any waiter and captures if the revision is not yet settled by a
     *  stored picture or remembered refusal (never aborts a same-revision job). */
    onTabReady(sessionId: string, tab: TabState, revision = tab.revision): void {
      if (tab.url || tab.verify || tab.compare) return;
      if (tab.revision !== revision) return;
      readyRevisions.set(tab, revision);
      notifyReadyWaiters(tab, revision, true);
      if (refusedRevisions.get(tab) === revision) return;
      if (hasCurrentThumbnail(tab)) return;
      if (thumbnailJobs.get(tab)?.revision === revision) return;
      if (!ctx.deps.thumbnail || !canCaptureNow(sessionId, tab)) return;
      refresh(sessionId, tab);
    },
    /** Stop the picture of every tab of the session whose revision moved on. */
    cancelStale(sessionId: string): void {
      for (const tab of ctx.sessions.get(sessionId)?.tabs ?? []) {
        const job = thumbnailJobs.get(tab);
        if (job && job.revision !== tab.revision) cancel(tab);
      }
    },
  };
}

export type Thumbnails = ReturnType<typeof createThumbnails>;
