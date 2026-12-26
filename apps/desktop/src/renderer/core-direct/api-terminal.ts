import type { DesktopApi } from '../../shared/contract';
import type { DesktopTerminalRunRequest } from '../../shared/terminal-command';
import type { DirectKey } from '../../shared/desktop-api-split';
import { routeDesktopNotification, routeDesktopOperation } from '../../shared/core-lanes/desktop-operation-route';
import { termActivity } from '../../shared/core-lanes/section-reads';
import { readTerminalActivityEvent, type TerminalActivityEvent } from '../../shared/terminal-activity';
import type { TerminalFeedPosition } from '../../shared/terminal-feed-reader';
import { terminalActivityChanges, terminalReply, terminalSizeOwnerChanges } from '../../shared/terminal-protocol';
import type { TerminalSizeOwner, TerminalSizeOwnerEvent } from '../../shared/terminal-size-owner';
import { endingTerminal, followCoreTerminals } from '../session-terminal-tabs';
import type { TerminalDataEvent } from './terminal-data-buffer';
import {
  type CarriedTerminal,
  isTerminalAttachCancelled,
  sessionOf,
  TerminalAttachCancelledError,
  type TerminalSession,
} from './terminal-session';
import type { createTerminalFeed } from './terminal-feed';
import type { DirectContext } from './context';

/** Maximum time a deferred termDetach waits for an in-flight ensure/attach before detaching anyway. */
export const DEFERRED_DETACH_TIMEOUT_MS = 10_000;

const isAbortSignal = (value: unknown): value is AbortSignal =>
  value != null &&
  typeof value === 'object' &&
  'aborted' in value &&
  typeof (value as AbortSignal).addEventListener === 'function';

type TerminalApi = Pick<DesktopApi, DirectKey<'terminal'>> & {
  isTerminalAttached(id: unknown): boolean;
  terminalFeedGeneration(id: unknown): number | null;
  terminalSessionGeneration(session: unknown): number | null;
  subscribeTabTermData(id: unknown, listener: (event: TerminalDataEvent, gen?: number) => void): () => void;
  /** See the feed's `handOver` and `keep`; null for a tab this window does not read. */
  handOverTerminal<T>(id: string, read: (position: TerminalFeedPosition) => T): Promise<T | null>;
  keepTerminal(id: string): void;
  /** The tab's next attach goes on from what another window handed over. */
  carryTerminal(id: string, terminal: CarriedTerminal): void;
};

