import { useCallback, useEffect, useRef, useState } from 'react';
import type { WorkspaceSelection } from './nav-types';
import { usePageHideFlush } from './layout-persistence';
import { isMobileRemoteSurface } from './mobile-surface';
import {
  type DraftSelection,
  filterPaneLayoutSessions,
  paneActiveSelection,
  paneLeafContainingKey,
  paneLeaves,
} from './pane-layout';
import {
  PANE_LAYOUT_KEY,
  createNewTaskPaneLeaf,
  initialPaneWorkspaceState,
  paneLayoutFileStorage,
  readStoredPaneLayout,
  type PaneWorkspaceState,
} from './pane-workspace-storage';
import { composerScopeHasContent } from './composer-draft';
import { draftHasName } from './draft-pane-prefs-store';
import { safeLocalStorage } from './local-storage';
import { reportRendererFailure } from './RendererRecovery';
import { sectionStoreFor } from './section-store';
import { outParts, setOutPart, useOutParts } from './separate/out-parts';
import { takeTabOut, withTabsHome } from './separate/pane-places';
import { getSessionTabMode } from './session-tab-mode';
import { navigationKey } from './text-format';
import { separateKey } from '../shared/separate-window';
import type { DesktopSessionRecord, DesktopSessionSummary } from '../shared/contract';
import { beginSessionRecordRead, setOpenSessionViews, takeSessionRecord } from './app-session-catalog';
import { isPartialCatalog } from '../shared/session-catalog';
import { isAgentHomeSessionId } from '../shared/core-src/runtime/agent/orchestrator/session/agent-home.mjs';
import { logViewChange, logViewObserved, viewLabel } from './view-change-log';

/** Session ids a persisted tab may address at startup. The session catalog is
 *  authoritative: a pool row never revives a Lead tab (stale rows outlive a
 *  deleted session). Only a worker session spawned by a still-listed Lead keeps
 *  its tab, because worker sessions are opened as tabs but never listed. */
export function restorableSessionIds(
  sessions: ReadonlyArray<{ id?: unknown }> | null | undefined,
  agents: ReadonlyArray<{ sessionId?: unknown; ownerSessionId?: unknown }> | null | undefined
): Set<string> {
  const known = new Set<string>();
  for (const row of Array.isArray(sessions) ? sessions : []) known.add(String(row.id || ''));
  for (const row of Array.isArray(agents) ? agents : []) {
    const sessionId = String(row.sessionId || '');
    const ownerId = String(row.ownerSessionId || '');
    if (sessionId && sessionId !== ownerId && known.has(ownerId)) known.add(sessionId);
  }
  return known;
}

type PoolRows = Parameters<typeof restorableSessionIds>[1];

function sessionIdsOf(layout: PaneWorkspaceState['layout']): string[] {
  return paneLeaves(layout).flatMap((leaf) => leaf.tabs.flatMap((tab) => (tab.kind === 'session' ? [tab.id] : [])));
}

/** A draft someone typed into or named: single-tab mode keeps it open behind. */
export function draftHoldsWork(draft: DraftSelection): boolean {
  const draftKey = draft.draftId || 'default';
  return composerScopeHasContent(`draft:${draftKey}`) || draftHasName(draftKey);
}

/** `state` as this page left it when it loaded again: the stored layout has every tab, some stand in windows of their own. */
function withoutTabsOut(state: PaneWorkspaceState): PaneWorkspaceState {
  let next = state;
  for (const entry of outParts()) {
    const { tab, home } = entry;
    if (!tab || !paneLeafContainingKey(next.layout, navigationKey(tab))) continue;
    const taken = takeTabOut(next, navigationKey(tab), {
      single: getSessionTabMode() === 'single',
      next: () => home?.filler ?? { kind: 'new' },
    });
    if (!taken) continue;
    next = taken.state;
    setOutPart(separateKey(entry.part), { ...entry, home: taken.home });
  }
  return next;
}

/** Startup restore (the stored layout as the initial value, its session tabs
 *  reconciled against the catalog and the pool as they become known), the
 *  live workspace state, and debounced persistence of the tree. */
