import type { ProtocolClient, SessionFold } from '../../../../../packages/protocol-client/src/index.ts';
import type { DesktopProtocolStatus, DesktopSectionsSnapshot } from '../../shared/contract-sections.ts';
import { isScopedSectionFeed, SECTION_NAMES } from '../../shared/contract-sections.ts';
import type { DesktopCoreLink } from '../../shared/contract-sections.ts';
import { closedLink, linkOfStatus, UP } from './link-state.ts';
import {
  filterScopedRemovals,
  scopedFeedPush,
  scopedHeldEntries,
  scopedNotificationFeedId,
  scopedRemovalsExcluding,
  scopedSectionUpdate,
  type ScopedFeedRoute,
} from '../../shared/core-lanes/scoped-sections.ts';
import {
  LOGIN_CANCEL_METHODS,
  LOGIN_START_METHODS,
  loginFeedId,
  loginUpdateOf,
} from '../../shared/core-lanes/login-feed.ts';
import type {
  ConnectionClient,
  ConnectionClientEvent,
  ConnectionStoreChange,
  LoginFeedState,
  ProtocolConnection,
  ProtocolWindow,
  ServerRequestAnswer,
} from '../../main/protocol/connection';
import { createLinkLog } from '../../../../../packages/protocol-client/src/link-log.mjs';
import { directError, withDirectErrors } from './errors.ts';

/** `client/activity` is sent at most once per this long (desktop-services.md section 12.3: the rate limit is client-side). */
export const CLIENT_ACTIVITY_MIN_GAP_MS = 60_000;
/** The most sign-in flow feeds one connection keeps once flows have ended; a flow still pending is never let go. */
export const MAX_FOLLOWED_LOGINS = 32;

const isFinalLoginState = (state: unknown): boolean => {
  const name = (state as { state?: unknown } | null)?.state;
  return typeof name === 'string' && name !== 'pending';
};
/** The core answers `invalidParams` for a feed it does not hold; every other failure is the request's own. */
const isAbsentFeed = (error: unknown): boolean => {
  const detail = (error as { detail?: { kind?: unknown; data?: { reason?: unknown } } } | null)?.detail;
  return detail?.kind === 'rpc' && detail.data?.reason === 'invalidParams';
};
/** The core answered the request with a refusal; any other failure (the connection ended first) brought no answer. */
const isRefusal = (error: unknown): boolean =>
  (error as { detail?: { kind?: unknown } } | null)?.detail?.kind === 'rpc';
const toStatus = (state: string): DesktopProtocolStatus => {
  if (state === 'ready' || state === 'closed') return state;
  return 'reconnecting';
};
const listenSet = <T>(listeners: Set<T>, listener: T): (() => void) => {
  listeners.add(listener);
  return () => void listeners.delete(listener);
};

const normalizeDraftProviders = (providers: readonly string[]): string[] => {
  const unique = new Set<string>();
  for (const provider of providers) {
    const trimmed = String(provider || '').trim();
    if (trimmed) unique.add(trimmed);
  }
  return [...unique].sort();
};

const sameStringList = (a: readonly string[], b: readonly string[]): boolean =>
  a.length === b.length && a.every((value, index) => value === b[index]);

/** What a window of this connection hears: the scoped-feed notifications (`fs/changed`, `system/ports/updated`, login
 *  updates), the loss of a sign-in feed, the section changes of the scoped feeds it watches (`push`), and optionally
 *  when a watched scoped feed (`feedLost`) or file watch (`fsWatchLost`) is dropped. */
export type RendererWindow = Pick<ProtocolWindow, 'notification' | 'loginFeedLost' | 'push'> & {
  feedLost?(feedId: string): void;
  fsWatchLost?(watchId: string): void;
};

/** A file call of the window asks for `nodeErrors`: a path beyond the project is refused with Node's plain `Error` text ("Path is outside
 *  the project."), as the window's IPC path showed it, not as the bare permission refusal the core's other callers get. */
