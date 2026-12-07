import type {
  DesktopProtocolStatus,
  DesktopSectionEntry,
  DesktopSectionsPush,
  DesktopSectionsSnapshot,
} from '../../shared/contract-sections';
import { SECTION_NAMES } from '../../shared/contract-sections';
import { createLinkLog } from '../../../../../packages/protocol-client/src/link-log.mjs';
import {
  createLoginFollower,
  loginUpdateOf,
  LOGIN_CANCEL_METHODS,
  LOGIN_START_METHODS,
  MAX_FOLLOWED_LOGINS,
  type LoginFeedState,
} from './login-feed';
import {
  filterScopedRemovals,
  scopedFeedPush,
  scopedNotificationFeedId,
  scopedRemovalsExcluding,
  scopedSectionUpdate,
  type ScopedFeedRoute,
} from './scoped-sections';

export { MAX_FOLLOWED_LOGINS, SECTION_NAMES };
export type { LoginFeedState };

/** `client/activity` is sent at most once per this long (desktop-services.md §12.3: rate limit is client-side). */
export const CLIENT_ACTIVITY_MIN_GAP_MS = 60_000;

/** The part of the client library's `FoldStore` the connection reads. */
export interface ConnectionStore {
  section(section: string, key?: string | null): DesktopSectionEntry | undefined;
  sections(section: string): readonly DesktopSectionEntry[];
  subscribe(listener: (change: ConnectionStoreChange) => void): () => void;
  /** The app feed the store was last folded from (its epoch changes when the core restarts). */
  appFeed(): { readonly epoch: string } | undefined;
}

/** What the connection needs from the client library's `ProtocolClient`. */
export interface ConnectionClient {
  readonly store: ConnectionStore;
  readonly status: { readonly state: string };
  call(method: string, params: unknown): Promise<unknown>;
  notify(method: string, params: unknown): void;
  subscribeApp(): Promise<void>;
  /** `thread/resume` as the library sends it: the thread is folded from then on and resumed again after a reconnect. */
  resumeThread(threadId: string, window: unknown): Promise<unknown>;
  /** `thread/unsubscribe`; the library drops the thread's fold. */
  unsubscribeThread(threadId: string): Promise<void>;
  respond(id: string | number, answer: ServerRequestAnswer): void;
  /** The server requests this client holds, the ones its core offers every eligible connection (the library's
   *  `isOfferedRequest`): added when it asks, removed when it resolves the ask, all dropped with the socket. A capability's
   *  request (`host/*`, `model/proxy/execute`) is not held: its handler's answer ends it. */
  pendingServerRequests(): ReadonlyArray<{
    readonly id: string | number;
    readonly method: string;
    readonly params: unknown;
  }>;
  /** One binary X17 frame; present when the library's transport supports the host media lane. */
  sendBinary?(frame: Uint8Array): void;
  on(listener: (event: ConnectionClientEvent) => void): () => void;
  close(): Promise<void>;
}

export type ServerRequestAnswer =
  | { readonly result: unknown }
  | { readonly error: { readonly code: number; readonly message: string; readonly data?: unknown } };

export type ConnectionClientEvent =
  | { readonly type: 'status'; readonly status: { readonly state: string } }
  | {
      readonly type: 'notification';
      readonly notification: {
        readonly method: string;
        readonly params?: unknown;
        readonly feed?: { readonly id: string };
      };
    }
  | {
      readonly type: 'serverRequest';
      readonly request: { readonly id: string | number; readonly method: string; readonly params: unknown };
    }
  | { readonly type: 'serverRequestResolved'; readonly params: { readonly requestId?: string | number } }
  | { readonly type: string };

/** A change of the open client's store (the library's `StoreChange`): a folded thread, a section, the app snapshot, a
 *  subscription restored or lost. */
export interface ConnectionStoreChange {
  readonly type: string;
  readonly threadId?: string;
  readonly replayComplete?: true;
  readonly section?: string;
  readonly key?: string | null;
  readonly feedId?: string;
  readonly state?: string;
}

