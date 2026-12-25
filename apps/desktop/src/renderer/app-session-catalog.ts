// Session catalog freshness: the sidebar list state,
// the optimistic rename/archive/delete overlay, and the three ways a fresh catalog
// arrives (initial/manual refresh, push on the app feed).
import {
  startTransition,
  useCallback,
  useEffect,
  useRef,
  useState,
  useSyncExternalStore,
  type Dispatch,
  type SetStateAction,
} from 'react';

import type { DesktopSessionRecord, DesktopSessionSummary } from '../shared/contract';
import {
  IncompleteCatalogError,
  isPartialCatalog,
  mergeSessionCatalogPushRows,
  mergeSessionCatalogRows,
  withPartialCatalogRows,
} from '../shared/session-catalog';
import { publishAgentRooms, seedAgentRooms } from './agent-room-store';
import { publishAgentModeSessions, seedAgentModeSessions } from './agent-chat-mode';
import { publishConversationRuns } from './conversation-run-store';
import { publishCatalogApprovalSessions } from './session-catalog-approvals';
import { publishSessionGlances, seedSessionGlances } from './session-glance-store';
import { readCachedSessionCatalog, scheduleCachedSessionCatalogWrite } from './session-catalog-cache';
import { readShowAgents } from './session-sidebar-show-agents';

/** Sessions the core announced deleted (`thread/deleted`) and no catalog since has listed again: not openable. */
const deletedSessions = new Set<string>();

/** Whether the core deleted the session and no catalog since has listed it again (a new thread of the same id). */
export function isDeletedSession(sessionId: string): boolean {
  return deletedSessions.has(sessionId);
}

/** What is held of sessions an open view shows and no list carries (`thread/unlisted`; a restored tab no list names): the
 *  row a whole catalog left out, or the core's own record of the session. The per-session stores keep its room, mode,
 *  deleted-bot mark, title and compaction count from it, until the core deletes the session, a catalog lists it again,
 *  or its last view closes. A session no view shows holds nothing. Approval marks are not held: they are live state no row
 *  edge would clear, and a view shown in a pane reads its own lane's. */
const unlistedSessions = new Map<string, DesktopSessionRecord>();
/** The sessions some pane shows a tab of (`setOpenSessionViews`). */
let openSessionViews: ReadonlySet<string> = new Set();
/** The rows the catalog last published: what `publishSessionStores` lays the held ones beside outside a catalog commit. */
let listedSessions: readonly DesktopSessionSummary[] = [];
const listedListeners = new Set<() => void>();
/** Writes the startup cache from the catalog now held; the mounted catalog owner's. */
let persistHeldCatalog: (() => void) | null = null;

/** Which of the held rows the next start can show changed without a catalog: the sidebar's agent filter, or the tabs. */
export function persistStartupRows(): void {
  persistHeldCatalog?.();
}

function publishSessionStores(rows: readonly DesktopSessionSummary[]): void {
  listedSessions = rows;
  const listed = new Set(rows.map((row) => row.id));
  const kept = [...rows, ...[...unlistedSessions.values()].filter((row) => !listed.has(row.id))];
  publishAgentRooms(kept);
  publishAgentModeSessions(kept);
  publishSessionGlances(kept);
  publishConversationRuns(rows);
  pruneHostListedSessions(listed);
  for (const listener of [...listedListeners]) listener();
}

function subscribeListed(listener: () => void): () => void {
  listedListeners.add(listener);
  return () => listedListeners.delete(listener);
}

/** What `select` finds in the rows the catalog holds now, whichever window or device holds it. `select` answers a plain
 *  value or one kept in the rows: the reader renders again only when that answer changes, not on every catalog. */
export function useListedSessions<T>(select: (rows: readonly DesktopSessionSummary[]) => T): T {
  const read = () => select(listedSessions);
  return useSyncExternalStore(subscribeListed, read, read);
}

/** A host-listed mark is read only of a session a view shows or a row is held of: a session no list, view or held row
 *  names any more needs none. */
function pruneHostListedSessions(listed: ReadonlySet<string>): void {
  for (const id of hostListedSessions) {
    if (!listed.has(id) && !openSessionViews.has(id) && !unlistedSessions.has(id)) hostListedSessions.delete(id);
  }
}

/** The sessions every pane's tabs show now: what is held for a session goes with its last view. */
export function setOpenSessionViews(sessionIds: Iterable<string>): void {
  const shownBefore = openSessionViews;
  openSessionViews = new Set(sessionIds);
  if (listedSessions.some((row) => row.agentSession && shownBefore.has(row.id) !== openSessionViews.has(row.id)))
    persistStartupRows();
  let released = false;
  for (const id of [...unlistedSessions.keys()]) {
    if (!openSessionViews.has(id)) released = unlistedSessions.delete(id) || released;
  }
  if (released) publishSessionStores(listedSessions);
  else pruneHostListedSessions(new Set(listedSessions.map((row) => row.id)));
}