export function createTerminalApi(ctx: DirectContext, options?: { deferredDetachTimeoutMs?: number }): TerminalApi {
  const { connection } = ctx;
  const deferredDetachTimeoutMs = options?.deferredDetachTimeoutMs ?? DEFERRED_DETACH_TIMEOUT_MS;
  const dataListeners = new Set<(event: TerminalDataEvent, gen?: number) => void>();
  const tabDataListeners = new Map<string, Set<(event: TerminalDataEvent, gen?: number) => void>>();
  const activityListeners = new Set<(event: TerminalActivityEvent) => void>();
  const sizeOwnerListeners = new Set<(event: TerminalSizeOwnerEvent) => void>();
  const runListeners = new Set<(request: DesktopTerminalRunRequest) => void>();
  const listen = <T>(listeners: Set<T>, listener: T): (() => void) => {
    listeners.add(listener);
    return () => void listeners.delete(listener);
  };
  const hasDataConsumer = (id: string): boolean => dataListeners.size > 0 || (tabDataListeners.get(id)?.size ?? 0) > 0;

  type InflightEntry = { cancel(): void };
  // Active in-flight ensure/attach entries per tab id so a late termDetach from an unmounted
  // consumer cannot tear down a feed while a reopened mount is attaching it.
  const inflightAttaches = new Map<string, Set<InflightEntry>>();
  const deferredDetaches = new Map<string, ReturnType<typeof setTimeout>>();
  // Tabs where one shared attach caller aborted while another caller stayed active: never flushed on reconnect/timeout
  // (so the live caller is never cancelled), only detached if no surviving consumer claims the tab.
  const detachIfAllFail = new Set<string>();
  // Tabs claimed by a live consumer that resolved cleanly (including a termEnsure link-loss fallback awaiting reconnect),
  // cleared on termDetach or termDispose so a sibling abort can never strip reconnect recovery from a live pane.
  const activeConsumers = new Set<string>();
  const carried = new Map<string, CarriedTerminal>();
  // The feed module loads on the first attach: a window that never opens a terminal never evaluates it.
  type TerminalFeed = ReturnType<typeof createTerminalFeed>;
  let feed: TerminalFeed | null = null;
  let feedLoading: Promise<TerminalFeed> | null = null;

  const clearDeferredDetach = (id: string): boolean => {
    const timer = deferredDetaches.get(id);
    if (timer === undefined) return false;
    clearTimeout(timer);
    deferredDetaches.delete(id);
    return true;
  };
  const evictInflight = (id: string): void => {
    const entries = inflightAttaches.get(id);
    inflightAttaches.delete(id);
    if (!entries) return;
    for (const entry of entries) entry.cancel();
  };
  const clearTabState = (id: string): void => {
    clearDeferredDetach(id);
    detachIfAllFail.delete(id);
    activeConsumers.delete(id);
  };
  const detachOrDeferAbortedTab = (id: string): void => {
    if (activeConsumers.has(id)) return;
    if (inflightAttaches.has(id)) {
      detachIfAllFail.add(id);
    } else {
      clearDeferredDetach(id);
      detachIfAllFail.delete(id);
      feed?.detach(id);
    }
  };
  const flushDeferredDetach = (id: string): void => {
    if (!clearDeferredDetach(id)) return;
    detachIfAllFail.delete(id);
    activeConsumers.delete(id);
    evictInflight(id);
    feed?.detach(id);
  };
  const flushAllDeferredDetaches = (): void => {
    for (const id of [...deferredDetaches.keys()]) flushDeferredDetach(id);
  };
  const scheduleDeferredDetach = (id: string): void => {
    if (deferredDetaches.has(id)) return;
    const timer = setTimeout(() => {
      flushDeferredDetach(id);
    }, deferredDetachTimeoutMs);
    (timer as unknown as { unref?: () => void }).unref?.();
    deferredDetaches.set(id, timer);
  };
  const retainInflight = (id: string, entry: InflightEntry): void => {
    let entries = inflightAttaches.get(id);
    if (!entries) {
      entries = new Set();
      inflightAttaches.set(id, entries);
    }
    entries.add(entry);
  };
  const releaseInflight = (id: string, entry: InflightEntry, attached: boolean, keepConsumer = attached): void => {
    const entries = inflightAttaches.get(id);
    const active = entries?.delete(entry) ?? false;
    if (entries && entries.size === 0) inflightAttaches.delete(id);
    if (!active) return;
    if (attached) {
      clearDeferredDetach(id);
      detachIfAllFail.delete(id);
      if (keepConsumer) activeConsumers.add(id);
      return;
    }
    if (keepConsumer) detachIfAllFail.delete(id);
    if (!inflightAttaches.has(id)) {
      const hadDeferred = clearDeferredDetach(id);
      const hadAborted = detachIfAllFail.delete(id);
      if (hadDeferred) {
        activeConsumers.delete(id);
        feed?.detach(id);
      } else if (keepConsumer) {
        activeConsumers.add(id);
      } else if (hadAborted && !activeConsumers.has(id)) {
        feed?.detach(id);
      }
    } else if (keepConsumer) {
      activeConsumers.add(id);
    }
  };

  // Register before the feed is made so pending detaches flush before link-replace reattach runs.
  connection.onReplaced(flushAllDeferredDetaches);
  let ready = false;
  // What the feed would have seen had it existed from the start: handed to it when it is made.
  let unreplacedReady = false;
  connection.onReplaced(() => {
    unreplacedReady = false;
  });
  connection.onEvent((event) => {
    if (event.type === 'status') {
      const next = (event as { status: { state: string } }).status.state === 'ready';
      if (!next || !ready) flushAllDeferredDetaches();
      if (next && !ready) unreplacedReady = true;
      else if (!next) unreplacedReady = false;
      ready = next;
      return;
    }
    if (event.type !== 'notification') return;
    const { method, params } = (event as { notification: { method: string; params?: unknown } }).notification;
    if (method !== 'ui/openRequested') return;
    const open = params as ({ kind?: unknown; sessionId?: unknown } & Record<string, unknown>) | undefined;
    if (open?.kind !== 'terminal' || typeof open.sessionId !== 'string' || !open.sessionId) return;
    const { kind: _kind, ...request } = open;
    for (const listener of [...runListeners]) listener(request as unknown as DesktopTerminalRunRequest);
  });

  const loadFeed = (): Promise<TerminalFeed> => {
    feedLoading ??= import('./terminal-feed').then(({ createTerminalFeed }) => {
      feed = createTerminalFeed(
        ctx,
        (event, gen) => {
          for (const listener of [...dataListeners]) listener(event, gen);
          const scoped = tabDataListeners.get(event.id);
          if (scoped) {
            for (const listener of [...scoped]) listener(event, gen);
          }
        },
        hasDataConsumer,
        { ready, unreplacedReady },
        carried
      );
      return feed;
    });
    return feedLoading;
  };

  // The activity and size owner are read from the sections the connection holds each time one changes.
  const sectionValue = (name: 'terminalActivity' | 'terminalTabs'): unknown =>
    connection.protocolClient()?.store.section(name, null)?.value;
  const activity = new Map<string, unknown>();
  const owners = new Map<string, TerminalSizeOwner>();
  connection.onStoreChange((change) => {
    const snapshot = change.type === 'appSnapshot';
    if (snapshot || (change.type === 'section' && change.section === 'terminalActivity')) {
      for (const event of terminalActivityChanges(activity, sectionValue('terminalActivity'))) {
        for (const listener of [...activityListeners]) listener(event);
      }
    }
    if (snapshot || (change.type === 'section' && change.section === 'terminalTabs')) {
      const client = connection.protocolClient();
      followCoreTerminals(
        sectionValue('terminalTabs'),
        client?.store.appFeed()?.epoch,
        client?.server?.capabilities?.remote?.terminalNumbers
      );
      // A window never claims a size ('' owns nothing): a phone's grid is followed.
      for (const event of terminalSizeOwnerChanges(owners, sectionValue('terminalTabs'), '')) {
        for (const listener of [...sizeOwnerListeners]) listener(event);
      }
    }
  });

  const subscribeTermData = (listener: (event: TerminalDataEvent, gen?: number) => void): (() => void) => {
    const unsubscribe = listen(dataListeners, listener);
    feed?.flushPending();
    return unsubscribe;
  };
  // Keystrokes and resizes take the fire-and-forget lane, and one sent while the link is down is dropped.
  const notifyOrDrop = (route: ReturnType<typeof routeDesktopNotification>): void => {
    try {
      if (route) connection.notify(route.method, route.params);
    } catch {
      // dropped
    }
  };

  const api: TerminalApi = {
    isTerminalAttached(id: unknown): boolean {
      return typeof id === 'string' && id.length > 0 && feed?.isAttached(id) === true;
    },
    terminalFeedGeneration(id: unknown): number | null {
      return typeof id === 'string' && id.length > 0 && feed ? feed.generation(id) : null;
    },
    terminalSessionGeneration(session: unknown): number | null {
      return session && typeof session === 'object' && feed ? feed.sessionGeneration(session as TerminalSession) : null;
    },
    async termEnsure(
      id: unknown,
      cwd: unknown,
      profile: unknown,
      sizeOrSignal?: unknown,
      signalArg?: unknown
    ): Promise<TerminalSession> {
      const signal = isAbortSignal(sizeOrSignal) ? sizeOrSignal : isAbortSignal(signalArg) ? signalArg : undefined;
      const size = isAbortSignal(sizeOrSignal) ? undefined : sizeOrSignal;
      const requestedId = typeof id === 'string' && id ? id : null;
      let cancelled = false;
      let ensuredId: string | null = null;
      let joinedFeedId: string | null = null;
      let attached = false;
      let keepConsumer = false;
      const entry: InflightEntry = {
        cancel: () => {
          cancelled = true;
        },
      };
      const onAbort = (): void => {
        if (ensuredId) releaseInflight(ensuredId, entry, false, false);
        if (requestedId) releaseInflight(requestedId, entry, false, false);
        if (joinedFeedId) detachOrDeferAbortedTab(joinedFeedId);
      };
      if (signal) {
        if (signal.aborted) throw new TerminalAttachCancelledError(requestedId ?? '');
        signal.addEventListener('abort', onAbort, { once: true });
      }
      if (requestedId) retainInflight(requestedId, entry);
      try {
        // The feed module loads alongside the core's answer, so a first terminal waits for whichever is slower.
        const feedReady = feed ? null : loadFeed();
        feedReady?.catch(() => undefined);
        const { method, params } = routeDesktopOperation('termEnsure', [
          requestedId,
          typeof cwd === 'string' && cwd ? cwd : null,
          typeof profile === 'string' && profile ? profile : null,
          ...(size !== undefined ? [size] : []),
        ]);
        const value = await ctx.call(method, params);
        const live = feed ?? (await (feedReady ?? loadFeed()));
        if (!value || typeof value !== 'object') {
          throw new Error('The service terminal did not return a session.');
        }
        if (cancelled) {
          throw new TerminalAttachCancelledError(requestedId ?? '');
        }
        const ensured = sessionOf(terminalReply(value));
        if (signal?.aborted) {
          // Consumer unmounted before feed attach started: return the ensured id for cleanup without subscribing or marking wanted.
          return ensured;
        }
        if (ensured.id && ensured.id !== requestedId) {
          ensuredId = ensured.id;
          retainInflight(ensuredId, entry);
        }
        // A tab this connection does not read yet, or reads for an earlier terminal of the id, is attached: its output streams from the
        // attach's position, and the attach's replay is the screen up to there; an attach in flight answers for it. A tab already read
        // for this terminal streams as it is.
        joinedFeedId = ensured.id || null;
        const pending = live.joinOrAttach(ensured.id, ensured.terminal);
        if (!pending) {
          const currentGen = live.generation(ensured.id);
          if (currentGen !== null) live.tagSession(ensured, currentGen);
          attached = true;
          keepConsumer = !signal?.aborted && !cancelled;
          return ensured;
        }
        // The shell runs whatever the attach answers, so the ensure answers it: a shell already gone has nothing to stream, and an
        // attach lost with the link leaves the tab to the next link's (a retried ensure without an id would spawn a second shell).
        // A detach/dispose cancellation invalidates the attach and must never return a dead unsubscribed session as a live success.
        const attachedSession = await pending.catch((error: unknown) => {
          if (isTerminalAttachCancelled(error)) throw error;
          return null;
        });
        if (cancelled) {
          throw new TerminalAttachCancelledError(ensured.id);
        }
        attached = attachedSession !== null;
        keepConsumer = !signal?.aborted && !cancelled;
        if (
          !attached &&
          signal?.aborted &&
          ensured.id &&
          !inflightAttaches.has(ensured.id) &&
          !activeConsumers.has(ensured.id)
        ) {
          live.detach(ensured.id);
        }
        if (!attachedSession) return ensured;
        // The attach may be shared with other callers (a warm-up, a concurrent ensure): whether a shell was started is this call's own.
        const { spawned: _spawned, ...shared } = attachedSession;
        const own: TerminalSession = ensured.spawned ? { ...shared, spawned: true } : shared;
        const gen = live.sessionGeneration(attachedSession);
        if (gen !== null) live.tagSession(own, gen);
        return own;
      } finally {
        signal?.removeEventListener('abort', onAbort);
        if (ensuredId) releaseInflight(ensuredId, entry, attached, keepConsumer);
        if (requestedId)
          releaseInflight(requestedId, entry, ensuredId ? false : attached, ensuredId ? false : keepConsumer);
      }
    },
    async termAttach(id: unknown, signalArg?: unknown): Promise<TerminalSession | null> {
      const signal = isAbortSignal(signalArg) ? signalArg : undefined;
      const tab = typeof id === 'string' && id ? id : '';
      let cancelled = false;
      let attached = false;
      const entry: InflightEntry = {
        cancel: () => {
          cancelled = true;
        },
      };
      const onAbort = (): void => {
        if (!tab) return;
        releaseInflight(tab, entry, false, false);
        detachOrDeferAbortedTab(tab);
      };
      if (signal) {
        if (signal.aborted) throw new TerminalAttachCancelledError(tab);
        signal.addEventListener('abort', onAbort, { once: true });
      }
      if (tab) retainInflight(tab, entry);
      try {
        const live = feed ?? (await loadFeed());
        // Cancelled while the feed module loaded: nothing was attached, so there is nothing to undo.
        if (cancelled || signal?.aborted) throw new TerminalAttachCancelledError(tab);
        const session = await live.attach(id as string);
        if (cancelled || signal?.aborted) {
          throw new TerminalAttachCancelledError(tab);
        }
        attached = session !== null;
        return session;
      } finally {
        signal?.removeEventListener('abort', onAbort);
        if (tab) releaseInflight(tab, entry, attached, attached);
      }
    },
    termDetach(id: unknown): void {
      if (typeof id !== 'string' || !id) return;
      if ((inflightAttaches.get(id)?.size ?? 0) > 0) {
        scheduleDeferredDetach(id);
        return;
      }
      clearTabState(id);
      feed?.detach(id);
    },
    handOverTerminal: async (id, read) => (await feed?.handOver(id, read)) ?? null,
    keepTerminal: (id) => feed?.keep(id),
    carryTerminal: (id, terminal) => void carried.set(id, terminal),
    termProfiles: async () => {
      const { method, params } = routeDesktopOperation('termProfiles', []);
      // The profile list is the core's answer as Node gave it.
      return (await ctx.call(method, params)) as Awaited<ReturnType<NonNullable<DesktopApi['termProfiles']>>>;
    },
    termWrite(id: unknown, data: unknown): void {
      notifyOrDrop(routeDesktopNotification('termWrite', [id, data]));
    },
    termResize(id: unknown, cols: unknown, rows: unknown): void {
      notifyOrDrop(routeDesktopNotification('termResize', [id, cols, rows]));
    },
    termAcknowledge(id: unknown, charCount: unknown, gen?: unknown): void {
      feed?.acknowledge(String(id || ''), Number(charCount), typeof gen === 'number' ? gen : undefined);
    },
    async termDispose(id: unknown): Promise<void> {
      const tab = id as string;
      endingTerminal(tab);
      clearTabState(tab);
      evictInflight(tab);
      // A new tab under this id has a feed of its own, which its ensure attaches; an attach in flight is the old tab's.
      feed?.dispose(tab);
      const { method, params } = routeDesktopOperation('termDispose', [tab]);
      await ctx.call(method, params).catch(() => {});
    },
    termFocus(id: unknown, focused: unknown): void {
      if (typeof id !== 'string' || !id) return;
      const { method, params } = routeDesktopOperation('termFocus', [id, focused === true]);
      void ctx.call(method, params).catch(() => {});
    },
    async termActivity(): Promise<TerminalActivityEvent[]> {
      return termActivity(await connection.whenAppSnapshot())
        .map(readTerminalActivityEvent)
        .filter((event): event is TerminalActivityEvent => event !== null);
    },
    subscribeTermData,
    subscribeTabTermData: (id: unknown, listener: (event: TerminalDataEvent, gen?: number) => void) => {
      const tab = typeof id === 'string' && id ? id : '';
      if (!tab) return subscribeTermData(listener);
      let scoped = tabDataListeners.get(tab);
      if (!scoped) {
        scoped = new Set();
        tabDataListeners.set(tab, scoped);
      }
      scoped.add(listener);
      feed?.flushPending(tab);
      return () => {
        scoped.delete(listener);
        if (scoped.size === 0 && tabDataListeners.get(tab) === scoped) tabDataListeners.delete(tab);
      };
    },
    subscribeTermSizeOwner: (listener: (event: TerminalSizeOwnerEvent) => void) => listen(sizeOwnerListeners, listener),
    subscribeTermActivity: (listener: (event: TerminalActivityEvent) => void) => listen(activityListeners, listener),
    onTerminalRunRequested: (listener: (request: DesktopTerminalRunRequest) => void) => listen(runListeners, listener),
  };
  return api;
}