export interface ProtocolConnectionOptions {
  /** Opens the transport and performs `initialize`; the library's `connect` bound to this target. */
  open(): Promise<ConnectionClient>;
  /** The desktop diagnostics sink for this connection's life-cycle lines (replacement, status, restored feeds). */
  log?(event: string, fields: Record<string, unknown>): void;
}

/** A window of this connection: where pushes are delivered. */
export interface ProtocolWindow {
  push(push: DesktopSectionsPush): void;
  /** A scoped-feed notification of this connection (`fs/changed`, `system/ports/updated`). */
  notification(method: string, params: unknown): void;
  /** The feed of a sign-in flow this connection followed can no longer deliver (it could not be subscribed, or the
   *  link went down): the flow's progress will not arrive. */
  loginFeedLost(flowId: string): void;
}

export interface ProtocolConnection {
  start(): Promise<void>;
  /** Replaces the client with a new one opened against the endpoint as it is now (the client library's terminal
   *  states, a refused version or a closed client, end its redial loop for good; a dial that follows the user's
   *  reconnect or a restarted core must not reuse it). The windows, watches and port views stay; they are sent the
   *  new client's whole store and the scoped feeds again. Rejects with the handshake's own error. A reopen while
   *  another is in flight supersedes it: the older one's client is closed unused and its caller gets the newest
   *  reopen's outcome. The followed sign-in flows end as lost (their feeds do not survive the client). */
  reopen(): Promise<void>;
  /** The user's reconnect: leaves a live (`ready`) client alone, joins a start or reopen in flight, and otherwise
   *  reopens. A client the automatic recovery restored meanwhile is neither closed nor its calls rejected. */
  ensureOpen(): Promise<void>;
  /** Called after a reopen has attached the new client: whatever a caller subscribed through `call` (the resumed
   *  threads) belongs to the old client and is sent again here. Returns the removal. */
  onReplaced(listener: () => void): () => void;
  readonly status: DesktopProtocolStatus;
  snapshot(): DesktopSectionsSnapshot;
  /** Settles when the connect handshake (`start` or `reopen`: open, `initialize`, and the `app/subscribe` reply) has
   *  answered: resolved then, rejected with the handshake's own error when it failed. Callers that only need an open
   *  client wait here; there is no timeout of its own. */
  whenSynced(): Promise<void>;
  /** Resolves with the held sections snapshot of the client whose first `app/snapshot` has folded (reset on `reopen`),
   *  or rejects with the handshake/close error if the connection fails or closes first. Section readers wait here so
   *  they never read an empty store before the first snapshot folds. */
  whenAppSnapshot(): Promise<DesktopSectionsSnapshot>;
  /** Registers a window; returns its removal. A window attached after `start` is told the current status. */
  attach(window: ProtocolWindow): () => void;
  call(method: string, params: unknown): Promise<unknown>;
  /** The client that is open now: what folds the threads this connection follows (the session lane reads a thread's
   *  state from it). Null while none is open. */
  client(): ConnectionClient | null;
  /** Follows a thread through the library (`ConnectionClient.resumeThread`). A `thread/resume` sent with `call` is not
   *  folded: the library drops the feed of a thread it was not asked to follow. */
  resumeThread(threadId: string, window: unknown): Promise<unknown>;
  unsubscribeThread(threadId: string): Promise<void>;
  /** Every change of the open client's store, whichever client that is: the listeners stay across a reopen. Returns
   *  the removal. */
  onStoreChange(listener: (change: ConnectionStoreChange) => void): () => void;
  /** The core samples listening ports only while someone views them (U-DS4): the first viewer subscribes, the last
   *  one leaving unsubscribes. After a reconnect the subscription is sent again while viewers remain. */
  viewPorts(window: ProtocolWindow, viewing: boolean): Promise<void>;
  /** `fs/watch` for `window`: its owner is recorded before the request goes out, so the watch is released with the
   *  window even when the answer is late, and it is sent again after a reconnect. `params.watchId` is unique per
   *  connection. A failed request forgets the watch. */
  watchFiles(window: ProtocolWindow, params: { watchId: string } & Record<string, unknown>): Promise<unknown>;
  unwatchFiles(watchId: string): Promise<unknown>;
  /** `feed/subscribe` of a scoped feed that carries sections (`media:<jobId>`) for `window`. What the feed delivers reaches
   *  every window watching it as ordinary section changes, so the window's mirror holds it like an app section; a window
   *  that starts watching a feed another one already holds is given what the feed holds now. The first watcher subscribes
   *  and the last one leaving unsubscribes; the feeds are sent again after a reconnect. `absent`: the core has no such feed
   *  (a job it no longer holds). Any other failure of the request rejects. */
  watchFeed(window: ProtocolWindow, feedId: string): Promise<{ absent: boolean }>;
  /** The window stops watching: the sections the feed held are removed from its mirror. */
  unwatchFeed(window: ProtocolWindow, feedId: string): Promise<void>;
  /** The feed of a sign-in flow this connection started (`call` of a login start subscribes `login:<flowId>`): what it
   *  last delivered, and whether it was lost. A window reads it when it starts to listen, so a frame or a loss that
   *  came before its listener is not missed. A flow this connection does not follow has no feed: lost. */
  loginFeed(flowId: string): LoginFeedState;
  /** Main's own read of a section (the computer pill, nothing in a window): called with the current entry after each
   *  change of `section`, `undefined` once removed. Valid before and after `start`. */
  watchSection(section: string, listener: (entry: DesktopSectionEntry | undefined) => void): () => void;
  /** Raw client events for the host role (server requests and non-section notifications). Returns the removal. */
  onEvent(listener: (event: ConnectionClientEvent) => void): () => void;
  notify(method: string, params: unknown): void;
  respond(id: string | number, answer: ServerRequestAnswer): void;
  /** The requests the live client holds: the ones its core offers every eligible connection (the approvals) and has not
   *  resolved; none while no client is open. A capability's request (`host/*`, `model/proxy/execute`) is asked but not
   *  listed: its handler's answer ends it. The set belongs to the client, so a request of a closed or replaced client is
   *  never in it and an answer never crosses clients. */
  pendingServerRequests(): ReturnType<ConnectionClient['pendingServerRequests']>;
  sendBinary(frame: Uint8Array): void;
  /** The user operated this app (`input` event). Sends `client/activity` unless one went out within the minute. */
  noteUserInput(at: number): void;
  /** The ACP providers demanded by currently visible New Task drafts (`client/draftRoute`). */
  noteDraftProviders(providers: readonly string[]): void;
  close(): Promise<void>;
}