/** Restored views whose record read is out, each with whether a catalog has supplied the session since the read began:
 *  the record that read answers is then older than what the catalog gave, and is not taken. */
const recordReads = new Map<string, boolean>();
/** Sessions a host catalog has listed in this run: a row of any other session is the startup cache's, older than the
 *  core's record of it. */
const hostListedSessions = new Set<string>();

/** A read of the core's record of `sessionId` begins (`takeSessionRecord` ends it); a read again after a failed one keeps
 *  what the catalog supplied meanwhile. */
export function beginSessionRecordRead(sessionId: string): void {
  if (!recordReads.has(sessionId)) recordReads.set(sessionId, false);
}

/** The core's record of a session an open view shows and no list carries (a restored tab), or null when the core said the
 *  session does not exist: held as a row a list left out is, for as long as that view stays open. What a host catalog
 *  supplied for the session is never replaced by it: a session listed, or supplied while the read was out, keeps that.
 *  A held row the startup cache gave is older than the record, and takes what the record carries. */
export function takeSessionRecord(sessionId: string, record: DesktopSessionRecord | null): void {
  const supplied = recordReads.get(sessionId) === true;
  recordReads.delete(sessionId);
  if (!record || supplied || !openSessionViews.has(sessionId) || deletedSessions.has(sessionId)) return;
  if (listedSessions.some((row) => row.id === sessionId)) return;
  const held = unlistedSessions.get(sessionId);
  if (held && hostListedSessions.has(sessionId)) return;
  unlistedSessions.set(sessionId, held ? { ...held, ...record } : record);
  publishSessionStores(listedSessions);
}

interface SessionCatalog {
  sessions: DesktopSessionSummary[];
  setSessions: Dispatch<SetStateAction<DesktopSessionSummary[]>>;
  /** Publish a newly accepted draft in the same React commit as its pane
   *  promotion, then retain that keyed row until the durable catalog sees it. */
  stageCreatedSession: (session: DesktopSessionSummary) => void;
  refreshSessions: () => Promise<DesktopSessionSummary[]>;
  /** Sessions renamed locally but not yet reconciled with the engine. */
  pendingRenames: React.MutableRefObject<Map<string, { title: string }>>;
  /** Sessions archived/restored locally but not yet reconciled with the engine. */
  pendingArchives: React.MutableRefObject<Map<string, { archived: boolean }>>;
  /** Sessions deleted locally but not yet gone from the engine listing. */
  pendingDeletes: React.MutableRefObject<Set<string>>;
  /** Drop in-flight list responses so a local optimistic change is not undone. */
  invalidateInFlight: () => void;
  /** Sessions the core announced deleted (`thread/deleted`), each on its first event; a session this window deletes
   *  itself is not told. A row a listing or push leaves out is never reported: only the deletion event closes a view. */
  subscribeRemoved: (listener: (sessionIds: string[]) => void) => () => void;
}

