import { remoteConnectionInterruptedError } from './remote-connection-state';
import { markPartialCatalog } from '../shared/session-catalog';

export type ThreadRow = Record<string, unknown>;

/** The part of `ProtocolClient` the roster reads. */
export interface RosterClient {
  call(method: string, params: unknown): Promise<unknown>;
  on(listener: (event: { type: string; notification?: { method: string; params?: unknown } }) => void): () => void;
  readonly store: {
    subscribe(listener: (change: { type: string; feedId?: string; state?: string }) => void): () => void;
  };
}

const PAGE_LIMIT = 1000; // the core's largest `thread/list` page (thread_list.rs MAX_PAGE_LIMIT)
const idOf = (row: ThreadRow): string => String(row.id ?? '');
// Node's catalog order: byActivityThenId (catalog-db/schema.mjs:122 at b6f10295a), activity `lastUsedAt || updatedAt || 0`, ties by id in
// code-unit order; the core's `activityAt` is that activity (thread_edges.rs place_of).
const activityOf = (row: ThreadRow): number => Number(row.activityAt) || Number(row.updatedAt) || 0;
const inCatalogOrder = (a: ThreadRow, b: ThreadRow): number => {
  const byActivity = activityOf(b) - activityOf(a);
  if (byActivity) return byActivity;
  const [idA, idB] = [idOf(a), idOf(b)];
  if (idA < idB) return -1;
  return idA > idB ? 1 : 0;
};

/** The catalog clock's timers (the real ones outside a replay). */
export interface RosterTimers {
  now(): number;
  setTimeout(run: () => void, ms: number): unknown;
}

// Node's catalog clock (session-host-catalog.ts:10-11, 170-180 scheduleCatalogRefresh at b6f10295a): a store change republished the
// catalog after a 400 ms debounce, no sooner than 2 s after the last such refresh; changes meanwhile joined the one pending refresh.
export const STORE_REFRESH_DEBOUNCE_MS = 400;
export const STORE_REFRESH_MIN_GAP_MS = 2_000;
const realTimers: RosterTimers = { now: () => Date.now(), setTimeout: (run, ms) => setTimeout(run, ms) };

export function rowsEqual(a: unknown, b: unknown): boolean {
  if (a === b) return true;
  if (typeof a !== typeof b || a === null || b === null || typeof a !== 'object') {
    return typeof a === 'number' && typeof b === 'number' && Number.isNaN(a) && Number.isNaN(b);
  }
  if (a instanceof Date || b instanceof Date) {
    return a instanceof Date && b instanceof Date && a.getTime() === b.getTime();
  }
  if (Array.isArray(a)) {
    if (!Array.isArray(b) || a.length !== b.length) return false;
    for (let i = 0; i < a.length; i += 1) {
      if (!rowsEqual(a[i], b[i])) return false;
    }
    return true;
  }
  if (Array.isArray(b)) return false;
  const left = a as Record<string, unknown>;
  const right = b as Record<string, unknown>;
  const leftKeys = Object.keys(left);
  const rightKeys = Object.keys(right);
  let leftDefined = 0;
  for (let i = 0; i < leftKeys.length; i += 1) {
    const key = leftKeys[i];
    const lv = left[key];
    if (lv === undefined) continue;
    leftDefined += 1;
    if (!Object.hasOwn(right, key) || !rowsEqual(lv, right[key])) return false;
  }
  let rightDefined = 0;
  for (let i = 0; i < rightKeys.length; i += 1) {
    if (right[rightKeys[i]] !== undefined) rightDefined += 1;
  }
  return leftDefined === rightDefined;
}

export function catalogEqual<S>(a: readonly S[] | null, b: readonly S[]): boolean {
  if (a === b) return true;
  if (!a || a.length !== b.length) return false;
  for (let i = 0; i < a.length; i += 1) {
    if (!rowsEqual(a[i], b[i])) return false;
  }
  return true;
}