/** The core answers `invalidParams` for a feed it does not hold; every other failure is the request's own. */
const isAbsentFeed = (error: unknown): boolean => {
  const detail = (error as { detail?: { kind?: unknown; data?: { reason?: unknown } } } | null)?.detail;
  return detail?.kind === 'rpc' && detail.data?.reason === 'invalidParams';
};

const toStatus = (state: string): DesktopProtocolStatus =>
  state === 'ready' || state === 'closed' ? state : 'reconnecting';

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

export function createProtocolConnection({ open, log }: ProtocolConnectionOptions): ProtocolConnection {
  /** One line to the desktop diagnostics log (`link-log.mjs`): which owner (epoch) and what the connection did; never frames. */
  const note = createLinkLog(log);
  const windows = new Set<ProtocolWindow>();
  const portViewers = new Set<ProtocolWindow>();
  const eventListeners = new Set<(event: ConnectionClientEvent) => void>();
  const storeListeners = new Set<(change: ConnectionStoreChange) => void>();
  const sectionWatchers = new Map<string, Set<(entry: DesktopSectionEntry | undefined) => void>>();
  const fsWatches = new Map<
    string,
    { window: ProtocolWindow; params: { watchId: string } & Record<string, unknown> }
  >();
  // Scoped feeds that carry sections, by feed id: who watches them and the sections each holds.
  const feedWatches = new Map<string, ScopedFeedRoute<ProtocolWindow>>();
  let unsubscribeStore: (() => void) | null = null;
  let client: ConnectionClient | null = null;
  let status: DesktopProtocolStatus = 'reconnecting';
  let closedByOwner = false;
  // The owner of the client's lifetime is the newest open or reopen: every client it opened, and every handler of
  // that client, checks it still holds this number before it touches anything here.
  let epoch = 0;
  let newest: Promise<void> | null = null;
  // The start or reopen that has not settled yet; `ensureOpen` joins it instead of opening another client.
  let inflight: Promise<void> | null = null;
  const track = (run: Promise<void>): Promise<void> => {
    inflight = run;
    const settled = (): void => {
      if (inflight === run) inflight = null;
    };
    run.then(settled, settled);
    return run;
  };
  const replacedListeners = new Set<() => void>();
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
  let unsubscribeClient: (() => void) | null = null;
  let resolveSynced!: () => void;
  let rejectSynced!: (error: unknown) => void;
  let synced!: Promise<void>;
  let syncedSettled = true;
  /** One promise per handshake: a failed one stays rejected for its readers, the next handshake gets a fresh one. */
  const pendingSync = (): void => {
    if (!syncedSettled) return;
    syncedSettled = false;
    synced = new Promise<void>((resolve, reject) => {
      resolveSynced = resolve;
      rejectSynced = reject;
    });
    // A failed handshake reaches every reader that awaits `whenSynced`; one nobody awaits must not be an unhandled rejection.
    synced.catch(() => undefined);
  };
  const settleSynced = (error?: unknown): void => {
    syncedSettled = true;
    if (error === undefined) resolveSynced();
    else rejectSynced(error);
  };
  let resolveAppSnapshot!: (live: ConnectionClient) => void;
  let rejectAppSnapshot!: (error: unknown) => void;
  let appSnapshot!: Promise<ConnectionClient>;
  let appSnapshotSettled = true;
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

  const snapshotOf = (live: ConnectionClient | null): DesktopSectionsSnapshot =>
    live
      ? {
          status,
          entries: SECTION_NAMES.flatMap((name) => live.store.sections(name)),
          epoch: live.store.appFeed()?.epoch,
        }
      : { status, entries: [] as DesktopSectionEntry[] };

  const connected = (): ConnectionClient => {
    if (!client) throw new Error('The core connection is not open.');
    return client;
  };
  const connectedAfterFirstOpen = async (): Promise<ConnectionClient> => {
    if ((!client || status === 'closed') && !closedByOwner) {
      // The open in flight settles `synced` (a close ends it too); with none in flight the connection is opened anew.
      if (inflight) await synced;
      else await connection.ensureOpen();
    }
    return connected();
  };
  /** The client a request can use at once (none while the connection is not open or has ended for good). */
  const usable = (): ConnectionClient | null => (client && status !== 'closed' ? client : null);
  const unwatchQuietly = (watchId: string): void => {
    fsWatches.delete(watchId);
    // Best effort: a link that is down ends its watches by itself.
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
    for (const [watchId, { params }] of [...fsWatches]) {
      tally.push(
        restored.call('fs/watch', params).then(
          () => {
            settled.restored += 1;
          },
          () => {
            fsWatches.delete(watchId);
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
  const otherRoutesFor = (window: ProtocolWindow, excludeFeedId: string): ScopedFeedRoute<ProtocolWindow>[] => {
    const routes: ScopedFeedRoute<ProtocolWindow>[] = [];
    for (const [id, route] of feedWatches) {
      if (id !== excludeFeedId && route.windows.has(window)) routes.push(route);
    }
    return routes;
  };
  /** Forgets a feed the core no longer has and removes the sections it held from its watchers unless another watched feed holds them. */
  const dropFeed = (feedId: string, skipNotifyWindow?: ProtocolWindow): void => {
    const route = feedWatches.get(feedId);
    feedWatches.delete(feedId);
    if (!route) return;
    for (const window of [...route.windows]) {
      const changes = scopedRemovalsExcluding(route, otherRoutesFor(window, feedId));
      if (window !== skipNotifyWindow) window.push(scopedFeedPush(changes, { feedId, event: 'absent' }));
      else if (changes.length) window.push({ kind: 'sections', changes });
    }
  };
  const watchFeed = async (window: ProtocolWindow, feedId: string): Promise<{ absent: boolean }> => {
    const live = usable() ?? (await connectedAfterFirstOpen());
    const known = feedWatches.get(feedId);
    if (known) {
      known.windows.add(window);
      const changes = [...known.held.values()].map((entry) => ({ section: entry.section, key: entry.key, entry }));
      if (changes.length || known.snapshotApplied) {
        window.push(scopedFeedPush(changes, known.snapshotApplied ? { feedId, event: 'snapshot' } : undefined));
      }
      return { absent: false };
    }
    const route: ScopedFeedRoute<ProtocolWindow> = {
      windows: new Set([window]),
      held: new Map(),
      snapshotApplied: false,
    };
    feedWatches.set(feedId, route);
    try {
      await live.call('feed/subscribe', { feedId });
      if (!feedWatches.has(feedId)) {
        void live.call('feed/unsubscribe', { feedId }).catch(() => undefined);
      }
      return { absent: false };
    } catch (error) {
      // Windows that joined while the core was asked learn it from a push; this one from the answer.
      if (feedWatches.get(feedId) === route) dropFeed(feedId, window);
      if (isAbsentFeed(error)) return { absent: true };
      throw error;
    }
  };
  const leaveFeed = (window: ProtocolWindow, feedId: string): ScopedFeedRoute<ProtocolWindow> | undefined => {
    const route = feedWatches.get(feedId);
    if (!route?.windows.delete(window)) return undefined;
    if (route.windows.size === 0) {
      feedWatches.delete(feedId);
      if (client) void client.call('feed/unsubscribe', { feedId }).catch(() => undefined);
    }
    return route;
  };
  const logins = createLoginFollower({
    onLost: (flowId) => {
      for (const window of [...windows]) window.loginFeedLost(flowId);
    },
    unsubscribe: (feedId) => {
      if (client) void client.call('feed/unsubscribe', { feedId }).catch(() => undefined);
    },
  });
  const viewPorts = async (window: ProtocolWindow, viewing: boolean): Promise<void> => {
    const wasViewed = portViewers.size > 0;
    if (viewing) portViewers.add(window);
    else portViewers.delete(window);
    const isViewed = portViewers.size > 0;
    if (isViewed === wasViewed) return;
    await connected().call(isViewed ? 'system/ports/subscribe' : 'system/ports/unsubscribe', {});
  };

  /** Drops the current client and everything bound to it; the windows and their registrations stay.
   *  The followed sign-in flows are lost: their feeds ended with the client, and unsubscribing first keeps its
   *  closing from reaching them. */
  const release = async (next: DesktopProtocolStatus): Promise<void> => {
    unsubscribeClient?.();
    unsubscribeStore?.();
    unsubscribeClient = null;
    unsubscribeStore = null;
    sentDraftProviders = null;
    logins.loseAll();
    const closing = client;
    client = null;
    status = next;
    await closing?.close().catch(() => undefined);
  };

  /** Opens a client for the owner `mine`. False when a newer owner took over meanwhile (the client is closed). */
  const handshake = async (mine: number): Promise<boolean> => {
    const opened = await open();
    if (mine !== epoch) {
      await opened.close().catch(() => undefined);
      return false;
    }
    client = opened;
    status = toStatus(opened.status.state);
    sentDraftProviders = null;
    const owns = (): boolean => mine === epoch && client === opened;
    let subscribed = false;
    let snapshotFolded = false;
    unsubscribeStore = opened.store.subscribe((change) => {
      if (!owns()) return;
      for (const listener of [...storeListeners]) listener(change);
      // A listener may have reopened: this client is superseded then.
      if (!owns()) return;
      if (change.type === 'appSnapshot') {
        snapshotFolded = true;
        if (subscribed) settleAppSnapshot(opened);
        // A snapshot replaces every section without a change of its own: what each watcher holds is from before it.
        for (const [section, watchers] of [...sectionWatchers]) {
          const entry = opened.store.section(section, null);
          for (const watcher of [...watchers]) watcher(entry);
        }
        return;
      }
      // A refused restore leaves the client open without the app feed: no snapshot will come.
      if (change.type === 'subscription' && change.feedId === 'app' && change.state === 'lost') {
        settleAppSnapshot(undefined, new Error('The app subscription was lost.'));
        return;
      }
      if (change.type !== 'section' || change.section === undefined) return;
      const entry = opened.store.section(change.section, change.key ?? null);
      for (const watcher of [...(sectionWatchers.get(change.section) ?? [])]) watcher(entry);
    });
    unsubscribeClient = opened.on((event) => {
      if (!owns()) return;
      for (const listener of [...eventListeners]) listener(event);
      // A listener may have reopened: this client is superseded then, and its event must not write over the new state.
      if (!owns()) return;
      if (event.type === 'status') {
        const next = toStatus((event as { status: { state: string } }).status.state);
        const wasReady = status === 'ready';
        status = next;
        if (next === 'ready' && !wasReady) {
          restoreScopedFeeds(opened);
          syncDraftProviders(opened);
        }
        if (next !== 'ready') {
          for (const route of feedWatches.values()) route.snapshotApplied = false;
          sentDraftProviders = null;
          logins.loseAll();
        }
        if (subscribed && next === 'closed') settleAppSnapshot(undefined, new Error('The core connection is closed.'));
      } else if (event.type === 'notification') {
        const notification = (event as { notification: { method: string; params?: unknown; feed?: { id: string } } })
          .notification;
        const { method, params } = notification;
        const login = loginUpdateOf(method, params);
        if (login) logins.record(login.flowId, login.state);
        for (const window of [...windows]) window.notification(method, params);
        const feedId = scopedNotificationFeedId(notification);
        const route = feedId === undefined ? undefined : feedWatches.get(feedId);
        if (route && feedId !== undefined) {
          if (method === 'feed/closed' || method === 'feed/ended') {
            dropFeed(feedId);
          } else {
            const { changes, snapshot } = scopedSectionUpdate(route, method, params);
            if (changes.length || snapshot) {
              for (const window of [...route.windows]) {
                const windowChanges = filterScopedRemovals(changes, otherRoutesFor(window, feedId));
                if (windowChanges.length || snapshot) {
                  window.push(scopedFeedPush(windowChanges, snapshot ? { feedId, event: 'snapshot' } : undefined));
                }
              }
            }
          }
        }
      }
    });
    await opened.subscribeApp();
    if (!owns()) return false;
    subscribed = true;
    syncDraftProviders(opened);
    if (snapshotFolded) settleAppSnapshot(opened);
    else if (status === 'closed') settleAppSnapshot(undefined, new Error('The core connection is closed.'));
    return true;
  };
  const announce = (state: { state: string; attempt?: number }): void => {
    for (const listener of [...eventListeners]) listener({ type: 'status', status: state } as ConnectionClientEvent);
  };
  /** What a caller superseded by a newer open gets: that open's outcome. */
  const supersededBy = async (): Promise<void> => {
    await newest;
  };
  const connect = async (mine: number): Promise<void> => {
    try {
      if (!(await handshake(mine))) await supersededBy();
    } catch (error) {
      if (mine !== epoch) return supersededBy();
      // A client left half-opened would make the next start believe the connection exists; nothing serves now.
      await release('closed');
      throw error;
    }
  };

  const connection: ProtocolConnection = {
    get status() {
      return status;
    },
    whenSynced: () => synced,
    whenAppSnapshot: () => appSnapshot.then((live) => snapshotOf(live)),
    start() {
      if (client) return Promise.resolve();
      if (inflight) return inflight;
      const mine = ++epoch;
      // A start after a failed one is a new handshake: its readers wait for it, not for the failure.
      pendingSync();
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
        if (mine !== epoch) return supersededBy();
        // A client opened by a reopen is ready from its start, so it reports no status of its own: what attaches to the
        // link when it becomes ready (the host role's claim, the screen sessions) is told here, as for a link that came back.
        announce({ state: 'reconnecting', attempt: 0 });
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
        announce({ state: 'ready' });
        for (const listener of [...replacedListeners]) listener();
      })();
      newest = run;
      return track(run);
    },
    onReplaced(listener) {
      replacedListeners.add(listener);
      return () => void replacedListeners.delete(listener);
    },
    snapshot: () => snapshotOf(client),
    attach(window) {
      windows.add(window);
      return () => {
        windows.delete(window);
        for (const [watchId, owner] of [...fsWatches]) if (owner.window === window) unwatchQuietly(watchId);
        for (const feedId of [...feedWatches.keys()]) leaveFeed(window, feedId);
        if (portViewers.has(window)) void viewPorts(window, false).catch(() => undefined);
      };
    },
    async watchFiles(window, params) {
      const live = usable() ?? (await connectedAfterFirstOpen());
      fsWatches.set(params.watchId, { window, params });
      try {
        return await live.call('fs/watch', params);
      } catch (error) {
        fsWatches.delete(params.watchId);
        throw error;
      }
    },
    watchFeed,
    async unwatchFeed(window, feedId) {
      const route = leaveFeed(window, feedId);
      const changes = route ? scopedRemovalsExcluding(route, otherRoutesFor(window, feedId)) : [];
      if (changes.length) window.push({ kind: 'sections', changes });
    },
    async unwatchFiles(watchId) {
      fsWatches.delete(watchId);
      return connected().call('fs/unwatch', { watchId });
    },
    async call(method, params) {
      const live = usable() ?? (await connectedAfterFirstOpen());
      const reply = await live.call(method, params);
      const flowId = (LOGIN_START_METHODS.has(method) ? reply : params) as { flowId?: unknown } | null;
      if (typeof flowId?.flowId === 'string' && flowId.flowId) {
        if (LOGIN_START_METHODS.has(method)) await logins.follow(live, flowId.flowId);
        else if (LOGIN_CANCEL_METHODS.has(method)) logins.unfollow(flowId.flowId);
      }
      return reply;
    },
    client: () => client,
    async resumeThread(threadId, window) {
      return (usable() ?? (await connectedAfterFirstOpen())).resumeThread(threadId, window);
    },
    async unsubscribeThread(threadId) {
      return (usable() ?? (await connectedAfterFirstOpen())).unsubscribeThread(threadId);
    },
    onStoreChange(listener) {
      storeListeners.add(listener);
      return () => void storeListeners.delete(listener);
    },
    loginFeed: (flowId) => logins.read(flowId),
    watchSection(section, listener) {
      const set = sectionWatchers.get(section) ?? new Set();
      sectionWatchers.set(section, set);
      set.add(listener);
      return () => void set.delete(listener);
    },
    onEvent(listener) {
      eventListeners.add(listener);
      return () => void eventListeners.delete(listener);
    },
    notify: (method, params) => connected().notify(method, params),
    respond: (id, answer) => connected().respond(id, answer),
    pendingServerRequests: () => client?.pendingServerRequests() ?? [],
    sendBinary(frame) {
      const send = connected().sendBinary;
      if (!send) throw new Error('This connection has no media lane.');
      send.call(client, frame);
    },
    viewPorts,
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
      logins.clear();
      feedWatches.clear();
      replacedListeners.clear();
      storeListeners.clear();
      draftProviders = [];
      sentDraftProviders = null;
      closedByOwner = true;
      epoch += 1;
      newest = null;
      // The handshake in flight can no longer settle `synced` (it is no longer the owner): what waits on it, a call
      // made before the first open included, ends here.
      if (!syncedSettled) settleSynced(new Error('The core connection is closed.'));
      if (!appSnapshotSettled) settleAppSnapshot(undefined, new Error('The core connection is closed.'));
      const closing = client;
      client = null;
      status = 'closed';
      await closing?.close();
    },
  };
  return connection;
}