export function usePaneWorkspaceState(initialSelection: WorkspaceSelection | null) {
  const startupRestore = useRef<{
    stored: PaneWorkspaceState | null;
    mobile: boolean;
    requiresSessionValidation: boolean;
  } | null>(null);
  if (!startupRestore.current) {
    const mobile = isMobileRemoteSurface();
    const storage = safeLocalStorage();
    // Chromium can lose localStorage while the app runs; the main process keeps
    // a file copy of the layout for that. The phone never reads it.
    const raw = readStoredPaneLayout(storage) ?? (mobile ? null : readStoredPaneLayout(paneLayoutFileStorage()));
    // A phone launch is a fresh task boundary: the live page keeps its tabs
    // through transient relay reconnects, but a page restart never revives the
    // PANE/tab list from the previous run.
    const stored = mobile ? null : raw;
    if (mobile) {
      try {
        storage?.removeItem(PANE_LAYOUT_KEY);
      } catch {
        // A fresh in-memory New task still wins when storage is unavailable.
      }
    }
    startupRestore.current = {
      stored,
      mobile,
      requiresSessionValidation: Boolean(
        stored && paneLeaves(stored.layout).some((leaf) => leaf.tabs.some((tab) => tab.kind === 'session'))
      ),
    };
  }
  const restorePlan = startupRestore.current;
  const restoredFromStorage = Boolean(restorePlan.stored);
  const [state, render] = useState<PaneWorkspaceState>(() =>
    withoutTabsOut(initialPaneWorkspaceState(restorePlan.stored, initialSelection))
  );
  // The workspace as it is now. A transition lands here first and is rendered
  // from here, so a handler that runs before the next render reads what the
  // handler before it did.
  const current = useRef(state);
  const trying = useRef(false);
  const setState = useCallback((transition: (prev: PaneWorkspaceState) => PaneWorkspaceState) => {
    const prev = current.current;
    const next = transition(prev);
    current.current = next;
    if (next === prev || trying.current) return;
    logViewObserved(shownLabel(prev), shownLabel(next));
    render(next);
  }, []);
  /** The panes as `change` (commands of this workspace) would leave them; nothing changes. */
  const after = useCallback((change: () => void) => {
    const before = current.current;
    trying.current = true;
    try {
      change();
      return paneLeaves(current.current.layout);
    } finally {
      trying.current = false;
      current.current = before;
    }
  }, []);

  const unresolved = useRef<Set<string> | null>(null);
  if (!unresolved.current) {
    unresolved.current = new Set(
      restorePlan.requiresSessionValidation && restorePlan.stored ? sessionIdsOf(restorePlan.stored.layout) : []
    );
  }
  useEffect(() => {
    const open = sessionIdsOf(state.layout);
    setOpenSessionViews(open);
    const pending = unresolved.current!;
    if (!pending.size) return;
    const shown = new Set(open);
    for (const id of [...pending]) if (!shown.has(id)) pending.delete(id);
  }, [state.layout]);
  // biome-ignore lint/correctness/useExhaustiveDependencies: bootstrap validation runs once; setState is a useCallback with no dependencies, current a ref
  useEffect(() => {
    const pending = unresolved.current!;
    if (!pending.size) return undefined;
    return validateRestoredSessions(pending, setState, () => new Set(sessionIdsOf(current.current.layout)));
  }, []);

  const out = useOutParts();
  const fileCopy = useRef<string | null>(null);
  const persistState = useCallback(() => {
    // The live layout, unconfirmed tabs included: they are the user's.
    const serialized = JSON.stringify(withTabsHome(state, [...out.values()], draftHoldsWork));
    try {
      window.localStorage.setItem(PANE_LAYOUT_KEY, serialized);
    } catch {
      // Layout persistence is a convenience only.
    }
    // The main process keeps the same text in a profile file, for when
    // Chromium loses localStorage. The phone never restores tabs: no file.
    if (restorePlan.mobile || fileCopy.current === serialized) return;
    fileCopy.current = serialized;
    window.mixdogDesktop?.writePaneLayoutFile?.(serialized);
  }, [restorePlan, state, out]);
  usePageHideFlush(persistState);
  useEffect(() => {
    // Focus, drag and tab operations must paint before the synchronous storage
    // write. The short debounce also collapses resize/reorder bursts.
    const timer = window.setTimeout(persistState, 120);
    return () => window.clearTimeout(timer);
  }, [persistState]);

  return { state, current, setState, after, restoredFromStorage };
}

function withoutSessions(prev: PaneWorkspaceState, rejected: ReadonlySet<string>): PaneWorkspaceState {
  const keep = new Set(sessionIdsOf(prev.layout).filter((id) => !rejected.has(id)));
  const pruned = filterPaneLayoutSessions(prev.layout, keep);
  if (pruned === prev.layout) return prev;
  const layout = pruned ?? createNewTaskPaneLeaf();
  const leaves = paneLeaves(layout);
  return {
    layout,
    focusedLeafId: leaves.some((leaf) => leaf.id === prev.focusedLeafId) ? prev.focusedLeafId : leaves[0].id,
  };
}

/** The focused pane's shown tab, as the view-change log names it. */
function shownLabel(state: PaneWorkspaceState): string {
  const focused = paneLeaves(state.layout).find((leaf) => leaf.id === state.focusedLeafId);
  return viewLabel(focused ? paneActiveSelection(focused) : null);
}

/** The core's own record of `sessionId`; `gone` when the core answers that the session does not exist (`threadNotFound`
 *  to that read). Any other failure is no such evidence and gives nothing. */
