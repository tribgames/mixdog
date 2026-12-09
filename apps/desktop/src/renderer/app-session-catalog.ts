// Session catalog freshness: the sidebar list state,
// the optimistic rename/archive/delete overlay, and the three ways a fresh catalog
// arrives (initial/manual refresh, push on the app feed).
import { startTransition, useCallback, useEffect, useRef, useState, type Dispatch, type SetStateAction } from 'react';

import type { DesktopSessionSummary } from '../shared/contract';
import {
  IncompleteCatalogError,
  isPartialCatalog,
  mergeSessionCatalogPushRows,
  mergeSessionCatalogRows,
  withPartialCatalogRows,
} from '../shared/session-catalog';
import { publishAgentRooms, seedAgentRooms } from './agent-room-store';
import { publishAgentModeSessions, seedAgentModeSessions } from './agent-chat-mode';
import { publishCatalogApprovalSessions } from './session-catalog-approvals';
import { publishSessionGlances, seedSessionGlances } from './session-glance-store';
import {
  purgeRemovedSessionPreviews,
  readCachedSessionCatalog,
  scheduleCachedSessionCatalogWrite,
} from './session-catalog-cache';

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
  /** Sessions a non-empty host catalog (listing or push) no longer contains
   *  although the previous catalog did: deleted elsewhere. */
  subscribeRemoved: (listener: (sessionIds: string[]) => void) => () => void;
}

export function useSessionCatalog(
  reconcileUnreadSessions: (rows: DesktopSessionSummary[]) => void,
  promoteUnreadSessions?: () => void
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
    return cached;
  });
  const sessionsRef = useRef<DesktopSessionSummary[]>(sessions);
  const pendingRenames = useRef(new Map<string, { title: string }>());
  const pendingArchives = useRef(new Map<string, { archived: boolean }>());
  const pendingDeletes = useRef(new Set<string>());
  const pendingCreates = useRef(new Map<string, DesktopSessionSummary>());
  const refreshVersion = useRef(0);
  const removalListeners = useRef(new Set<(sessionIds: string[]) => void>());

  const invalidateInFlight = useCallback(() => {
    refreshVersion.current += 1;
  }, []);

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
    publishSessionGlances(merged);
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
      // A first page only adds and updates: what it does not list is not known to be gone.
      const merged = partial
        ? mergeSessionCatalogRows(current, withPartialCatalogRows(current, rows))
        : lowPriority
          ? mergeSessionCatalogPushRows(current, rows)
          : mergeSessionCatalogRows(current, rows);
      // The shared stores take every accepted host catalog, unchanged rows
      // too: a remounted owner seeded nothing into stores its mounted readers
      // held, so the host's answer is what brings them to it.
      publishAgentRooms(merged);
      publishAgentModeSessions(merged);
      publishSessionGlances(merged);
      if (merged === current) return current;
      sessionsRef.current = merged;
      const approvalsChanged = publishCatalogApprovalSessions(merged);
      // A renderer-staged create is presentation state, not durable startup
      // truth. It enters the cache only after a host catalog confirms the id.
      scheduleCachedSessionCatalogWrite(merged.filter((session) => !pendingCreates.current.has(session.id)));
      const publish = () => {
        setSessionsState(() => sessionsRef.current);
        reconcileUnreadSessions(merged);
      };
      // Approval changes notify useSyncExternalStore synchronously: commit
      // sessions and unread in the same batch so a row never bounces between
      // categories across two commits.
      if (lowPriority && !approvalsChanged) startTransition(publish);
      else publish();
      // Only a host catalog reaches here (never the cache seed or an
      // optimistic local edit), and an empty one is not evidence that every
      // session was deleted: it never reports removals.
      if (!partial && rows.length > 0 && removalListeners.current.size > 0) {
        const present = new Set(rows.map((session) => session.id));
        const removed = current
          .filter((session) => !present.has(session.id) && !pendingDeletes.current.has(session.id))
          .map((session) => session.id);
        if (removed.length > 0) for (const listener of [...removalListeners.current]) listener(removed);
      }
      return merged;
    },
    [reconcileUnreadSessions]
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
    window.addEventListener('mixdog:sessions-refresh', refresh as EventListener);
    return () => {
      document.removeEventListener('visibilitychange', refreshOnReturn);
      window.removeEventListener('mixdog:sessions-refresh', refresh as EventListener);
    };
  }, [refreshSessions]);

  useEffect(() => {
    const host = window.mixdogDesktop;
    if (typeof host?.subscribeSessions !== 'function') return;
    return host.subscribeSessions((next) => {
      refreshVersion.current += 1; // in-flight polls must not overwrite
      const rows = projectSessionRows(next);
      // The push is an exact store scan: a session it dropped was deleted
      // (here, in another window, from the phone, or by a sweep).
      purgeRemovedSessionPreviews(sessionsRef.current, rows, new Set(pendingCreates.current.keys()));
      commitProjectedRows(rows, true);
    });
  }, [commitProjectedRows, projectSessionRows]);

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