export function asNodeErrors(method: string, params: unknown): unknown {
  if (!method.startsWith('projectFs/') || params === null || typeof params !== 'object' || Array.isArray(params))
    return params;
  return { ...(params as Record<string, unknown>), nodeErrors: true };
}

/** A file save over a file that changed is Node's one sentence for it (the core's refusal carries the contents, not the text). */
export const FILE_CHANGED = 'File changed on disk. Reload or keep your edits before saving.';
export function staleSave(method: string, error: unknown): unknown {
  const data = (error as { detail?: { kind?: unknown; data?: { reason?: unknown } } } | null)?.detail;
  return method.startsWith('projectFs/') && data?.kind === 'rpc' && data.data?.reason === 'preconditionFailed'
    ? new Error(FILE_CHANGED, { cause: error })
    : error;
}

/** How one request leaves for the core. The default is the client call; the size-aware sender plugs in here. */
export type Sender = (client: ProtocolClient<SessionFold>, method: string, params: unknown) => Promise<unknown>;
export const plainSender: Sender = (client, method, params) =>
  (client as unknown as { call(method: string, params: unknown): Promise<unknown> }).call(method, params);

export interface RendererConnectionOptions {
  /** Opens the client and performs `initialize`: openDirectClient bound to its bridge. */
  open(): Promise<ProtocolClient<SessionFold>>;
  send?: Sender;
  /** The desktop diagnostics sink (main's log, through the renderer-diagnostic channel) for this connection's life-cycle lines. */
  log?(event: string, fields: Record<string, unknown>): void;
}

/** The lane Picks of ProtocolConnection, plus what the renderer files and ports feeds need. */
export type RendererConnection = Pick<
  ProtocolConnection,
  | 'start'
  | 'reopen'
  | 'ensureOpen'
  | 'onReplaced'
  | 'status'
  | 'snapshot'
  | 'whenSynced'
  | 'whenAppSnapshot'
  | 'attach'
  | 'call'
  | 'client'
  | 'resumeThread'
  | 'unsubscribeThread'
  | 'onStoreChange'
  | 'viewPorts'
  | 'watchFiles'
  | 'unwatchFiles'
  | 'unwatchFeed'
  | 'loginFeed'
  | 'onEvent'
  | 'notify'
  | 'respond'
  | 'pendingServerRequests'
  | 'noteUserInput'
  | 'noteDraftProviders'
  | 'close'
> & {
  watchFeed(window: RendererWindow, feedId: string, options?: { refresh?: boolean }): Promise<{ absent: boolean }>;
  /** The same client with the library types: what the size-aware sender and the blob calls take. */
  protocolClient(): ProtocolClient<SessionFold> | null;
  /** Called when a reopen drops the current client, before the new one is opened: the connection is `reconnecting`. */
  onReopening(listener: () => void): () => void;
  /** Replaces how a request leaves (see Sender). */
  setSender(send: Sender): void;
  /** How far the connection is from up (the ladder's attempt) and, once it is closed, why. */
  link(): DesktopCoreLink;
  /** Called after every change of `status` or `link`, whatever caused it (the ladder, a reopen, a failed open): the one source of
   *  what the window shows of the connection. */
  onState(listener: () => void): () => void;
};

