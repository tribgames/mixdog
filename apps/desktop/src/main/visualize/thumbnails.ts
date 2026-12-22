import { type VisualizePaneView, visualizeThumbnail } from '../../shared/visualize';
import type { VisualizeServiceContext } from './context';
import { createRenderQueue } from './render-queue';
import type { VisualizeThumbnailResult } from './service';
import { shownFilePaths, type TabState, view } from './tab-state';
import { joinPicture, showsTab } from './turn-hold';
import {
  isUndrawn,
  keepVersionThumbnail,
  rememberUndrawn,
  shownVersionOf,
  storeVersionThumbnail,
} from './version-thumbnails';
import { keptTargets } from './versions';

/** How long a turn's end waits for its cards' pictures; a card whose picture
 *  is not ready by then shows its kind placeholder. */
export const TURN_END_THUMBNAIL_MS = 1500;

const pngThumbnail = (png: Buffer | null | undefined): string =>
  png?.length ? visualizeThumbnail(`data:image/png;base64,${png.toString('base64')}`) : '';

interface ThumbnailOutcome {
  png: Buffer | null;
  refused: boolean;
  fallbackOffscreen: boolean;
  provisional: boolean;
  offline: boolean;
  reason: string;
  lasting: boolean;
}

function normalizeThumbnailResult(result: VisualizeThumbnailResult | undefined): ThumbnailOutcome {
  const fields = Buffer.isBuffer(result) ? { png: result } : result;
  return {
    png: fields?.png ?? null,
    refused: fields?.refused === true,
    fallbackOffscreen: fields?.fallbackOffscreen === true,
    provisional: fields?.provisional === true,
    offline: fields?.offline === true,
    reason: fields?.reason ?? 'nothing visible was drawn',
    lasting: fields?.lasting === true,
  };
}

/** A drawing that threw: what stopped it (a time limit, the network, a page that changed meanwhile) can pass. */
const noPicture = (error: unknown): VisualizeThumbnailResult => ({ png: null, reason: (error as Error).message });

/** The one render slot, held for a single card's drawing. */
export interface HeldSlot {
  /** Set by the drawing when its document is still being converted: it is worth another turn once this resolved… */
  converting?: Promise<boolean>;
  /** …to this. */
  converted?: boolean;
}