export function createRosterFeed<S>(options: {
  /** The sidebar projection of core rows (`createThreadRowSummaries`, main/protocol/thread-rows.ts). A row that did not
   *  change is the same object at every call. */
  summaries(rows: readonly ThreadRow[]): S[];
  /** `ctx.sessionsCatalog`: what `subscribeSessions` listeners hear. */
  publish(rows: S[]): void;
  /** The core's `thread/deleted` for `id`, told as it arrives: the one sign a session is gone (a row a list or push
   *  leaves out is not). */
  deleted?(id: string): void;
  timers?: RosterTimers;
}) {
  const timers = options.timers ?? realTimers;
  let held = new Map<string, ThreadRow>();
  // `held` in catalog order; null once a row came, left or moved. Never written to: a summary list may be it.
  let ordered: readonly ThreadRow[] | null = null;
  // What was last published (a refresh that changes nothing is not heard: remote-relay-catalog.ts:79-91 isNoListDelta).
  let shown: readonly S[] | null = null;
  let refreshTimer: unknown = null;
  let refreshedAt = 0;
  const publishHeld = (): void => {
    if (retired || !known) return;
    publishRows();
  };
  const publishRows = (): void => {
    const rows = projectHeld();
    if (catalogEqual(shown, rows)) return;
    shown = rows;
    options.publish(rows);
  };
  const scheduleRefresh = (): void => {
    if (refreshTimer) return;
    const delay = Math.max(STORE_REFRESH_DEBOUNCE_MS, STORE_REFRESH_MIN_GAP_MS - (timers.now() - refreshedAt));
    const mine = generation;
    refreshTimer = timers.setTimeout(() => {
      refreshTimer = null;
      if (mine !== generation && !known) return;
      refreshedAt = timers.now();
      publishHeld();
    }, delay);
  };
  let known = false;
  // Whether the page was ever handed a whole list by this feed: only before that does it have nothing to lose by a first page.
  let everKnown = false;
  let reading: Promise<S[]> | null = null;
  // Whether the read under way can stand for a snapshot announced now: it has had no page answered and stands for no snapshot yet,
  // so every page it brings is answered after the announcement.
  let readingClean: { clean: boolean } | null = null;
  // The current read's first page (resolved only while the page has no list from this feed, and a later page is still to come).
  let firstPage: Promise<S[]> | null = null;
  // A first page was (or is about to be) handed to a caller: it is handed once, so every other read, a retry after a failed walk
  // included, is answered with a whole list or an error and never with page one again.
  let partialGiven = false;
  // Which listing is the current one: a snapshot (the core says changes were missed) or a reset (another pairing) ends the one before it.
  let generation = 0;
  let retired = false;
  // Edges since the read began (or, before any read, since the feed attached): they outrank the listing.
  const edges = new Map<string, ThreadRow | null>();
  // An archive change whose row the listing has not brought yet.
  const pendingArchive = new Map<string, boolean>();
  const inOrder = (rows: Iterable<ThreadRow>): ThreadRow[] => [...rows].sort(inCatalogOrder);
  const projectHeld = (): S[] => {
    ordered ??= inOrder(held.values());
    return options.summaries(ordered);
  };

  const apply = (target: Map<string, ThreadRow>, id: string, row: ThreadRow | null): void => {
    if (row) target.set(id, row);
    else target.delete(id);
  };
  const applyHeld = (id: string, row: ThreadRow | null): void => {
    const was = held.get(id);
    apply(held, id, row);
    if (ordered && was && row && inCatalogOrder(was, row) === 0) {
      const next = ordered.slice();
      next[next.indexOf(was)] = row;
      ordered = next;
    } else ordered = null;
  };

  /** The edges heard since the read began, and the archive changes still waiting for their rows, laid over `listed`. */
  const overlayEdges = (listed: Map<string, ThreadRow>): void => {
    for (const [id, row] of edges) apply(listed, id, row);
    for (const [id, flag] of pendingArchive) {
      const row = listed.get(id);
      if (row && !edges.has(id)) listed.set(id, { ...row, archived: flag });
    }
  };

  /** `client` is the caller's own (a phone call's request carries that call's claim). */
  const list = (client: Pick<RosterClient, 'call'>, afresh = false): Promise<S[]> => {
    if (retired) return Promise.reject(remoteConnectionInterruptedError());
    if (reading && !afresh) return reading;
    if (afresh) {
      // What was seen before the gap is the new listing's to outrank, not to be laid over it.
      generation += 1;
      edges.clear();
      pendingArchive.clear();
    }
    const mine = generation;
    const superseded = (): Promise<S[]> => {
      if (retired) return Promise.reject(remoteConnectionInterruptedError());
      return reading ?? (known ? Promise.resolve(projectHeld()) : Promise.reject(remoteConnectionInterruptedError()));
    };
    const first: { show?: (rows: S[]) => void; shown?: boolean } = {};
    firstPage = everKnown ? null : new Promise<S[]>((resolve) => (first.show = resolve));
    const clean = { clean: !afresh };
    const read = (async () => {
      const listed = new Map<string, ThreadRow>();
      for (let cursor: string | undefined; ; ) {
        const page = (await client.call('thread/list', { limit: PAGE_LIMIT, ...(cursor ? { cursor } : {}) })) as {
          data?: ThreadRow[];
          nextCursor?: string;
        };
        clean.clean = false;
        if (mine !== generation) return superseded();
        for (const row of page.data ?? []) {
          const id = idOf(row);
          const was = held.get(id);
          // An unchanged row stays the object it was, and with it what is projected from it.
          listed.set(id, was && rowsEqual(was, row) ? was : row);
        }
        if (!page.nextCursor) break;
        if (!cursor && first.show) {
          // The edges heard so far outrank the page, as they do the whole listing below.
          const early = new Map(listed);
          overlayEdges(early);
          first.show(options.summaries(inOrder(early.values())));
          first.shown = true;
        }
        cursor = page.nextCursor;
      }
      // The read is over from here: a re-attachment announced after this point starts a read of its own, not this one's answer.
      reading = null;
      overlayEdges(listed);
      edges.clear();
      pendingArchive.clear();
      held = listed;
      ordered = null;
      known = true;
      everKnown = true;
      firstPage = null;
      const rows = projectHeld();
      shown = rows;
      options.publish(rows);
      return rows;
    })();
    reading = read;
    readingClean = clean;
    const done = (): void => {
      if (reading === read) reading = null;
    };
    read.then(done, () => {
      done();
      // A walk that failed before its first page was shown handed nothing out: the next read may still show one.
      if (!first.shown) partialGiven = false;
    });
    return read;
  };

  // The core announces an archive change by `thread/archived` / `thread/unarchived` alone (thread_edges.rs:12), never as a summary
  // edge, so it is a change of the one row's flag: laid over the held row, or over the row an earlier edge brought.
  const archiveOf =
    (archived: boolean) =>
    (was: ThreadRow | null | undefined): ThreadRow | null | undefined =>
      was ? { ...was, archived } : was;

  const onEdge = (method: string, params: Record<string, unknown>): void => {
    const thread = params.thread as ThreadRow | undefined;
    let flag: boolean | undefined;
    if (method === 'thread/archived') flag = true;
    else if (method === 'thread/unarchived') flag = false;
    const deleted = method === 'thread/deleted';
    // The session lives on, only no longer listed: the row goes as a deleted one does, and nothing is told of a deletion.
    const gone = deleted || method === 'thread/unlisted';
    let id = '';
    if (gone || flag !== undefined) id = String(params.threadId ?? '');
    else if (thread) id = idOf(thread);
    if (!id) return;
    const row = gone ? null : (thread ?? null);
    if (reading || !known) {
      if (flag === undefined) edges.set(id, row);
      else if (edges.has(id)) edges.set(id, archiveOf(flag)(edges.get(id)) ?? null);
      else pendingArchive.set(id, flag);
      // The list the page was handed loses the row now, whatever the read in flight comes to.
      if (gone && shown && held.has(id)) {
        applyHeld(id, null);
        publishRows();
      }
    } else {
      const was = held.get(id);
      const next = flag === undefined ? row : archiveOf(flag)(was);
      // CatalogChannel.publish skipped an unchanged roster.
      if (next !== undefined && !rowsEqual(was, next)) {
        applyHeld(id, next);
        // A row that leaves the list leaves with its event, not a debounce later.
        if (gone) publishHeld();
        else scheduleRefresh();
      }
    }
    if (deleted) options.deleted?.(id);
  };

  return {
    list,
    /** `list`, answered with the first page when the page has had no list from this feed yet and more pages follow: the page paints
     *  from it, and the whole list reaches it by `publish` when the read ends. Any other time (a refresh, a reconnect) the answer
     *  is the whole list, since the page treats a catalog it is handed as exact (a session missing from it was deleted). */
    listFirst(client: Pick<RosterClient, 'call'>): Promise<S[]> {
      const whole = list(client);
      if (!firstPage || partialGiven) return whole;
      partialGiven = true;
      // Marked, so the page takes it as rows to add and update and never as the list (shared/session-catalog.ts).
      return Promise.race([whole, firstPage.then(markPartialCatalog)]);
    },
    /** The list the roster holds while it is exact (a read is not under way and every attach has been read); undefined when it must be read. */
    current: (): S[] | undefined => (known && !reading ? projectHeld() : undefined),
    /** One live, non-debounced row while the roster is exact; undefined when unread, reading, or absent. */
    get(id: string): S | undefined {
      if (!known || reading) return undefined;
      const row = held.get(id);
      return row ? options.summaries([row])[0] : undefined;
    },
    /** The roster belongs to the client it is attached to: another pairing's client gets none of it. */
    retire(): void {
      retired = true;
      generation += 1;
      held = new Map();
      ordered = null;
      known = false;
      reading = null;
      firstPage = null;
      shown = null;
      edges.clear();
      pendingArchive.clear();
    },
    /** Node's host republished the catalog itself before answering these calls (session-host-lifecycle.ts:203, 231, 311, 336, 493,
     *  500, 576): the rows held now are published at once, the pending refresh still to come. */
    flush: publishHeld,
    /** Watches one connection's client; `listFor` is the read after its app feed is back (no caller's claim is involved). */
    attach(client: RosterClient): () => void {
      const offEvents = client.on((event) => {
        const n = event.notification;
        if (
          event.type === 'notification' &&
          n &&
          (n.method === 'thread/started' ||
            n.method === 'thread/summary/updated' ||
            n.method === 'thread/deleted' ||
            n.method === 'thread/unlisted' ||
            n.method === 'thread/archived' ||
            n.method === 'thread/unarchived')
        ) {
          onEdge(n.method, (n.params ?? {}) as Record<string, unknown>);
        }
      });
      const offStore = client.store.subscribe((change) => {
        // appSnapshot names no feed (it is the app feed's own); a subscription change names it.
        if (change.type === 'subscription' && change.feedId !== 'app') return;
        if (change.type === 'subscription' && change.state === 'lost') {
          generation += 1;
          reading = null;
          known = false;
        }
        // A snapshot is the core's answer that it cannot continue the position the list stood at (a restart, a gap, a first attach):
        // the list is read, in pages, and what arrives meanwhile is laid over it. A replay is the changes since, and needs no read.
        else if (change.type === 'appSnapshot') {
          known = false;
          if (reading && readingClean?.clean) {
            // listFirst's read went out for this snapshot and has had no answer: it is the new listing, and only what was seen
            // before the gap is dropped (as a fresh read would).
            readingClean.clean = false;
            edges.clear();
            pendingArchive.clear();
          } else void list(client, true).catch(() => undefined); // a connection that ends mid-read is read again by the next reconnect
        } else if (change.type === 'subscription' && change.state === 'restored' && !known) {
          void list(client).catch(() => undefined);
        }
      });
      return () => {
        offEvents();
        offStore();
      };
    },
  };
}