export function createRendererConnection({
  open,
  send: initialSend,
  log,
}: RendererConnectionOptions): RendererConnection {
  let sender: Sender = initialSend ?? plainSender;
  const note = createLinkLog(log);
  const windows = new Set<RendererWindow>();
  const portViewers = new Set<RendererWindow>();
  const eventListeners = new Set<(event: ConnectionClientEvent) => void>();
  const storeListeners = new Set<(change: ConnectionStoreChange) => void>();
  const replacedListeners = new Set<() => void>();
  const reopeningListeners = new Set<() => void>();
  const stateListeners = new Set<() => void>();
  const publishState = (): void => {
    for (const listener of [...stateListeners]) listener();
  };
  const fsWatches = new Map<
    string,
    // `asking`: the watch's own `fs/watch` has no answer yet.
    { window: RendererWindow; params: { watchId: string } & Record<string, unknown>; asking: boolean }
  >();
  const loginFeeds = new Map<string, LoginFeedState>();
  // Scoped feeds that carry sections (`media:<jobId>`), by feed id: who watches them and the sections each holds. The
  // client's store folds no scoped feed, so this connection folds them (scopedSectionUpdate) and pushes the changes.
  const feedWatches = new Map<string, ScopedFeedRoute<RendererWindow>>();
  let raw: ProtocolClient<SessionFold> | null = null;
  let client: ConnectionClient | null = null;
  let status: DesktopProtocolStatus = 'reconnecting';
  let link: DesktopCoreLink = UP;
  let unsubscribeClient: (() => void) | null = null;
  let unsubscribeStore: (() => void) | null = null;
  let closedByOwner = false;
  /** Whether a client was ever open: before that, the window is waiting for its first open. */
  let everOpened = false;
  // The newest start or reopen owns the client: every handler of a client checks it still holds its number.
  let epoch = 0;
  let newest: Promise<void> | null = null;
  let inflight: Promise<void> | null = null;
  let lastActivityAt = Number.NEGATIVE_INFINITY;
  let draftProviders: readonly string[] = [];
  let sentDraftProviders: readonly string[] | null = null;
  const syncDraftProviders = (target: ConnectionClient): void => {
    if (status !== 'ready' || target !== client) return;
    if (sentDraftProviders !== null && sameStringList(sentDraftProviders, draftProviders)) return;
    if (sentDraftProviders === null && draftProviders.length === 0) return;
    target.notify('client/draftRoute', { providers: [...draftProviders] });
    sentDraftProviders = draftProviders;
  };
  let syncedSettled = true;
  let resolveSynced!: () => void;
  let rejectSynced!: (error: unknown) => void;
  let synced!: Promise<void>;
  let appSnapshotSettled = true;
  let resolveAppSnapshot!: (live: ConnectionClient) => void;
  let rejectAppSnapshot!: (error: unknown) => void;
  let appSnapshot!: Promise<ConnectionClient>;

  const track = (run: Promise<void>): Promise<void> => {
    inflight = run;
    const settled = (): void => {
      if (inflight === run) inflight = null;
    };
    run.then(settled, settled);
    return run;
  };
  const pendingSync = (): void => {
    if (!syncedSettled) return;
    syncedSettled = false;
    synced = new Promise<void>((resolve, reject) => {
      resolveSynced = resolve;
      rejectSynced = reject;
    });
    synced.catch(() => undefined);
  };
  const settleSynced = (error?: unknown): void => {
    syncedSettled = true;
    if (error === undefined) resolveSynced();
    else rejectSynced(error);
    publishState();
  };
  const pendingAppSnapshot = (): void => {
    if (!appSnapshotSettled) return;
    appSnapshotSettled = false;
    appSnapshot = new Promise<ConnectionClient>((resolve, reject) => {
      resolveAppSnapshot = resolve;
      rejectAppSnapshot = reject;
    });
    appSnapshot.catch(() => undefined);
  };
  const settleAppSnapshot = (live?: ConnectionClient, error?: unknown): void => {
    if (appSnapshotSettled) return;
    appSnapshotSettled = true;
    if (live !== undefined) resolveAppSnapshot(live);
    else rejectAppSnapshot(error);
  };
  pendingSync();
  pendingAppSnapshot();

  const snapshotOf = (live: ConnectionClient | null): DesktopSectionsSnapshot => {
    if (!live) return { status, link, entries: [] };
    const { store } = live;
    // The store folds no scoped feed: what the watched feeds hold is part of the window's state, so a mirror replaced
    // from this snapshot keeps it (the main connection put it into the replace itself).
    const held = scopedHeldEntries(feedWatches.values());
    return {
      status,
      link,
      entries: [...SECTION_NAMES.flatMap((name) => store.sections(name)), ...held],
      epoch: store.appFeed()?.epoch,
    };
  };

  const connected = (): ConnectionClient => {
    if (!client) throw new Error('The core connection is not open.');
    return client;
  };
  /** A request made while the connection is not open waits for the open in flight and fails with its error; with none in flight
   *  (the first open failed, or the connection ended for good) it opens the connection anew, once for every caller waiting. */
  const connectedAfterFirstOpen = async (): Promise<ConnectionClient> => {
    if ((!client || status === 'closed') && !closedByOwner) {
      // The open in flight settles `synced` (a close ends it too); with none in flight the connection is opened anew.
      if (inflight) await synced;
      else await connection.ensureOpen();
    }
    return connected();
  };
  /** A request to the open client, through the sender. */
  const request = async (method: string, params: unknown): Promise<unknown> => {
    await connectedAfterFirstOpen();
    return sender(raw as ProtocolClient<SessionFold>, method, params);
  };

  const loseLoginFeed = (flowId: string, feed: LoginFeedState): void => {
    if (feed.lost) return;
    feed.lost = true;
    for (const window of [...windows]) window.loginFeedLost(flowId);
  };
  const unfollowLogin = (flowId: string): void => {
    if (!loginFeeds.delete(flowId)) return;
    if (client) void client.call('feed/unsubscribe', { feedId: loginFeedId(flowId) }).catch(() => undefined);
  };
  const followLogin = async (live: ConnectionClient, flowId: string): Promise<void> => {
    const feed: LoginFeedState = { state: null, lost: false };
    loginFeeds.set(flowId, feed);
    for (const [oldest, held] of [...loginFeeds]) {
      if (loginFeeds.size <= MAX_FOLLOWED_LOGINS) break;
      if (isFinalLoginState(held.state)) unfollowLogin(oldest);
    }
    try {
      await live.call('feed/subscribe', { feedId: loginFeedId(flowId) });
    } catch {
      loseLoginFeed(flowId, feed);
    }
  };
  const unwatchQuietly = (watchId: string): void => {
    fsWatches.delete(watchId);
    if (client) void client.call('fs/unwatch', { watchId }).catch(() => undefined);
  };
  /** The scoped feeds do not survive the socket: send again what live owners still want. */
  const restoreScopedFeeds = (restored: ConnectionClient): void => {
    const owner = epoch;
    const attempted = { fsWatches: fsWatches.size, feeds: feedWatches.size, ports: portViewers.size > 0 ? 1 : 0 };
    note('core-scoped-feeds-restore-started', { epoch: owner, attempted });
    // What each request came to: succeeded, the core no longer has it (lost), or failed for another reason.
    const settled = { restored: 0, lost: 0, failed: 0 };
    const tally: Array<Promise<unknown>> = [];
    for (const [watchId, entry] of [...fsWatches]) {
      // A request held for this ready goes out on this connection itself: a second one would be refused as a duplicate id.
      if (entry.asking) continue;
      tally.push(
        restored.call('fs/watch', entry.params).then(
          () => {
            settled.restored += 1;
          },
          (error: unknown) => {
            // Only a watch the core refused is gone; one whose request found no answer is sent again at the next ready.
            if (!isRefusal(error)) {
              settled.failed += 1;
              return;
            }
            if (owner === epoch && fsWatches.get(watchId) === entry) {
              fsWatches.delete(watchId);
              entry.window.fsWatchLost?.(watchId);
            }
            settled.lost += 1;
          }
        )
      );
    }
    if (portViewers.size > 0) {
      tally.push(
        restored.call('system/ports/subscribe', {}).then(
          () => {
            settled.restored += 1;
          },
          () => {
            settled.failed += 1;
          }
        )
      );
    }
    for (const [feedId, route] of [...feedWatches]) {
      route.snapshotApplied = false;
      for (const window of [...route.windows]) window.push(scopedFeedPush([], { feedId, event: 'reset' }));
      tally.push(
        restored.call('feed/subscribe', { feedId }).then(
          () => {
            settled.restored += 1;
          },
          (error: unknown) => {
            // Only a feed the core does not hold is gone; any other failure keeps what the windows hold and tells them.
            if (isAbsentFeed(error)) {
              settled.lost += 1;
              if (feedWatches.get(feedId) === route) dropFeed(feedId);
              return;
            }
            settled.failed += 1;
            const message = error instanceof Error ? error.message : String(error);
            if (feedWatches.get(feedId) === route) {
              for (const window of [...route.windows]) window.push({ kind: 'feedError', feedId, message });
            }
          }
        )
      );
    }
    void Promise.allSettled(tally).then(() =>
      note('core-scoped-feeds-restore-settled', { epoch: owner, attempted, ...settled })
    );
  };
  const otherRoutesFor = (window: RendererWindow, excludeFeedId: string): ScopedFeedRoute<RendererWindow>[] => {
    const routes: ScopedFeedRoute<RendererWindow>[] = [];
    for (const [id, route] of feedWatches) {
      if (id !== excludeFeedId && route.windows.has(window)) routes.push(route);
    }
    return routes;
  };
  /** Forgets a feed the core no longer has and removes the sections it held from its watchers unless another watched feed holds them. */
  const dropFeed = (feedId: string, skipNotifyWindow?: RendererWindow): void => {
    const route = feedWatches.get(feedId);
    feedWatches.delete(feedId);
    if (!route) return;
    for (const window of [...route.windows]) {
      const changes = scopedRemovalsExcluding(route, otherRoutesFor(window, feedId));
      if (window !== skipNotifyWindow) {
        window.push(scopedFeedPush(changes, { feedId, event: 'absent' }));
        window.feedLost?.(feedId);
      } else if (changes.length) {
        window.push({ kind: 'sections', changes });
      }
    }
  };
  const watchFeed = async (
    window: RendererWindow,
    feedId: string,
    options?: { refresh?: boolean }
  ): Promise<{ absent: boolean }> => {
    const refresh = options?.refresh === true;
    const before = feedWatches.get(feedId);
    let live: ConnectionClient;
    try {
      live = await connectedAfterFirstOpen();
    } catch (error) {
      if (refresh && before && feedWatches.get(feedId) === before) dropFeed(feedId, window);
      throw error;
    }
    const known = feedWatches.get(feedId);
    if (known && !refresh) {
      known.windows.add(window);
      const changes = [...known.held.values()].map((entry) => ({ section: entry.section, key: entry.key, entry }));
      if (changes.length || known.snapshotApplied) {
        window.push(scopedFeedPush(changes, known.snapshotApplied ? { feedId, event: 'snapshot' } : undefined));
      }
      return { absent: false };
    }
    const route: ScopedFeedRoute<RendererWindow> = known
      ? { windows: new Set([...known.windows, window]), held: known.held, snapshotApplied: false }
      : { windows: new Set([window]), held: new Map(), snapshotApplied: false };
    feedWatches.set(feedId, route);
    try {
      await live.call('feed/subscribe', { feedId });
      if (feedWatches.get(feedId) !== route && !feedWatches.has(feedId)) {
        void live.call('feed/unsubscribe', { feedId }).catch(() => undefined);
      }
      return { absent: false };
    } catch (error) {
      if (feedWatches.get(feedId) === route) dropFeed(feedId, window);
      if (isAbsentFeed(error)) return { absent: true };
      throw directError(error);
    }
  };
  const leaveFeed = (window: RendererWindow, feedId: string): ScopedFeedRoute<RendererWindow> | undefined => {
    const route = feedWatches.get(feedId);
    if (!route?.windows.delete(window)) return undefined;
    if (route.windows.size === 0) {
      feedWatches.delete(feedId);
      if (client) void client.call('feed/unsubscribe', { feedId }).catch(() => undefined);
    }
    return route;
  };
  const viewPorts = async (window: RendererWindow, viewing: boolean): Promise<void> => {
    const wasViewed = portViewers.size > 0;
    if (viewing) portViewers.add(window);
    else portViewers.delete(window);
    const isViewed = portViewers.size > 0;
    if (isViewed === wasViewed) return;
    // Before the first open (the window renders while it opens) the request waits for the open in flight; after it, as before.
    if (!client && !everOpened && inflight) await synced.catch(() => undefined);
    await withDirectErrors(connected().call(isViewed ? 'system/ports/subscribe' : 'system/ports/unsubscribe', {}));
  };
  /** Routes one core notification: sign-in flow state, every window's listener, and the scoped feed it belongs to. */
  const receiveNotification = (notification: { method: string; params?: unknown; feed?: { id: string } }): void => {
    const { method, params } = notification;
    const login = loginUpdateOf(method, params);
    const followed = login ? loginFeeds.get(login.flowId) : undefined;
    if (login && followed) followed.state = login.state;
    for (const window of [...windows]) window.notification(method, params);
    const feedId = scopedNotificationFeedId(notification);
    const route = feedId === undefined ? undefined : feedWatches.get(feedId);
    if (!route || feedId === undefined) return;
    if (method === 'feed/closed' || method === 'feed/ended') {
      dropFeed(feedId);
      return;
    }
    const { changes, snapshot } = scopedSectionUpdate(route, method, params);
    if (!changes.length && !snapshot) return;
    for (const window of [...route.windows]) {
      const windowChanges = filterScopedRemovals(changes, otherRoutesFor(window, feedId));
      if (windowChanges.length || snapshot) {
        window.push(scopedFeedPush(windowChanges, snapshot ? { feedId, event: 'snapshot' } : undefined));
      }
    }
  };
  /** Drops the current client and what is bound to it; windows and watches stay. The followed sign-in flows are lost:
   *  their feeds ended with the client, and unsubscribing first keeps its closing from reaching them. */
  const release = async (next: DesktopProtocolStatus): Promise<void> => {
    unsubscribeClient?.();
    unsubscribeStore?.();
    unsubscribeClient = null;
    unsubscribeStore = null;
    sentDraftProviders = null;
    for (const [flowId, feed] of loginFeeds) loseLoginFeed(flowId, feed);
    const closing = client;
    client = null;
    raw = null;
    status = next;
    await closing?.close().catch(() => undefined);
  };

  /** Opens a client for the owner `mine`. False when a newer owner took over meanwhile (the client is closed). */
  const handshake = async (mine: number): Promise<boolean> => {
    const opened = await open();
    const loose = opened as unknown as ConnectionClient;
    if (mine !== epoch) {
      await loose.close().catch(() => undefined);
      return false;
    }
    raw = opened;
    client = loose;
    everOpened = true;
    status = toStatus(loose.status.state);
    sentDraftProviders = null;
    const owns = (): boolean => mine === epoch && client === loose;
    let subscribed = false;
    let snapshotFolded = false;
    unsubscribeStore = loose.store.subscribe((change) => {
      if (!owns()) return;
      for (const listener of [...storeListeners]) listener(change);
      if (!owns()) return;
      if (change.type === 'appSnapshot') {
        snapshotFolded = true;
        if (subscribed) settleAppSnapshot(loose);
      }
      // A refused restore leaves the client open without the app feed: no snapshot will come.
      else if (change.type === 'subscription' && change.feedId === 'app' && change.state === 'lost')
        settleAppSnapshot(undefined, new Error('The app subscription was lost.'));
    });
    unsubscribeClient = loose.on((event) => {
      if (!owns()) return;
      for (const listener of [...eventListeners]) listener(event);
      if (!owns()) return;
      if (event.type === 'status') {
        const next = toStatus((event as { status: { state: string } }).status.state);
        const wasReady = status === 'ready';
        status = next;
        link = linkOfStatus((event as { status: { state: string; attempt?: number; reason?: unknown } }).status);
        if (next === 'ready' && !wasReady) {
          restoreScopedFeeds(loose);
          syncDraftProviders(loose);
        }
        if (next !== 'ready') {
          for (const route of feedWatches.values()) route.snapshotApplied = false;
          sentDraftProviders = null;
          for (const [flowId, feed] of loginFeeds) loseLoginFeed(flowId, feed);
        }
        if (subscribed && next === 'closed') settleAppSnapshot(undefined, new Error('The core connection is closed.'));
        publishState();
      } else if (event.type === 'notification') {
        receiveNotification(
          (event as { notification: { method: string; params?: unknown; feed?: { id: string } } }).notification
        );
      }
    });
    await loose.subscribeApp();
    if (!owns()) return false;
    subscribed = true;
    syncDraftProviders(loose);
    if (snapshotFolded) settleAppSnapshot(loose);
    else if (status === 'closed') settleAppSnapshot(undefined, new Error('The core connection is closed.'));
    return true;
  };
  /** What a caller superseded by a newer open gets: that open outcome. */
  const supersededBy = async (): Promise<void> => {
    await newest;
  };
  const connect = async (mine: number): Promise<void> => {
    try {
      if (!(await handshake(mine))) await supersededBy();
    } catch (error) {
      if (mine !== epoch) return supersededBy();
      await release('closed');
      link = closedLink(error);
      throw error;
    }
  };

  const connection: RendererConnection = {
    get status() {
      return status;
    },
    whenSynced: () => synced,
    whenAppSnapshot: () => appSnapshot.then((live) => snapshotOf(live)),
    start() {
      if (client) return Promise.resolve();
      if (inflight) return inflight;
      const mine = ++epoch;
      pendingAppSnapshot();
      return track(
        (async (): Promise<void> => {
          try {
            await connect(mine);
          } catch (error) {
            if (mine === epoch) {
              settleSynced(error);
              settleAppSnapshot(undefined, error);
            }
            throw error;
          }
          if (mine === epoch) settleSynced();
        })()
      );
    },
    ensureOpen() {
      if (inflight) return inflight;
      if (client && status === 'ready') return Promise.resolve();
      return connection.reopen();
    },
    reopen() {
      if (closedByOwner) return Promise.reject(new Error('The core connection is closed.'));
      const mine = ++epoch;
      note('core-connection-replace', { epoch: mine, status, hadClient: client !== null });
      pendingSync();
      pendingAppSnapshot();
      const run = (async (): Promise<void> => {
        await release('reconnecting');
        link = UP;
        if (mine !== epoch) return supersededBy();
        for (const listener of [...reopeningListeners]) listener();
        publishState();
        try {
          await connect(mine);
        } catch (error) {
          if (mine === epoch) {
            settleSynced(error);
            settleAppSnapshot(undefined, error);
          }
          throw error;
        }
        if (mine !== epoch) return;
        if (client) restoreScopedFeeds(client);
        settleSynced();
        for (const listener of [...replacedListeners]) listener();
      })();
      newest = run;
      return track(run);
    },
    onState: (listener) => listenSet(stateListeners, listener),
    onReopening: (listener) => listenSet(reopeningListeners, listener),
    onReplaced: (listener) => listenSet(replacedListeners, listener),
    snapshot: () => snapshotOf(client),
    attach(window) {
      windows.add(window);
      return () => {
        windows.delete(window);
        for (const [watchId, owner] of [...fsWatches]) if (owner.window === window) unwatchQuietly(watchId);
        if (portViewers.has(window)) void viewPorts(window, false).catch(() => undefined);
        for (const feedId of [...feedWatches.keys()]) leaveFeed(window, feedId);
      };
    },
    async watchFiles(window, params) {
      await connectedAfterFirstOpen();
      // The owner is recorded before the request goes out: the watch is released with the window whether or not the core has answered.
      const entry = { window, params, asking: true };
      fsWatches.set(params.watchId, entry);
      try {
        const answer = await withDirectErrors(request('fs/watch', params));
        entry.asking = false;
        return answer;
      } catch (error) {
        if (fsWatches.get(params.watchId) === entry) fsWatches.delete(params.watchId);
        throw error;
      }
    },
    async unwatchFiles(watchId) {
      fsWatches.delete(watchId);
      return withDirectErrors(connected().call('fs/unwatch', { watchId }));
    },
    viewPorts,
    watchFeed,
    async unwatchFeed(window, feedId) {
      const route = leaveFeed(window, feedId);
      const changes = route ? scopedRemovalsExcluding(route, otherRoutesFor(window, feedId)) : [];
      if (changes.length) window.push({ kind: 'sections', changes });
    },
    async call(method, params) {
      if (method === 'feed/subscribe' || method === 'feed/unsubscribe') {
        // The window's own feed methods (the window IPC branch): a feed that carries sections is this connection's to
        // follow so the window gets its sections; no other feed is the window's to open.
        const feedId = (params as { feedId?: unknown } | null)?.feedId;
        const [window] = windows;
        if (!isScopedSectionFeed(feedId) || !window) throw new Error('This feed is not available to the window.');
        return method === 'feed/subscribe'
          ? connection.watchFeed(window, feedId)
          : connection.unwatchFeed(window, feedId);
      }
      const live = await connectedAfterFirstOpen();
      const reply = await withDirectErrors(
        request(method, asNodeErrors(method, params)).catch((error: unknown) => {
          throw staleSave(method, error);
        })
      );
      const flow = (LOGIN_START_METHODS.has(method) ? reply : params) as { flowId?: unknown } | null;
      if (typeof flow?.flowId === 'string' && flow.flowId) {
        if (LOGIN_START_METHODS.has(method)) await followLogin(live, flow.flowId);
        else if (LOGIN_CANCEL_METHODS.has(method)) unfollowLogin(flow.flowId);
      }
      return reply;
    },
    client: () => client,
    protocolClient: () => raw,
    link: () => link,
    setSender(send) {
      sender = send;
    },
    async resumeThread(threadId, window) {
      return withDirectErrors((await connectedAfterFirstOpen()).resumeThread(threadId, window));
    },
    async unsubscribeThread(threadId) {
      return withDirectErrors((await connectedAfterFirstOpen()).unsubscribeThread(threadId));
    },
    onStoreChange: (listener) => listenSet(storeListeners, listener),
    loginFeed(flowId) {
      const feed = loginFeeds.get(flowId);
      return feed ? { ...feed } : { state: null, lost: true };
    },
    onEvent: (listener) => listenSet(eventListeners, listener),
    notify: (method, params) => connected().notify(method, params),
    respond: (id: string | number, answer: ServerRequestAnswer) => connected().respond(id, answer),
    pendingServerRequests: () => client?.pendingServerRequests() ?? [],
    noteUserInput(at) {
      if (!client || status !== 'ready') return;
      if (at - lastActivityAt < CLIENT_ACTIVITY_MIN_GAP_MS) return;
      lastActivityAt = at;
      client.notify('client/activity', { at });
    },
    noteDraftProviders(providers) {
      draftProviders = normalizeDraftProviders(providers);
      if (client && status === 'ready') syncDraftProviders(client);
    },
    async close() {
      unsubscribeClient?.();
      unsubscribeStore?.();
      windows.clear();
      portViewers.clear();
      fsWatches.clear();
      feedWatches.clear();
      loginFeeds.clear();
      replacedListeners.clear();
      reopeningListeners.clear();
      stateListeners.clear();
      storeListeners.clear();
      eventListeners.clear();
      draftProviders = [];
      sentDraftProviders = null;
      closedByOwner = true;
      epoch += 1;
      newest = null;
      if (!syncedSettled) settleSynced(new Error('The core connection is closed.'));
      if (!appSnapshotSettled) settleAppSnapshot(undefined, new Error('The core connection is closed.'));
      const closing = client;
      client = null;
      raw = null;
      status = 'closed';
      await closing?.close();
    },
  };
  return connection;
}