export function createThumbnails(
  ctx: Pick<
    VisualizeServiceContext,
    'deps' | 'sessions' | 'pendingReloads' | 'publish' | 'holds' | 'versions' | 'panes' | 'tabs'
  >
) {
  /** The in-flight chat-card picture of each tab: at most one per tab. `done`: it has ended, and what it left to an
   *  off-screen render has started. */
  const thumbnailJobs = new WeakMap<
    TabState,
    { revision: number; controller: AbortController; done?: Promise<void> }
  >();
  /** Each kept version a card asked for and its render, kept once it has its picture: a version never changes. Resolves
   *  to a picture that may be shown but not kept with the version, else to ''. */
  const keptDraws = new WeakMap<TabState, Map<number, Promise<string>>>();
  /** Revisions whose turn ended without their picture: drawn before the others that wait. */
  const missedRevisions = new WeakMap<TabState, number>();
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
  /** Every off-screen thumbnail capture across all sessions and triggers (one hidden window at a time). */
  const renders = createRenderQueue();

  const noteUndrawn = (
    tab: TabState,
    what: { revision?: number; version?: number },
    { refused, reason, lasting }: Pick<ThumbnailOutcome, 'refused' | 'reason' | 'lasting'>
  ): void => {
    rememberUndrawn(tab, what, refused || lasting);
    const kind = tab.inline?.kind ?? tab.targets.map((target) => target.kind).join('+');
    const why = refused ? 'refused, the page may show a password' : reason;
    console.warn(`visualize card picture failed: ${tab.id} (${kind}): ${why}`);
  };

  const refuse = (tab: TabState, revision: number): void => {
    refusedRevisions.set(tab, revision);
    noteUndrawn(tab, { revision, version: shownVersionOf(tab) }, { refused: true, reason: '', lasting: true });
  };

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

  /** `take` in its turn. A document still being converted gives its place up and is drawn once the conversion ended. */
  const drawOffscreen = async (
    signal: AbortSignal,
    take: () => Promise<VisualizeThumbnailResult>,
    { first = false, slot }: { first?: boolean; slot?: HeldSlot } = {}
  ): Promise<VisualizeThumbnailResult> => {
    const unconverted = { png: null, reason: 'the document could not be converted' };
    if (slot?.converted === false) return unconverted;
    for (;;) {
      const raw = slot ? await take() : await renders.run(signal, take, first);
      const converting = Buffer.isBuffer(raw) ? undefined : raw?.converting;
      if (!converting || signal.aborted) return raw;
      if (slot) {
        slot.converting = converting;
        return null;
      }
      const converted = await new Promise<boolean>((resolve) => {
        signal.addEventListener('abort', () => resolve(false), { once: true });
        void converting.then(resolve);
      });
      if (!converted) return unconverted;
    }
  };

  const hasCurrentThumbnail = (tab: TabState): boolean => {
    if (!tab.thumbnail || tab.thumbnailOffline) return false;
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
    { provisional, offline }: ThumbnailOutcome
  ): void => {
    if (provisional || offline) provisionalRevisions.set(tab, revision);
    else provisionalRevisions.delete(tab);
    if (offline) rememberUndrawn(tab, { revision }, false);
    const n = shownVersionOf(tab);
    if (thumbnail === tab.thumbnail && tab.thumbnailVersion === n && (offline || !tab.thumbnailOffline)) {
      thumbnailRevisions.set(tab, revision);
      return;
    }
    keepVersionThumbnail(ctx, sessionId, tab, n, thumbnail, offline);
    thumbnailRevisions.set(tab, revision);
    // A turn that started meanwhile keeps its own work back, not this picture of what the session shows.
    const held = ctx.holds.get(sessionId);
    if (held) joinPicture(held, tab);
    ctx.publish(sessionId);
  };

  /** Resolves when the capture it started has ended (undefined: none was started). */
  const refreshOffscreen = (sessionId: string, tab: TabState, slot?: HeldSlot): Promise<void> | undefined => {
    const take = ctx.deps.thumbnailOffscreen;
    if (!take || !canCaptureNow(sessionId, tab)) return undefined;
    if (refusedRevisions.get(tab) === tab.revision) return undefined;
    cancel(tab);
    const revision = tab.revision;
    const job: { revision: number; controller: AbortController; done?: Promise<void> } = {
      revision,
      controller: new AbortController(),
    };
    thumbnailJobs.set(tab, job);
    const { signal } = job.controller;
    const current = () =>
      !signal.aborted &&
      !tab.compare &&
      ctx.sessions.get(sessionId)?.tabs.includes(tab) === true &&
      tab.revision === revision;
    const files = shownFilePaths(tab);
    const run = (async () => {
      const draw = async (): Promise<VisualizeThumbnailResult> => {
        if (!current()) return null;
        return take(sessionId, view(tab), files, signal, true).catch(noPicture);
      };
      const raw = await drawOffscreen(signal, draw, { first: missedRevisions.get(tab) === revision, slot });
      if (!current() || slot?.converting) return;
      const outcome = normalizeThumbnailResult(raw);
      if (outcome.refused) {
        refuse(tab, revision);
        return;
      }
      const thumbnail = pngThumbnail(outcome.png);
      if (!thumbnail) {
        // What can pass says nothing of the version's own kept files, drawn once the tab has moved on.
        noteUndrawn(tab, { revision, ...(outcome.lasting ? { version: shownVersionOf(tab) } : {}) }, outcome);
        return;
      }
      commitThumbnail(sessionId, tab, revision, thumbnail, outcome);
    })()
      .catch((error: unknown) => {
        console.warn('visualize card picture failed:', (error as Error).message);
      })
      .finally(() => {
        if (thumbnailJobs.get(tab) === job) thumbnailJobs.delete(tab);
      });
    job.done = run;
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
    const job: { revision: number; controller: AbortController; done?: Promise<void> } = {
      revision,
      controller: new AbortController(),
    };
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
        refuse(tab, revision);
        return;
      }
      const thumbnail = pngThumbnail(outcome.png);
      if (!thumbnail) {
        if ((options.fallbackOffscreen || outcome.fallbackOffscreen) && ctx.deps.thumbnailOffscreen)
          fallbackToOffscreen = true;
        return;
      }
      commitThumbnail(sessionId, tab, revision, thumbnail, outcome);
    })()
      .catch((error: unknown) => {
        console.warn('visualize thumbnail failed:', (error as Error).message);
      })
      .finally(() => {
        if (thumbnailJobs.get(tab) === job) thumbnailJobs.delete(tab);
        if (fallbackToOffscreen && !signal.aborted && tab.revision === revision) whenMissingOffscreen(sessionId, tab);
      });
    job.done = run;
    ctx.pendingReloads.add(run);
    void run.then(() => ctx.pendingReloads.delete(run));
  };

  /** The pictures of a turn's end, taken in one go. While another render runs none is waited for: the cards appear with
   *  their placeholders, and their pictures come next (`missedRevisions`). */
  const takeAtTurnEnd = async (sessionId: string, tabs: readonly TabState[]): Promise<void> => {
    const due = new Set<TabState>();
    for (const tab of tabs) {
      if (tab.url || tab.compare) continue;
      const n = shownVersionOf(tab);
      // (Without kept versions the number does not tell what changed.)
      if (n && !tab.historyFull && !tab.liveUnkept && tab.thumbnail && tab.thumbnailVersion === n)
        thumbnailRevisions.set(tab, tab.revision);
      else due.add(tab);
    }
    if (!due.size) return;
    const take = ctx.deps.thumbnailOffscreen;
    const controller = new AbortController();
    const { signal } = controller;
    const none = (tab: TabState): void => {
      // Never the picture of an earlier version on this one's card.
      tab.thumbnail = undefined;
      tab.thumbnailVersion = undefined;
    };
    let started = false;
    const takeAll = async (): Promise<void> => {
      started = true;
      for (const tab of [...due]) {
        if (tab.compare) continue;
        const n = shownVersionOf(tab);
        const raw = await take?.(sessionId, view(tab), shownFilePaths(tab), signal).catch((error: unknown) => {
          if (!signal.aborted) console.warn('visualize card picture failed:', (error as Error).message);
          return null;
        });
        if (signal.aborted) return;
        if (tab.compare) continue;
        const outcome = normalizeThumbnailResult(raw);
        const thumbnail = pngThumbnail(outcome.png);
        if (outcome.refused) {
          refuse(tab, tab.revision);
          none(tab);
        } else if (thumbnail) {
          keepVersionThumbnail(ctx, sessionId, tab, n, thumbnail, outcome.offline);
          thumbnailRevisions.set(tab, tab.revision);
          if (outcome.provisional || outcome.offline) provisionalRevisions.set(tab, tab.revision);
          else provisionalRevisions.delete(tab);
        } else continue;
        due.delete(tab);
      }
    };
    const timer = setTimeout(() => {
      controller.abort();
      console.warn(`visualize card pictures were not ready within ${TURN_END_THUMBNAIL_MS} ms`);
    }, TURN_END_THUMBNAIL_MS);
    try {
      const taken = take ? renders.run(signal, takeAll, true) : null;
      // A render of one of these tabs shows what it was before the turn: with it stopped, this end is next.
      for (const tab of due) cancel(tab);
      if (started) await taken;
    } finally {
      clearTimeout(timer);
      controller.abort();
    }
    for (const tab of due) {
      if (tab.compare) continue;
      none(tab);
      missedRevisions.set(tab, tab.revision);
    }
  };

  /** No picture is current for the tab's revision and none is being taken (`replacing`: one being taken is given up). */
  const pictureDue = (tab: TabState, replacing = false): boolean =>
    !tab.url &&
    !tab.verify &&
    !tab.compare &&
    refusedRevisions.get(tab) !== tab.revision &&
    !hasCurrentThumbnail(tab) &&
    (replacing || thumbnailJobs.get(tab)?.revision !== tab.revision);

  const whenMissing = (sessionId: string, tab: TabState, options: { fallbackOffscreen?: boolean } = {}): void => {
    if (pictureDue(tab)) refresh(sessionId, tab, options);
  };

  const whenMissingOffscreen = (sessionId: string, tab: TabState, slot?: HeldSlot): Promise<void> | undefined => {
    // (A picture drawn without its network is shown meanwhile, and due.)
    if (!tab.thumbnailOffline && isUndrawn(tab, shownVersionOf(tab))) return undefined;
    return pictureDue(tab, slot !== undefined) ? refreshOffscreen(sessionId, tab, slot) : undefined;
  };

  /** The picture of what the tab shows: the one being taken, else one drawn off screen. One drawn without its network is
   *  the answer itself, and is drawn again for the next card that asks. */
  const drawShown = async (sessionId: string, tab: TabState, n: number, slot?: HeldSlot): Promise<string> => {
    const { revision } = tab;
    const pictured = () => Boolean(tab.thumbnail) && tab.thumbnailVersion === n;
    let waited = false;
    // One that waits for the slot held here would never come: this drawing takes its place.
    while (!slot) {
      const job = thumbnailJobs.get(tab);
      if (job?.revision !== revision || tab.revision !== revision) break;
      waited = true;
      await job.done;
    }
    if (tab.revision === revision && !(waited && pictured())) await whenMissingOffscreen(sessionId, tab, slot);
    return pictured() && tab.thumbnailOffline ? (tab.thumbnail ?? '') : '';
  };

  /** The panes and files of the tab's kept version `n`; null when it is gone. */
  const keptVersion = async (
    sessionId: string,
    tab: TabState,
    n: number
  ): Promise<{ panes: VisualizePaneView[]; files: string[] } | null> => {
    if (tab.inline) {
      const entry = tab.inlineHistory?.find((candidate) => candidate.n === n);
      return entry ? { panes: [await ctx.panes.inlinePaneFor(entry.content)], files: [] } : null;
    }
    const version = ctx.versions?.get(sessionId, tab.id, n);
    if (!version) return null;
    const targets = keptTargets(version, tab.targets);
    return { panes: await ctx.panes.preparePanes(targets), files: targets.map((target) => target.path) };
  };

  const takeKept = async (sessionId: string, tab: TabState, n: number, slot?: HeldSlot): Promise<string> => {
    const take = ctx.deps.thumbnailOffscreen;
    const { signal } = tab.lifetime;
    const { revision } = tab;
    if (!take) return '';
    let gone = false;
    const draw = async (): Promise<VisualizeThumbnailResult> => {
      const kept = await keptVersion(sessionId, tab, n);
      gone = !kept;
      if (!kept) return null;
      try {
        const drawn = {
          id: tab.id,
          label: tab.label,
          revision,
          panes: kept.panes.map((pane) => ({ ...pane, version: n })),
          ...(tab.allowNetwork ? { networkAllowed: true as const } : {}),
        };
        return signal.aborted ? null : await take(sessionId, drawn, kept.files, signal, true);
      } finally {
        ctx.tabs.releasePanes(kept.panes);
      }
    };
    const raw = await drawOffscreen(signal, () => draw().catch(noPicture), { slot });
    if (signal.aborted || gone || slot?.converting) return '';
    const outcome = normalizeThumbnailResult(raw);
    const thumbnail = pngThumbnail(outcome.png);
    const shown = !tab.compare && tab.revision === revision && shownVersionOf(tab) === n;
    if (!thumbnail) {
      noteUndrawn(tab, { ...(shown ? { revision } : {}), version: n }, outcome);
      return '';
    }
    if (shown) commitThumbnail(sessionId, tab, revision, thumbnail, outcome);
    else if (!outcome.offline) storeVersionThumbnail(ctx, sessionId, tab, n, thumbnail);
    return outcome.offline ? thumbnail : '';
  };

  /** A kept version's own picture, drawn from its kept files: the tab has moved on, or a running turn is changing them. */
  const drawKept = async (sessionId: string, tab: TabState, n: number, slot?: HeldSlot): Promise<string> => {
    const draws = keptDraws.get(tab) ?? new Map<number, Promise<string>>();
    keptDraws.set(tab, draws);
    // One that waits for the slot held here would never come.
    const drawing = slot ? undefined : draws.get(n);
    if (drawing) return drawing;
    if (isUndrawn(tab, n)) return '';
    const run = takeKept(sessionId, tab, n, slot).catch((error: unknown) => {
      console.warn('visualize card picture failed:', (error as Error).message);
      return '';
    });
    draws.set(n, run);
    const pending = run.then((unkept) => {
      // The network may answer the next time a card asks, and what could not be drawn may be worth another try.
      if (unkept || tab.undrawn?.some((one) => one.version === n)) draws.delete(n);
    });
    ctx.pendingReloads.add(pending);
    void pending.then(() => ctx.pendingReloads.delete(pending));
    return run;
  };

  return {
    /** `work` in its turn among the renders; what it draws itself is given `slot` and does not queue again. */
    async holdSlot<T>(slot: HeldSlot, work: (slot: HeldSlot) => Promise<T>): Promise<T | null> {
      return renders.run(new AbortController().signal, () => work(slot));
    },
    /** A card on screen has no picture of the tab's version `n`: resolves once it is taken, or cannot be. A picture that
     *  may be shown but not kept is the answer itself; else ''. */
    async draw(sessionId: string, tab: TabState, n: number, slot?: HeldSlot): Promise<string> {
      if (!ctx.deps.thumbnailOffscreen || tab.verify) return '';
      const shown = shownVersionOf(tab) === n && !tab.compare;
      if (shown && refusedRevisions.get(tab) === tab.revision) return '';
      if (shown && !ctx.holds.has(sessionId)) return drawShown(sessionId, tab, n, slot);
      return n ? drawKept(sessionId, tab, n, slot) : '';
    },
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