export function useSessionCatalog(
  reconcileUnreadSessions: (rows: DesktopSessionSummary[]) => void,
  promoteUnreadSessions?: () => void,
  forgetUnreadSession?: (sessionId: string) => void,
  /** The window of one conversation leaves the startup cache to the main window, whose tabs decide what is in it. */
  startupCache = true
): SessionCatalog {
  // Paint the durable presentation cache on the first render. It never makes
  // a session addressable: pane/session reads still validate the exact record,
  // and the incremental host catalog replaces stale rows in the background.
  const [sessions, setSessionsState] = useState<DesktopSessionSummary[]>(() => {
    const cached = readCachedSessionCatalog();
    // Seeds, never publishes: this runs in render, and a remounted owner must
    // not pull mounted readers back to the older cache mid-render.
    seedAgentRooms(cached);
    seedAgentModeSessions(cached);
    seedSessionGlances(cached);
    listedSessions = cached;
    return cached;
  });
  const sessionsRef = useRef<DesktopSessionSummary[]>(sessions);
  const pendingRenames = useRef(new Map<string, { title: string }>());
  const pendingArchives = useRef(new Map<string, { archived: boolean }>());
  const pendingDeletes = useRef(new Set<string>());
  const pendingCreates = useRef(new Map<string, DesktopSessionSummary>());
  const refreshVersion = useRef(0);
  const removalListeners = useRef(new Set<(sessionIds: string[]) => void>());
  /** The rows the next startup can paint: an agent's worker session only where a tab shows it (its title) or the sidebar
   *  lists agents, and never a renderer-staged create, which is presentation state until a host catalog confirms the id. */
  const persistCatalog = useCallback(
    (rows: readonly DesktopSessionSummary[]) => {
      if (!startupCache) return;
      const showAgents = readShowAgents();
      scheduleCachedSessionCatalogWrite(
        rows.filter(
          (session) =>
            !pendingCreates.current.has(session.id) &&
            (!session.agentSession || showAgents || openSessionViews.has(session.id))
        )
      );
    },
    [startupCache]
  );
  useEffect(() => {
    const persistHeld = () => persistCatalog(sessionsRef.current);
    persistHeldCatalog = persistHeld;
    return () => {
      if (persistHeldCatalog === persistHeld) persistHeldCatalog = null;
    };
  }, [persistCatalog]);
  const invalidateInFlight = useCallback(() => {
    refreshVersion.current += 1;
  }, []);
  useEffect(() => invalidateInFlight, [invalidateInFlight]);

  // Engine rows carry no knowledge of a local mutation still in flight, so the
  // optimistic title/archive/removal is re-applied on top of every catalog.
  const projectSessionRows = useCallback((next: DesktopSessionSummary[] | null | undefined) => {
    const rows = (Array.isArray(next) ? next : [])
      .filter((session) => !pendingDeletes.current.has(session.id))
      .map((session) => {
        // The first durable sighting takes over the already-mounted optimistic
        // row by id. Until then, an early watcher scan that still omits the
        // just-created file may not blink the row back out.
        pendingCreates.current.delete(session.id);
        const rename = pendingRenames.current.get(session.id);
        const archive = pendingArchives.current.get(session.id);
        if (!rename && !archive) return session;
        return {
          ...session,
          ...(rename ? { title: rename.title } : {}),
          ...(archive ? { archived: archive.archived } : {}),
        };
      });
    const durableIds = new Set(rows.map((session) => session.id));
    const pending: DesktopSessionSummary[] = [];
    for (const session of pendingCreates.current.values()) {
      if (!durableIds.has(session.id) && !pendingDeletes.current.has(session.id)) {
        pending.push(session);
      }
    }
    return pending.length === 0 ? rows : [...pending, ...rows];
  }, []);

  const setSessions = useCallback<Dispatch<SetStateAction<DesktopSessionSummary[]>>>((update) => {
    const current = sessionsRef.current;
    const proposed = typeof update === 'function' ? update(current) : update;
    const merged = mergeSessionCatalogRows(current, proposed);
    if (merged === current) return;
    sessionsRef.current = merged;
    publishSessionStores(merged);
    setSessionsState(merged);
  }, []);

  const stageCreatedSession = useCallback(
    (session: DesktopSessionSummary) => {
      if (!session.id) return;
      refreshVersion.current += 1;
      setSessions((current) => {
        const existing = current.find((row) => row.id === session.id);
        const staged = existing ? { ...existing, ...session } : session;
        pendingCreates.current.set(session.id, staged);
        if (!existing) return [staged, ...current];
        return current.map((row) => (row.id === session.id ? staged : row));
      });
    },
    [setSessions]
  );

  const commitProjectedRows = useCallback(
    (rows: DesktopSessionSummary[], lowPriority: boolean, partial = false): DesktopSessionSummary[] => {
      const current = sessionsRef.current;
      // A whole catalog that lists a deleted id again lists a thread made since; a first page may predate the deletion.
      if (!partial) for (const row of rows) deletedSessions.delete(row.id);
      // A first page only adds and updates: what it does not list is not known to be gone.
      const merged = partial
        ? mergeSessionCatalogRows(
            current,
            withPartialCatalogRows(
              current,
              rows.filter((row) => !deletedSessions.has(row.id))
            )
          )
        : lowPriority
          ? mergeSessionCatalogPushRows(current, rows)
          : mergeSessionCatalogRows(current, rows);
      for (const row of merged) unlistedSessions.delete(row.id);
      for (const row of rows) {
        hostListedSessions.add(row.id);
        if (recordReads.has(row.id)) recordReads.set(row.id, true);
      }
      // A first page keeps every row it does not list; a whole catalog leaving out a session a view shows is no deletion.
      if (!partial && merged !== current) {
        const listed = new Set(merged.map((row) => row.id));
        for (const row of current) {
          if (
            openSessionViews.has(row.id) &&
            !listed.has(row.id) &&
            !pendingDeletes.current.has(row.id) &&
            !deletedSessions.has(row.id)
          ) {
            unlistedSessions.set(row.id, row);
          }
        }
      }
      // The shared stores take every accepted host catalog, unchanged rows
      // too: a remounted owner seeded nothing into stores its mounted readers
      // held, so the host's answer is what brings them to it.
      publishSessionStores(merged);
      if (merged === current) return current;
      sessionsRef.current = merged;
      const approvalsChanged = publishCatalogApprovalSessions(merged);
      // A renderer-staged create is presentation state, not durable startup
      // truth. It enters the cache only after a host catalog confirms the id.
      persistCatalog(merged);
      const publish = () => {
        setSessionsState(() => sessionsRef.current);
        reconcileUnreadSessions(merged);
      };
      // Approval changes notify useSyncExternalStore synchronously: commit
      // sessions and unread in the same batch so a row never bounces between
      // categories across two commits.
      if (lowPriority && !approvalsChanged) startTransition(publish);
      else publish();
      return merged;
    },
    [persistCatalog, reconcileUnreadSessions]
  );

  const subscribeRemoved = useCallback((listener: (sessionIds: string[]) => void) => {
    removalListeners.current.add(listener);
    return () => {
      removalListeners.current.delete(listener);
    };
  }, []);

  const refreshSessions = useCallback(
    async (lowPriority = false) => {
      const host = window.mixdogDesktop;
      if (!host?.listSessions) return [];
      const version = ++refreshVersion.current;
      let next = await host.listSessions();
      if (isPartialCatalog(next)) {
        // The host's first page paints at once; the list itself is the read that follows. A partial answer is never the list: the
        // caller's refresh does not finish (and the catalog is not ready) until a whole one arrives, or this throws.
        if (version === refreshVersion.current) commitProjectedRows(projectSessionRows(next), lowPriority, true);
        try {
          next = await host.listSessions();
        } catch (error) {
          throw new IncompleteCatalogError({ cause: error });
        }
        if (isPartialCatalog(next)) throw new IncompleteCatalogError();
      }
      const rows = projectSessionRows(next);
      const answered = version === refreshVersion.current ? commitProjectedRows(rows, lowPriority) : rows;
      // A push may already hold this list in a transition that has not rendered (a late subscriber's replay, one
      // that superseded this read): whatever the caller renders on this answer, it renders with that list and its
      // matching unread revision in the same commit.
      if (!lowPriority) {
        setSessionsState(() => sessionsRef.current);
        promoteUnreadSessions?.();
      }
      return answered;
    },
    [commitProjectedRows, projectSessionRows, promoteUnreadSessions]
  );

  useEffect(() => {
    const refresh = () => {
      if (document.visibilityState !== 'visible') return;
      void refreshSessions().catch(() => undefined);
    };
    // Coming back to the window is the moment its first frames must show
    // what it showed when it left: the catch-up catalog commits as a
    // transition, after those frames, instead of re-laying the sidebar out
    // in the frame that returns.
    const refreshOnReturn = () => {
      if (document.visibilityState !== 'visible') return;
      void refreshSessions(true).catch(() => undefined);
    };
    document.addEventListener('visibilitychange', refreshOnReturn);
    // Schedule surfaces (Run now / save) announce new background sessions
    // immediately instead of waiting out the poll interval.
    window.addEventListener('mixdog:sessions-refresh', refresh);
    return () => {
      document.removeEventListener('visibilitychange', refreshOnReturn);
      window.removeEventListener('mixdog:sessions-refresh', refresh);
    };
  }, [refreshSessions]);

  useEffect(() => {
    const host = window.mixdogDesktop;
    if (typeof host?.subscribeSessions !== 'function') return;
    return host.subscribeSessions((next) => {
      // What a phone stored of the list (remote-stored-view.ts): painted, and never taken for the host's word on anything.
      if (isPartialCatalog(next)) {
        setSessions((current) => withPartialCatalogRows(current, projectSessionRows(next)));
        return;
      }
      refreshVersion.current += 1; // in-flight polls must not overwrite
      commitProjectedRows(projectSessionRows(next), true);
    });
  }, [commitProjectedRows, projectSessionRows, setSessions]);

  useEffect(() => {
    const host = window.mixdogDesktop;
    if (typeof host?.subscribeSessionDeleted !== 'function') return;
    return host.subscribeSessionDeleted((sessionId) => {
      deletedSessions.add(sessionId);
      // A listing still in flight was read before the deletion.
      refreshVersion.current += 1;
      unlistedSessions.delete(sessionId);
      setSessions((current) => current.filter((session) => session.id !== sessionId));
      // A row only the stores still held (it was unlisted first) leaves them too.
      publishSessionStores(sessionsRef.current);
      // The next startup's cache loses the row now, whether a write is pending or one was made before the deletion.
      persistCatalog(sessionsRef.current);
      forgetUnreadSession?.(sessionId);
      if (pendingDeletes.current.has(sessionId)) return;
      for (const listener of [...removalListeners.current]) listener([sessionId]);
    });
  }, [forgetUnreadSession, persistCatalog, setSessions]);

  return {
    sessions,
    setSessions,
    stageCreatedSession,
    refreshSessions,
    pendingRenames,
    pendingArchives,
    pendingDeletes,
    invalidateInFlight,
    subscribeRemoved,
  };
}