async function readRestoredSession(sessionId: string): Promise<DesktopSessionRecord | 'gone' | null> {
  const read = window.mixdogDesktop?.readSessionRecord;
  if (typeof read !== 'function') return null;
  try {
    return await read(sessionId);
  } catch (error) {
    const detail = (error as { detail?: { kind?: unknown; data?: { reason?: unknown } } } | null)?.detail;
    return detail?.kind === 'rpc' && detail.data?.reason === 'threadNotFound' ? 'gone' : null;
  }
}

/** Judges the restored session tabs in `pending` once the catalog and the pool
 *  are both known; empties `pending` when it judged. A tab neither lists is
 *  not gone for that: the core is asked for its session's record. Its answer
 *  that the session does not exist closes the tab; the record it answers is
 *  held for the tab (`takeSessionRecord`), so the view has its mode and its
 *  deleted-bot mark with no list carrying them. A read that fails otherwise is
 *  made again on the next catalog the host hears from the core, while the tab
 *  is open and no list carries it. Returns the teardown. */
function validateRestoredSessions(
  pending: Set<string>,
  setState: (transition: (prev: PaneWorkspaceState) => PaneWorkspaceState) => void,
  shownSessions: () => ReadonlySet<string>
): () => void {
  let active = true;
  let mounted = true;
  let catalog: DesktopSessionSummary[] | undefined;
  let pool: PoolRows | undefined;
  let pushed = false;
  const stops: Array<(() => void) | undefined> = [];
  const finish = () => {
    active = false;
    for (const stop of stops.splice(0)) stop?.();
  };
  const close = (sessionId: string) =>
    setState((prev) => {
      const next = withoutSessions(prev, new Set([sessionId]));
      logViewChange('session-not-found', shownLabel(next), shownLabel(prev));
      return next;
    });
  const api = window.mixdogDesktop;
  // Records the core has not given yet, and the reads out now.
  const unread = new Set<string>();
  const reading = new Set<string>();
  let stopRetry: (() => void) | undefined;
  const settled = () => {
    if (unread.size || reading.size) return;
    stopRetry?.();
    stopRetry = undefined;
  };
  const readRecord = (id: string) => {
    if (reading.has(id)) return;
    reading.add(id);
    unread.delete(id);
    beginSessionRecordRead(id);
    void readRestoredSession(id).then((record) => {
      reading.delete(id);
      if (!mounted) return;
      if (record === null) unread.add(id);
      else if (record !== 'gone') takeSessionRecord(id, record);
      else {
        takeSessionRecord(id, null);
        if (!isAgentHomeSessionId(id)) close(id);
      }
      settled();
    });
  };
  const validate = () => {
    if (!active || !catalog || !pool) return;
    const established = restorableSessionIds(catalog, pool);
    // An agent's home keeps its fixed id for good: emptied by a clear, the
    // catalog leaves it out, yet it is that agent's chat. Its record is read
    // all the same: a deleted bot's home is marked by it.
    const unlisted = [...pending].filter((id) => !established.has(id));
    pending.clear();
    finish();
    if (!unlisted.length || typeof api?.readSessionRecord !== 'function') return;
    // A catalog is the core answering again (after a reconnect, its roster is read anew): the reads that failed go out
    // again, except for a tab closed since or a session a list now carries.
    stopRetry = api.subscribeSessions?.((rows) => {
      const listed = new Set(rows.map((row) => row.id));
      const shown = shownSessions();
      for (const id of [...unread]) {
        if (!listed.has(id) && shown.has(id)) readRecord(id);
        else {
          unread.delete(id);
          takeSessionRecord(id, null);
        }
      }
      settled();
    });
    for (const id of unlisted) readRecord(id);
  };
  const takeCatalog = (rows: DesktopSessionSummary[]) => {
    catalog = rows;
    validate();
  };
  // Subscribed before the read is issued: a push that lands meanwhile is not lost.
  stops.push(
    api?.subscribeSessions?.((rows) => {
      if (isPartialCatalog(rows)) return;
      pushed = true;
      takeCatalog(rows);
    })
  );
  const sections = sectionStoreFor(api);
  const takePool = () => {
    const entry = sections?.get('agentPool');
    pool = entry ? (entry.value as PoolRows) : undefined;
    validate();
  };
  stops.push(sections?.subscribe('agentPool', takePool));
  takePool();
  const listSessions = api?.listSessions;
  if (typeof listSessions === 'function') {
    void Promise.resolve()
      .then(listSessions)
      .then(
        (rows) => {
          // A first page is not the catalog (a pane of a later page's session would be judged missing): the whole list follows by push.
          if (active && !pushed && !isPartialCatalog(rows)) takeCatalog(rows);
        },
        (error: unknown) => {
          if (!active) return;
          reportRendererFailure('unhandled-rejection', error, {
            components: ['PaneWorkspaceRestore'],
            failureCode: 'pane-catalog-unavailable',
          });
        }
      );
  }
  return () => {
    mounted = false;
    finish();
    stopRetry?.();
  };
}
