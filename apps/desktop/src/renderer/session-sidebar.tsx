import React, { useCallback, useEffect, useMemo, useReducer, useRef, useState } from 'react';
import { projectSessionOrdering, rowsOfIds, type SessionOrderingProjection } from './session-sidebar-ordering';
import { projectIdentity } from './project-catalog-cache';
import type { DesktopProjectSummary, DesktopSessionSummary } from '../shared/contract';
import { confirmAction } from './app-confirm';
import { t } from './i18n';
import { isMobileDeviceSurface, usePhoneSurfaceMarked } from './mobile-surface';
import { useScrollProgress } from './scroll-progress';
import type { NavigationSelection } from './nav-types';
import {
  RECENT_SESSION_INITIAL_ROWS,
  nextSessionRowLimit,
  useSidebarListScroll,
  useUserScrollHold,
} from './session-sidebar-scroll';
import {
  SidebarMotionCapture,
  useKeptOrder,
  useSidebarCategoryMotionCapture,
  useSidebarCategoryMotionPlay,
} from './session-sidebar-motion';
import {
  useCustomOrderSync,
  useProjectFolderState,
  useSessionRowReorder,
  useSidebarBootSurface,
  useSidebarOpenState,
  useSidebarSessionFilter,
  useSidebarHiddenSections,
} from './session-sidebar-state';
import { useSidebarMenus } from './session-sidebar-menus';
import {
  createRowReorderCache,
  renderSessionRow,
  sessionOrderMenuItems,
  sessionPanelHeader,
  sessionsSurface,
  type SessionRowContext,
  type SidebarSectionContext,
  sidebarSectionShown,
} from './session-sidebar-render';
import { commandSessionIds, sessionAttentionOf, useSessionAttentionIndex } from './session-attention-index';
import {
  PLACING_GROUPS,
  placeStatusSessions,
  restingRows,
  type SidebarStatusPlacement,
} from './session-sidebar-status-groups';
import { permanentBotDeleteMessage, sessionLabel } from './session-sidebar-rows';
import {
  MIN_SIDEBAR_WIDTH,
  MAX_SIDEBAR_WIDTH,
  clampSidebarWidth,
  storedSidebarWidth,
  persistSidebarWidth,
  SidebarPanelHeaderSlot,
  sidebarResizeHandle,
  type SidebarResizeStart,
  groupProjectSessions,
  projectBranchKey,
  splitBranchRows,
  shownProjectGroups,
  type ProjectSessionGroup,
  type SectionSessionDrop,
  type SessionGapDrop,
} from './session-sidebar-sections';
import { withOpen, type OpenMap } from './sidebar-open-state';
import { groupForkRows, type ForkRowRole } from './session-fork-groups';
import { SIDEBAR_PROJECT_PREFIX, SIDEBAR_SECTION_PREFIX } from './bot-order-store';
import { useSharedSidebarOrder } from './use-shared-sidebar-order';
import {
  applySessionOrder,
  readCustomOrders,
  readOrderPrefs,
  writeCustomOrders,
  writeOrderPrefs,
  type CustomSessionOrders,
  type SessionOrderPrefs,
} from './session-order';
import { ScmContextMenu } from './ScmContextMenu';
import { SettingsConfirmDialog } from './settings/capability-controls';
import { useStableEvent } from './use-stable-event';
import { useSidebarAgents, type SidebarRoomRow } from './session-sidebar-agents';
import type { AgentContact } from './agent-contacts-model';
import { agentContactMenuItems, agentRoomMenuItems, restoreAgent } from './agent-profile-actions';

/** The "work in progress" confirmation: archiving or deleting a busy session
 *  waits for it; `run` is the action the confirm button performs. */
interface BusyPrompt {
  kind: 'archive' | 'delete';
  count: number;
  name: string;
  run(): void;
}
type BusyGuard = (kind: BusyPrompt['kind'], ids: readonly string[], run: () => void, confirmedRun?: () => void) => void;

function busyPromptOptions(prompt: BusyPrompt) {
  const archive = prompt.kind === 'archive';
  const many = prompt.count > 1;
  const name = prompt.name;
  const total = prompt.count;
  let description: string;
  if (archive) {
    description = many
      ? t(
          '{{total}} of these sessions have work in progress. Archiving hides them, but does not stop the running work.',
          {
            total,
          }
        )
      : t('"{{name}}" has work in progress. Archiving hides it, but does not stop the running work.', { name });
  } else {
    description = many
      ? t('{{total}} of these sessions have work in progress. Deleting stops the running work and removes them.', {
          total,
        })
      : t('"{{name}}" has work in progress. Deleting stops the running work and removes the session.', { name });
  }
  return {
    title: t('This session has work in progress'),
    description,
    confirmLabel: archive ? t('Archive') : t('Delete'),
    danger: !archive,
    onConfirm: prompt.run,
  };
}

/** Runs `run`, which archives or deletes the sessions, once their unsaved files are saved or discarded. */
type CloseSessions = (sessionIds: readonly string[], run: () => void) => void;

/** Archive and delete, guarded: a busy session asks first (the prompt state),
 *  a deleted bot's archived chat restores or goes for good with its bot. */
function useBusyGuardedActions({
  sessions,
  workingSessionIds,
  attentionIndex,
  editor,
  onArchiveSession,
  onDeleteSession,
  onCloseSessions,
}: {
  sessions: readonly DesktopSessionSummary[];
  workingSessionIds: ReadonlySet<string> | undefined;
  attentionIndex: ReturnType<typeof useSessionAttentionIndex>;
  editor: ReturnType<typeof useSessionEditor>;
  onArchiveSession(sessionId: string, archived: boolean): Promise<void>;
  onDeleteSession(sessionId: string): Promise<void>;
  onCloseSessions: CloseSessions;
}) {
  // Busy = the same signals the row status shows: a running turn, a turn
  // waiting on the user, or a session waiting on background work.
  const isBusy = (sessionId: string) =>
    workingSessionIds?.has(sessionId) === true ||
    attentionIndex.needsUser.has(sessionId) ||
    attentionIndex.waiting.has(sessionId);
  const [busyPrompt, setBusyPrompt] = useState<BusyPrompt | null>(null);
  const guardBusy = useStableEvent<Parameters<BusyGuard>, void>((kind, ids, run, confirmedRun = run) => {
    // The commands a finished answer left running show on no row.
    const withCommands = commandSessionIds();
    const busyIds = ids.filter((id) => isBusy(id) || withCommands.has(id));
    if (busyIds.length === 0) {
      run();
      return;
    }
    const first = sessions.find((session) => session.id === busyIds[0]);
    setBusyPrompt({ kind, count: busyIds.length, name: first ? sessionLabel(first) : '', run: confirmedRun });
  });
  const guardClosing = useStableEvent<Parameters<BusyGuard>, void>((kind, ids, run) =>
    guardBusy(kind, ids, () => onCloseSessions(ids, run))
  );
  const archiveSession = useStableEvent((sessionId: string, archived: boolean) => {
    // Restoring a deleted bot's archived chat restores the bot; the host
    // brings its chat back out of 보관됨.
    const row = archived ? undefined : sessions.find((session) => session.id === sessionId);
    if (row?.agentDeleted === true && row.agentHome) {
      return restoreAgent({}, row.agentHome, sessionLabel(row)).then(() => undefined);
    }
    if (!archived) return onArchiveSession(sessionId, false);
    guardClosing('archive', [sessionId], () => void onArchiveSession(sessionId, true).catch(() => {}));
    return Promise.resolve();
  });
  /** Settled at once while the save question holds the deletion back. */
  const deleteSession = useStableEvent((sessionId: string) => {
    let done = Promise.resolve();
    onCloseSessions([sessionId], () => {
      done = onDeleteSession(sessionId).catch(() => {});
    });
    return done;
  });
  // Idle: arm the row's inline confirm. Busy: the dialog is the confirmation.
  const requestDelete = useStableEvent((sessionId: string) => {
    // A deleted bot's archived chat goes for good with the bot: asked in plain words.
    const row = sessions.find((session) => session.id === sessionId);
    if (row?.agentDeleted === true) {
      void confirmAction(permanentBotDeleteMessage(sessionLabel(row)), {
        key: `bot-delete-forever:${sessionId}`,
        danger: true,
        confirmLabel: t('Delete'),
      }).then((approved) => {
        if (approved) return deleteSession(sessionId);
      });
      return;
    }
    guardBusy(
      'delete',
      [sessionId],
      () => editor.setConfirmingSessionId(sessionId),
      () => void deleteSession(sessionId)
    );
  });
  return { busyPrompt, setBusyPrompt, guardClosing, archiveSession, deleteSession, requestDelete };
}

const NO_PROJECTS: readonly DesktopProjectSummary[] = [];
/** Default top-to-bottom order of the session categories; the user can drag
 *  any heading to reorder them. */
const SIDEBAR_SECTIONS = ['agents', 'favorites', 'needs', 'working', 'recent', 'projects', 'archived'] as const;

/** The sidebar's width: persisted, clamped, and flushed on pagehide mid-drag. */
function useSidebarWidth() {
  const [sidebarWidth, setSidebarWidth] = useState(storedSidebarWidth);
  const resizeStart = useRef<SidebarResizeStart | null>(null);
  const updateSidebarWidth = useCallback((value: number) => {
    const next = clampSidebarWidth(value);
    setSidebarWidth(next);
    persistSidebarWidth(next);
  }, []);
  useEffect(() => {
    const flushPendingWidth = () => {
      const pendingWidth = resizeStart.current?.pendingWidth;
      if (pendingWidth === undefined) return;
      persistSidebarWidth(clampSidebarWidth(pendingWidth));
    };
    window.addEventListener('pagehide', flushPendingWidth);
    return () => window.removeEventListener('pagehide', flushPendingWidth);
  }, []);
  const finishSidebarResize = useCallback(() => {
    const pendingWidth = resizeStart.current?.pendingWidth;
    resizeStart.current = null;
    document.body.classList.remove('session-sidebar-resizing');
    if (pendingWidth !== undefined && pendingWidth !== sidebarWidth) {
      updateSidebarWidth(pendingWidth);
    }
  }, [sidebarWidth, updateSidebarWidth]);
  useEffect(() => () => document.body.classList.remove('session-sidebar-resizing'), []);
  return { sidebarWidth, resizeStart, updateSidebarWidth, finishSidebarResize };
}

/** Warms the first of `likelyRows` (the sessions most likely opened next)
 *  during idle time; returns the per-row prefetch request. */
export function useSessionPrefetch(
  onPrefetchSession: ((sessionId: string) => Promise<boolean>) | undefined,
  open: boolean,
  sessionsReady: boolean,
  likelyRows: readonly DesktopSessionSummary[]
) {
  // Every press or focus asks again: the shared read and its caches dedupe
  // what is held or in flight, and a failed or outdated one is made anew.
  const requestPrefetch = useCallback(
    (sessionId: string) => {
      void onPrefetchSession?.(sessionId).catch(() => undefined);
    },
    [onPrefetchSession]
  );
  useEffect(() => {
    if (!open || !sessionsReady || !onPrefetchSession) return undefined;
    if (!isMobileDeviceSurface()) return undefined;
    const sessionIds = likelyRows.slice(0, 2).map((session) => session.id);
    if (sessionIds.length === 0) return undefined;
    const host = window as typeof window & {
      requestIdleCallback?: (callback: () => void, options?: { timeout?: number }) => number;
      cancelIdleCallback?: (handle: number) => void;
    };
    const warm = () => sessionIds.forEach(requestPrefetch);
    const idle = host.requestIdleCallback?.(warm, { timeout: 800 });
    const timer = idle === undefined ? window.setTimeout(warm, 160) : 0;
    return () => {
      if (idle !== undefined) host.cancelIdleCallback?.(idle);
      if (timer) window.clearTimeout(timer);
    };
  }, [onPrefetchSession, open, requestPrefetch, sessionsReady, likelyRows]);
  return requestPrefetch;
}

/** Inline rename and delete-confirmation state of the session rows. */
function useSessionEditor(
  sessions: readonly DesktopSessionSummary[],
  onRenameSession: (sessionId: string, title: string) => Promise<void>
) {
  const [editingSessionId, setEditingSessionId] = useState('');
  const [sessionTitleDraft, setSessionTitleDraft] = useState('');
  const [sessionTitleInvalid, setSessionTitleInvalid] = useState(false);
  const [confirmingSessionId, setConfirmingSessionId] = useState('');
  const [deletingSessionId, setDeletingSessionId] = useState('');
  const openSessionEditor = useCallback((session: DesktopSessionSummary) => {
    setConfirmingSessionId('');
    setEditingSessionId(session.id);
    setSessionTitleDraft(sessionLabel(session));
    setSessionTitleInvalid(false);
  }, []);
  const closeSessionEditor = useCallback(() => {
    setEditingSessionId('');
    setSessionTitleDraft('');
    setSessionTitleInvalid(false);
  }, []);
  const commitSessionEditor = useCallback(
    (session: DesktopSessionSummary, fromBlur = false) => {
      const title = sessionTitleDraft.trim();
      if (!title) {
        setSessionTitleInvalid(true);
        if (fromBlur) closeSessionEditor();
        return;
      }
      closeSessionEditor();
      if (title === sessionLabel(session)) return;
      void onRenameSession(session.id, title);
    },
    [closeSessionEditor, onRenameSession, sessionTitleDraft]
  );
  useEffect(() => {
    if (confirmingSessionId && !sessions.some((session) => session.id === confirmingSessionId)) {
      setConfirmingSessionId('');
    }
  }, [confirmingSessionId, sessions]);
  return {
    editingRowKey: editingSessionId,
    editingSessionId,
    sessionTitleDraft,
    setSessionTitleDraft,
    sessionTitleInvalid,
    confirmingSessionId,
    setConfirmingSessionId,
    deletingSessionId,
    setDeletingSessionId,
    openSessionEditor,
    closeSessionEditor,
    commitSessionEditor,
  };
}

/** Sessions in sidebar order: activity-sorted task rows, split into favorites and
 *  the rest, with the user's list-order preferences applied. */
function useSessionOrdering(
  sessions: readonly DesktopSessionSummary[],
  hasSessionSurface: boolean,
  showAgents: boolean,
  contactHomeIds: ReadonlySet<string> | null
) {
  const projectionRef = useRef<SessionOrderingProjection | undefined>(undefined);
  const projection = useMemo(() => {
    const next = projectSessionOrdering(sessions, hasSessionSurface, showAgents, contactHomeIds, projectionRef.current);
    projectionRef.current = next;
    return next;
  }, [hasSessionSurface, sessions, showAgents, contactHomeIds]);
  const sessionsById = useMemo(() => new Map(sessions.map((session) => [session.id, session])), [sessions]);
  const allRows = useMemo(() => rowsOfIds(projection.allIds, sessionsById), [projection.allIds, sessionsById]);
  const [orderPrefs, setOrderPrefs] = useState(readOrderPrefs);
  const [customOrders, setCustomOrders] = useState(readCustomOrders);
  const activityFavoriteRows = useMemo(
    () => rowsOfIds(projection.favoriteIds, sessionsById),
    [projection.favoriteIds, sessionsById]
  );
  const favoriteRows = useMemo(
    () => applySessionOrder(activityFavoriteRows, orderPrefs.favorites, customOrders.favorites),
    [activityFavoriteRows, orderPrefs.favorites, customOrders.favorites]
  );
  // Every unarchived session: what is not shown by 즐겨찾기 or a status group
  // (each may be hidden) rests in 최근 or its folder.
  const liveRows = useMemo(() => allRows.filter((session) => !session.archived), [allRows]);
  const rows = useMemo(
    () => applySessionOrder(liveRows, orderPrefs.sessions, customOrders.recent),
    [liveRows, orderPrefs.sessions, customOrders.recent]
  );
  const updateOrderPrefs = useCallback((update: Partial<SessionOrderPrefs>) => {
    setOrderPrefs((current) => {
      const next = { ...current, ...update };
      writeOrderPrefs(next);
      return next;
    });
  }, []);
  const updateCustomOrders = useCallback((update: (current: CustomSessionOrders) => CustomSessionOrders) => {
    setCustomOrders((current) => {
      const next = update(current);
      if (next !== current) writeCustomOrders(next);
      return next;
    });
  }, []);
  return {
    allRows,
    activityOrder: projection.allIds,
    orderPrefs,
    customOrders,
    activityFavoriteRows,
    favoriteRows,
    liveRows,
    rows,
    updateOrderPrefs,
    updateCustomOrders,
  };
}

/** Bulk archive/restore/delete over a list of rows; one bulk action at a time.
 *  A restore goes through `restoreSession`, the row's own restore (a deleted
 *  bot's chat comes back with its bot); archiving asks about busy sessions
 *  once for the whole batch, then archives each plainly. */
function useBulkArchiveActions(
  archivedRows: readonly DesktopSessionSummary[],
  onArchiveSession: (sessionId: string, archived: boolean) => Promise<void>,
  restoreSession: (sessionId: string, archived: false) => Promise<void>,
  onDeleteSession: (sessionId: string) => Promise<void>,
  guardBusy: BusyGuard
) {
  const [bulkAction, setBulkAction] = useState<'' | 'archive-recent' | 'restore' | 'delete'>('');
  const updateSessionArchives = useCallback(
    async (action: 'archive-recent' | 'restore', targets: readonly DesktopSessionSummary[], archived: boolean) => {
      if (bulkAction || targets.length === 0) return;
      const run = async () => {
        setBulkAction(action);
        try {
          await Promise.all(
            targets.map(async (session) => {
              try {
                await (archived ? onArchiveSession(session.id, true) : restoreSession(session.id, false));
              } catch {
                // The row-level action restores failures; continue with the rest.
              }
            })
          );
        } finally {
          setBulkAction('');
        }
      };
      if (archived)
        guardBusy(
          'archive',
          targets.map((session) => session.id),
          () => void run()
        );
      else await run();
    },
    [bulkAction, guardBusy, onArchiveSession, restoreSession]
  );
  const deleteAllArchived = useCallback(async () => {
    if (bulkAction || archivedRows.length === 0) return;
    const run = async () => {
      setBulkAction('delete');
      try {
        for (const session of archivedRows) {
          try {
            await onDeleteSession(session.id);
          } catch {
            // Failed rows stay archived; continue deleting the remaining rows.
          }
        }
      } finally {
        setBulkAction('');
      }
    };
    guardBusy(
      'delete',
      archivedRows.map((session) => session.id),
      () => void run()
    );
  }, [bulkAction, archivedRows, guardBusy, onDeleteSession]);
  return { bulkAction, updateSessionArchives, deleteAllArchived };
}

/** Registered projects as sidebar folders over the session rows: grouping and
 *  the user's folder order. A folder shows the project's sessions no placing
 *  group (즐겨찾기, a status group) shows. */
function useProjectGroups({
  allRows,
  projects,
  revealedProject,
  orderPrefs,
  customOrders,
  updateProjectOpen,
  statusPlacement,
  folderShown,
}: {
  allRows: readonly DesktopSessionSummary[];
  projects: readonly DesktopProjectSummary[];
  revealedProject: { path: string; nonce: number } | undefined;
  orderPrefs: SessionOrderPrefs;
  customOrders: CustomSessionOrders;
  updateProjectOpen: (update: (current: OpenMap) => OpenMap) => void;
  statusPlacement: SidebarStatusPlacement;
  /** Whether a folder shows, for Alt+Arrow to step over the ones that do not. */
  folderShown(key: string): boolean;
}) {
  // Membership holds every unarchived session of the project (drops, menus,
  // the custom order); the folder shows only the ones resting there.
  const activityProjectGroups = useMemo(
    () =>
      projects.length === 0
        ? []
        : groupProjectSessions(
            projects,
            allRows.filter((session) => !session.archived)
          ),
    [allRows, projects]
  );
  const activityProjectKeys = useMemo(() => activityProjectGroups.map((group) => group.key), [activityProjectGroups]);
  const projectOrder = useSharedSidebarOrder(
    SIDEBAR_PROJECT_PREFIX,
    'mixdog:session-sidebar-project-order',
    activityProjectKeys,
    { dropAnchor: ':scope > .project-folder', accepts: (_source, target) => folderShown(target) }
  );
  const projectOrders = useMemo(() => {
    const orders = new Map<string, DesktopSessionSummary[]>();
    for (const group of activityProjectGroups) {
      orders.set(group.key, applySessionOrder(group.rows, orderPrefs.sessions, customOrders[`project:${group.key}`]));
    }
    return orders;
  }, [activityProjectGroups, customOrders, orderPrefs.sessions]);
  const projectGroups = useMemo(() => {
    const byKey = new Map(activityProjectGroups.map((group) => [group.key, group]));
    return projectOrder.orderedIds.flatMap((key) => {
      const group = byKey.get(key);
      if (!group) return [];
      const rows = restingRows(projectOrders.get(key) ?? group.rows, statusPlacement);
      return [{ ...group, rows, shownElsewhere: group.rows.length - rows.length }];
    });
  }, [activityProjectGroups, projectOrders, projectOrder.orderedIds, statusPlacement]);
  useProjectReveal(activityProjectGroups, revealedProject, updateProjectOpen);
  return { activityProjectGroups, projectOrder, projectGroups, projectOrders };
}

/** Keeps the selected session's row in view of the list: each time it comes
 *  to rest (selected, or moved there by its status), its resting place opens:
 *  최근, or its project folder (and branch) with enough rows shown to reach
 *  it. Once per arrival, so folding it again while the session stays there
 *  sticks. A status group, like 즐겨찾기 and 보관됨, keeps the user's fold:
 *  its folded heading carries the session's mark. */
function useSelectedSessionReveal({
  selectedId,
  statusPlacement,
  recentRows,
  projectGroups,
  openSection,
  updateProjectOpen,
  revealProjectRows,
}: {
  selectedId: string;
  statusPlacement: SidebarStatusPlacement;
  recentRows: readonly DesktopSessionSummary[];
  projectGroups: readonly ProjectSessionGroup[];
  openSection(section: string): void;
  updateProjectOpen: (update: (current: OpenMap) => OpenMap) => void;
  revealProjectRows(key: string, rows: number): void;
}) {
  const revealedRef = useRef('');
  useEffect(() => {
    if (!selectedId) {
      revealedRef.current = '';
      return;
    }
    const holds = (rows: readonly DesktopSessionSummary[]) => rows.some((session) => session.id === selectedId);
    let status = '';
    if (statusPlacement.needs.includes(selectedId)) status = 'needs';
    else if (statusPlacement.working.includes(selectedId)) status = 'working';
    const section = status || (holds(recentRows) ? 'recent' : '');
    const group = section ? undefined : projectGroups.find((candidate) => holds(candidate.rows));
    const home = section || (group ? `project:${group.key}` : '');
    // Not listed yet (the catalog lands after the selection): wait for it.
    if (!home || revealedRef.current === `${selectedId}\n${home}`) return;
    revealedRef.current = `${selectedId}\n${home}`;
    if (status) return;
    if (!group) {
      openSection('recent');
      return;
    }
    // In a project split by branch, the session's branch sub-category opens
    // and shows all its rows; else the folder shows the fork groups up to it.
    const branch = splitBranchRows(group.rows).branches.find((candidate) => holds(candidate.rows));
    updateProjectOpen((current) => {
      const opened = withOpen(current, group.key, true);
      return branch ? withOpen(opened, projectBranchKey(group.key, branch.name), true) : opened;
    });
    if (branch) return;
    let covered = 0;
    for (const fork of groupForkRows(group.rows)) {
      covered += 1 + fork.forks.length;
      if (fork.session.id === selectedId || holds(fork.forks)) break;
    }
    revealProjectRows(group.key, covered);
  }, [selectedId, statusPlacement, recentRows, projectGroups, openSection, updateProjectOpen, revealProjectRows]);
}

/** Opens and scrolls to the folder of a newly added project. */
function useProjectReveal(
  activityProjectGroups: readonly ProjectSessionGroup[],
  revealedProject: { path: string; nonce: number } | undefined,
  updateProjectOpen: (update: (current: OpenMap) => OpenMap) => void
) {
  const revealedNonceRef = useRef(revealedProject?.nonce ?? 0);
  useEffect(() => {
    if (!revealedProject || revealedNonceRef.current === revealedProject.nonce) return;
    const key = projectIdentity(revealedProject.path);
    if (!activityProjectGroups.some((group) => group.key === key)) return;
    revealedNonceRef.current = revealedProject.nonce;
    updateProjectOpen((current) => withOpen(current, key, true));
    window.requestAnimationFrame(() =>
      document.querySelector(`[data-project-key="${CSS.escape(key)}"]`)?.scrollIntoView({ block: 'nearest' })
    );
  }, [activityProjectGroups, revealedProject, updateProjectOpen]);
}

/** Drop keys of the Favorites and Recent sections; project keys are paths, so no clash. */
const FAVORITES_DROP_KEY = ':favorites';
const RECENT_DROP_KEY = ':recent';

const NO_DRAG = { id: '', from: '' };

/** Gap between open sections (10-rail-pages.css `.sidebar-recent + .sidebar-recent`). */
const DROP_ZONE_REACH = 20;

/** Key of the drop target nearest the pointer, within the section gap. */
function nearestDropZone(event: React.DragEvent<HTMLElement>): string {
  let best = '';
  let bestDistance = Number.POSITIVE_INFINITY;
  for (const zone of event.currentTarget.querySelectorAll<HTMLElement>('[data-session-drop-zone]')) {
    const { top, bottom } = zone.getBoundingClientRect();
    const distance = Math.max(top - event.clientY, event.clientY - bottom, 0);
    if (distance <= DROP_ZONE_REACH && distance < bestDistance) {
      best = zone.dataset.sessionDropZone ?? '';
      bestDistance = distance;
    }
  }
  return best;
}

/** Dragging a session row onto a project folder moves it there; onto
 *  Favorites, it stars it; onto Recent, it leaves the grouping it came from. */
function useSessionFolderDrop(
  activityProjectGroups: readonly ProjectSessionGroup[],
  onMoveSessionToProject: ((sessionId: string, projectPath: string) => Promise<void>) | undefined,
  updateProjectOpen: (update: (current: OpenMap) => OpenMap) => void,
  allRows: readonly DesktopSessionSummary[],
  onFavoriteSession: (sessionId: string, favorite: boolean) => Promise<void>
) {
  // Dragging a session row over a project folder moves it there. Only the
  // folder the session is not already in is a valid target; anything else
  // gets no highlight and no drop.
  const sessionGroupKeys = useMemo(() => {
    const keys = new Map<string, string>();
    for (const group of activityProjectGroups) for (const session of group.rows) keys.set(session.id, group.key);
    return keys;
  }, [activityProjectGroups]);
  // The dragged session and the list its drag started in (the row's list
  // key: 'favorites', 'recent' or 'project:<key>').
  const [dragged, setDragged] = useState(NO_DRAG);
  const draggedSessionId = dragged.id;
  const dragTold = useRef(0);
  // Told once the dragstart is over: the empty sections and folders a drag brings in move the rows, and Chromium ends a
  // drag at once whose row is not under the pointer when its dragstart returns.
  const setDraggedSession = useCallback((id: string, from = '') => {
    window.clearTimeout(dragTold.current);
    if (id) dragTold.current = window.setTimeout(() => setDragged({ id, from }));
    else setDragged(NO_DRAG);
  }, []);
  useEffect(() => () => window.clearTimeout(dragTold.current), []);
  const [sessionDropKey, setSessionDropKey] = useState('');
  // The native event a drop target already took, so the scroller above it
  // neither re-handles nor clears it.
  const claimedEvent = useRef<Event | null>(null);
  const claimOver = (event: React.DragEvent<HTMLElement>, key: string) => {
    event.preventDefault();
    claimedEvent.current = event.nativeEvent;
    event.dataTransfer.dropEffect = 'move';
    setSessionDropKey(key);
  };
  const leave = (event: React.DragEvent<HTMLElement>, key: string) => {
    if (event.currentTarget.contains(event.relatedTarget as Node | null)) return;
    setSessionDropKey((current) => (current === key ? '' : current));
  };
  const takeDrop = (event: React.DragEvent<HTMLElement>): string => {
    event.preventDefault();
    claimedEvent.current = event.nativeEvent;
    const sessionId = draggedSessionId;
    setSessionDropKey('');
    setDragged(NO_DRAG);
    return sessionId;
  };
  const moveSession = (sessionId: string, projectPath: string) => {
    void onMoveSessionToProject?.(sessionId, projectPath).catch(() => {});
  };
  const canDropSession = (group: ProjectSessionGroup) =>
    Boolean(onMoveSessionToProject && draggedSessionId) && sessionGroupKeys.get(draggedSessionId) !== group.key;
  const sessionDrop = onMoveSessionToProject && {
    activeKey: sessionDropKey,
    dragging: Boolean(draggedSessionId),
    onDragOver: (group: ProjectSessionGroup, event: React.DragEvent<HTMLElement>) => {
      if (!canDropSession(group)) {
        setSessionDropKey('');
        return false;
      }
      claimOver(event, group.key);
      return true;
    },
    onDragLeave: (group: ProjectSessionGroup, event: React.DragEvent<HTMLElement>) => leave(event, group.key),
    onDrop: (group: ProjectSessionGroup, event: React.DragEvent<HTMLElement>) => {
      if (!canDropSession(group)) return false;
      const sessionId = takeDrop(event);
      updateProjectOpen((current) => withOpen(current, group.key, true));
      moveSession(sessionId, group.path);
      return true;
    },
  };
  // Favorites takes a dragged session that is not starred yet (and not
  // archived: Favorites hides archived rows); a favorite's own drag keeps
  // reordering the list.
  const favoriteCandidateIds = useMemo(
    () => new Set(allRows.filter((session) => !session.favorite && !session.archived).map((session) => session.id)),
    [allRows]
  );
  // Favorites and Recent: one target spanning the whole section.
  const sectionDrop = (key: string, available: boolean, drop: (sessionId: string) => void): SectionSessionDrop => ({
    key,
    available,
    active: sessionDropKey === key,
    onDragOver: (event) => {
      if (!available) return false;
      claimOver(event, key);
      return true;
    },
    onDragLeave: (event) => leave(event, key),
    onDrop: (event) => {
      if (!available) return false;
      drop(takeDrop(event));
      return true;
    },
  });
  const favoriteDrop = sectionDrop(
    FAVORITES_DROP_KEY,
    Boolean(draggedSessionId) && favoriteCandidateIds.has(draggedSessionId),
    (sessionId) => void onFavoriteSession(sessionId, true).catch(() => {})
  );
  // Recent takes a session back out of the grouping its drag started in: out
  // of Favorites it is unstarred, out of a project folder it leaves the
  // project (the menu's Remove from project). Recent's own rows keep
  // reordering the list.
  const fromFavorites = dragged.from === 'favorites';
  const fromProject = Boolean(onMoveSessionToProject) && dragged.from.startsWith('project:');
  const recentDrop = sectionDrop(RECENT_DROP_KEY, fromFavorites || fromProject, (sessionId) => {
    if (fromFavorites) void onFavoriteSession(sessionId, false).catch(() => {});
    else moveSession(sessionId, '');
  });
  const sectionDrops = [favoriteDrop, recentDrop];
  const gapTarget = (event: React.DragEvent<HTMLElement>) => {
    const zone = event.target === event.currentTarget ? nearestDropZone(event) : '';
    return {
      section: sectionDrops.find((entry) => entry.key === zone),
      group: activityProjectGroups.find((entry) => entry.key === zone),
    };
  };
  const gapDrop: SessionGapDrop = {
    onDragOver: (event) => {
      if (claimedEvent.current === event.nativeEvent) return;
      const { section, group } = gapTarget(event);
      const taken = section ? section.onDragOver(event) : group && sessionDrop?.onDragOver(group, event);
      if (!taken) setSessionDropKey('');
    },
    // Leaving the sidebar (or the window) mid-drag ends no drop, so the
    // outline of the last gap hit would stay on.
    onDragLeave: (event) => {
      if (event.currentTarget.contains(event.relatedTarget as Node | null)) return;
      setSessionDropKey('');
    },
    onDrop: (event) => {
      if (claimedEvent.current === event.nativeEvent) return;
      const { section, group } = gapTarget(event);
      if (section) section.onDrop(event);
      else if (group) sessionDrop?.onDrop(group, event);
      setSessionDropKey('');
    },
  };
  return {
    sessionGroupKeys,
    moveSession,
    sessionDrop,
    favoriteDrop,
    recentDrop,
    gapDrop,
    setDraggedSession,
    setSessionDropKey,
  };
}

/** Every row that comes, goes or moves on its own, in order. Bots go in by id: their order changes only where the user
 *  drops one. */
function useRowOrder(
  activityOrder: readonly string[],
  contacts: readonly AgentContact[],
  rooms: readonly SidebarRoomRow[]
): readonly string[] {
  return useKeptOrder(
    useMemo(
      () => [
        ...activityOrder,
        ...contacts.map((contact) => contact.agentId).sort(),
        ...rooms.map((row) => row.sessionId),
      ],
      [activityOrder, contacts, rooms]
    )
  );
}

/** Where the sessions needing the user and the working ones sit: placed from the live rows, held like the catalog while
 *  the reader scrolls. */
function useSidebarStatusPlacement({
  liveRows,
  allRows,
  attentionIndex,
  workingSessionIds,
  unreadSessionIds,
  hiddenSections,
  editor,
  scrollHold,
  selectedId,
}: {
  liveRows: ReturnType<typeof useSessionOrdering>['liveRows'];
  allRows: ReturnType<typeof useSessionOrdering>['allRows'];
  attentionIndex: ReturnType<typeof useSessionAttentionIndex>;
  workingSessionIds: ReadonlySet<string> | undefined;
  unreadSessionIds: ReadonlySet<string> | undefined;
  hiddenSections: ReturnType<typeof useSidebarHiddenSections>['hiddenSections'];
  editor: Pick<ReturnType<typeof useSessionEditor>, 'editingSessionId'>;
  scrollHold: ReturnType<typeof useUserScrollHold>;
  selectedId: string;
}) {
  const attentionOf = (sessionId: string) =>
    sessionAttentionOf(attentionIndex, sessionId, {
      running: workingSessionIds?.has(sessionId) === true,
      unread: unreadSessionIds?.has(sessionId) === true,
    });
  const shownPlacingGroups = useMemo(
    () => new Set(PLACING_GROUPS.filter((group) => !hiddenSections.has(group))),
    [hiddenSections]
  );
  // The row being renamed stays in its group, so its editor is never remounted mid-word.
  const renamingIds = useMemo(
    () => new Set(editor.editingSessionId ? [editor.editingSessionId] : []),
    [editor.editingSessionId]
  );
  const openIds = useMemo(() => new Set(selectedId ? [selectedId] : []), [selectedId]);
  const statusPlacementRef = useRef<SidebarStatusPlacement | undefined>(undefined);
  const workingGraceRef = useRef(new Map<string, number>());
  const [graceTick, graceEnded] = useReducer((count: number) => count + 1, 0);
  statusPlacementRef.current = placeStatusSessions(
    liveRows,
    attentionOf,
    shownPlacingGroups,
    statusPlacementRef.current,
    renamingIds,
    openIds,
    { now: performance.now(), until: workingGraceRef.current }
  );
  const graceDeadline = Math.min(...workingGraceRef.current.values());
  // biome-ignore lint/correctness/useExhaustiveDependencies: a timer may fire before the deadline; graceTick re-runs this so the remainder is scheduled again
  useEffect(() => {
    if (!Number.isFinite(graceDeadline)) return;
    const timer = window.setTimeout(graceEnded, Math.max(0, graceDeadline - performance.now()));
    return () => window.clearTimeout(timer);
  }, [graceDeadline, graceTick]);
  // Like the catalog: a session changes group once the reader's scroll is over.
  const statusPlacement = scrollHold.hold('placement', statusPlacementRef.current);
  const rowsById = useMemo(() => new Map(allRows.map((session) => [session.id, session])), [allRows]);
  const statusRows = useCallback((ids: readonly string[]) => ids.flatMap((id) => rowsById.get(id) ?? []), [rowsById]);
  const needsRows = useMemo(() => statusRows(statusPlacement.needs), [statusRows, statusPlacement.needs]);
  const workingRows = useMemo(() => statusRows(statusPlacement.working), [statusRows, statusPlacement.working]);
  return { attentionOf, statusPlacement, needsRows, workingRows };
}

/** How many of Recent's rows are rendered: a page more as the reader nears the end, and always down to the selected
 *  session. */
function useRecentRowLimit(recentRows: readonly DesktopSessionSummary[], selection: NavigationSelection) {
  const [recentRowLimit, setRecentRowLimit] = useState(RECENT_SESSION_INITIAL_ROWS);
  useEffect(() => {
    if (selection.kind !== 'session') return;
    const selectedIndex = recentRows.findIndex((session) => session.id === selection.id);
    if (selectedIndex < recentRowLimit) return;
    setRecentRowLimit(selectedIndex + 1);
  }, [recentRowLimit, recentRows, selection]);
  const revealMoreRecentRows = useCallback(
    (wanted: number) => {
      setRecentRowLimit((current) => nextSessionRowLimit(current, wanted, recentRows.length));
    },
    [recentRows.length]
  );
  const visibleRecentRows = recentRows.slice(0, recentRowLimit);
  return { visibleRecentRows, revealMoreRecentRows };
}

/** The bot and group-room rows' context menus. */
function useAgentRowMenus(
  agents: ReturnType<typeof useSidebarAgents>,
  openMenu: ReturnType<typeof useSidebarMenus>['openMenu']
) {
  // A bot row: the 봇 page's own contact menu (프로필 보기, 목록에서 숨기기).
  const openAgentMenu = useStableEvent((contact: AgentContact, point: { x: number; y: number }) =>
    openMenu({
      label: t('Actions for {{title}}', { title: contact.name }),
      ...point,
      items: agentContactMenuItems(
        contact,
        {
          onOpen: (row) => void agents.openAgent(row),
          onProfile: agents.openAgentProfile,
        },
        {},
        'sidebar'
      ),
    })
  );
  // A group room row: the room panel's own actions (agentRoomMenuItems).
  const openRoomMenu = useStableEvent((row: SidebarRoomRow, point: { x: number; y: number }) =>
    openMenu({
      label: t('Actions for {{title}}', { title: row.name }),
      ...point,
      items: agentRoomMenuItems(row.room),
    })
  );
  return { openAgentMenu, openRoomMenu };
}

interface SessionSidebarProps {
  open: boolean;
  /** Rail destination hosted in the panel area (Projects/Workflows/
   *  Schedules/Webhooks): while active it swaps in for the session list —
   *  the list stays mounted behind a hidden flag. */
  panelActive?: boolean;
  panelTitle?: string;
  children?: React.ReactNode;
  sessions: DesktopSessionSummary[];
  sessionsReady: boolean;
  /** Registered projects: listed as folders in a Projects section above
   *  Recent; with none, the section is absent. */
  projects?: readonly DesktopProjectSummary[];
  /** + on a project section: a new task staged in that project ('' = none). */
  onNewProjectTask?(projectPath: string): void;
  /** Session menu: open beside the focused pane (the drag-to-split result). */
  onOpenSessionInSplit?(sessionId: string, title: string): void;
  /** Session menu: open the session, then its /inherit surface. */
  onInheritSession?(sessionId: string): void;
  /** Project folder menu actions. */
  onRenameProject?(projectPath: string, alias: string): void;
  onRevealProject?(projectPath: string): void;
  onOpenProjectSettings?(projectPath: string): void;
  /** Projects header ⋯ → Add project (opens the shared dialog). `onAdded`
   *  runs once with the path if that dialog ends in an added project. */
  onAddProject?(onAdded?: (projectPath: string) => void): void;
  /** Move a session into a project's sidebar folder ('' = no project).
   *  Membership only: the session's working directory never changes. */
  onMoveSessionToProject?(sessionId: string, projectPath: string): Promise<void>;
  /** Project just added through that dialog: its folder opens and scrolls into view. */
  revealedProject?: { path: string; nonce: number };
  workingSessionIds?: ReadonlySet<string>;
  unreadSessionIds?: ReadonlySet<string>;
  selection: NavigationSelection;
  onNewTask(): void;
  onPrefetchSession?(sessionId: string): Promise<boolean>;
  onResumeSession(sessionId: string): void;
  /** Opens an agent's chat on the Agents page. */
  onOpenAgent?(sessionId: string, title: string): void;
  onRenameSession(sessionId: string, title: string): Promise<void>;
  /** Archive: the row leaves Recent but the session file stays. */
  onArchiveSession(sessionId: string, archived: boolean): Promise<void>;
  /** Favorite: the row is pinned to the Favorites section above Recent. */
  onFavoriteSession(sessionId: string, favorite: boolean): Promise<void>;
  onDeleteSession(sessionId: string): Promise<void>;
  onCloseSessions?: CloseSessions;
}

export const SessionSidebar = React.memo(function SessionSidebar({
  open,
  panelActive = false,
  panelTitle = '',
  children,
  sessions: liveSessions,
  sessionsReady,
  projects = NO_PROJECTS,
  onNewProjectTask,
  onOpenSessionInSplit,
  onInheritSession,
  onRenameProject,
  onRevealProject,
  onOpenProjectSettings,
  onAddProject,
  onMoveSessionToProject,
  revealedProject,
  workingSessionIds,
  unreadSessionIds,
  selection,
  onNewTask,
  onPrefetchSession,
  onResumeSession,
  onOpenAgent,
  onRenameSession,
  onArchiveSession,
  onFavoriteSession,
  onDeleteSession,
  onCloseSessions = (_sessionIds, run) => run(),
}: SessionSidebarProps) {
  // Each rail destination owns its own sidebar shell. Auxiliary destinations
  // must not build duplicate session lists; once a shell has actually shown
  // Sessions, however, retain that list through panel switches and collapse.
  const sessionsMounted = useRef(!panelActive);
  if (!panelActive) sessionsMounted.current = true;
  const hasSessionSurface = sessionsMounted.current;
  const recentScrollerRef = useRef<HTMLDivElement | null>(null);
  const sidebarRef = useRef<HTMLElement | null>(null);
  const panelsScrollerRef = useRef<HTMLDivElement | null>(null);
  const phone = usePhoneSurfaceMarked();
  useScrollProgress(panelsScrollerRef, ':scope > .session-panel-header');
  useScrollProgress(recentScrollerRef, ':scope > .session-sidebar-top-fade', hasSessionSurface);
  // The catalog, the bots and the status placement share one scroll hold so no
  // re-sort, arrival or category move lands mid-scroll, and all release
  // together in one commit.
  const scrollHold = useUserScrollHold(recentScrollerRef);
  const sessions = scrollHold.hold('sessions', liveSessions);
  const editor = useSessionEditor(sessions, onRenameSession);
  const attentionIndex = useSessionAttentionIndex();
  const { busyPrompt, setBusyPrompt, guardClosing, archiveSession, deleteSession, requestDelete } =
    useBusyGuardedActions({
      sessions,
      workingSessionIds,
      attentionIndex,
      editor,
      onArchiveSession,
      onDeleteSession,
      onCloseSessions,
    });
  const [panelActionSlot, setPanelActionSlot] = useState<HTMLDivElement | null>(null);
  const { sidebarWidth, resizeStart, updateSidebarWidth, finishSidebarResize } = useSidebarWidth();
  const { showAgents, updateShowAgents } = useSidebarSessionFilter();
  const { hiddenSections, toggleSectionHidden } = useSidebarHiddenSections();
  const liveAgents = useSidebarAgents(
    sessions,
    unreadSessionIds,
    open && hasSessionSurface,
    onOpenAgent,
    attentionIndex.needsUser,
    attentionIndex.asking
  );
  const agents = {
    ...liveAgents,
    contacts: scrollHold.hold('contacts', liveAgents.contacts),
    rooms: scrollHold.hold('rooms', liveAgents.rooms),
    contactHomeIds: scrollHold.hold('contactHomeIds', liveAgents.contactHomeIds),
  };
  const {
    allRows,
    activityOrder,
    orderPrefs,
    customOrders,
    activityFavoriteRows,
    favoriteRows,
    liveRows,
    rows,
    updateOrderPrefs,
    updateCustomOrders,
  } = useSessionOrdering(sessions, hasSessionSurface, showAgents, agents.contactHomeIds);
  const openState = useSidebarOpenState();
  const archivedRows = useMemo(() => allRows.filter((session) => session.archived), [allRows]);
  const { attentionOf, statusPlacement, needsRows, workingRows } = useSidebarStatusPlacement({
    liveRows,
    allRows,
    attentionIndex,
    workingSessionIds,
    unreadSessionIds,
    hiddenSections,
    editor,
    scrollHold,
    selectedId: selection.kind === 'session' ? selection.id : '',
  });
  const sectionOrder = useSharedSidebarOrder(
    SIDEBAR_SECTION_PREFIX,
    'mixdog:session-sidebar-section-order',
    SIDEBAR_SECTIONS,
    {
      dropAnchor: ':scope > .sidebar-category-header',
      placeNewAtDefault: true,
      // Alt+Arrow steps over the categories that are not shown.
      accepts: (_source, target) => !hiddenSections.has(target) && sidebarSectionShown(target, sectionContext),
    }
  );
  const folders = useProjectFolderState();
  const { activityProjectGroups, projectOrder, projectGroups, projectOrders } = useProjectGroups({
    allRows,
    projects,
    revealedProject,
    orderPrefs,
    customOrders,
    updateProjectOpen: folders.updateProjectOpen,
    statusPlacement,
    folderShown: (key) =>
      shownProjectGroups(projectGroups, Boolean(sessionDrop?.dragging)).some((group) => group.key === key),
  });
  const {
    sessionGroupKeys,
    moveSession,
    sessionDrop,
    favoriteDrop,
    recentDrop,
    gapDrop,
    setDraggedSession,
    setSessionDropKey,
  } = useSessionFolderDrop(
    activityProjectGroups,
    onMoveSessionToProject,
    folders.updateProjectOpen,
    allRows,
    onFavoriteSession
  );
  useCustomOrderSync({
    sessionsReady,
    orderPrefs,
    activityFavoriteRows,
    liveRows,
    activityProjectGroups,
    updateCustomOrders,
  });
  // 최근 leaves a project's sessions to its folder, unless the folders are hidden.
  const projectsShown = !hiddenSections.has('projects');
  const recentRows = useMemo(
    () => restingRows(rows, statusPlacement, projectsShown ? sessionGroupKeys : undefined),
    [rows, statusPlacement, projectsShown, sessionGroupKeys]
  );
  useSelectedSessionReveal({
    selectedId: selection.kind === 'session' ? selection.id : '',
    statusPlacement,
    recentRows,
    projectGroups,
    openSection: openState.openSection,
    updateProjectOpen: folders.updateProjectOpen,
    revealProjectRows: folders.revealProjectRows,
  });
  // The phone warms the sessions most likely opened next: those asking for
  // the user, then the running ones, then the newest quiet ones.
  const likelyRows = useMemo(
    () => [...needsRows, ...workingRows, ...restingRows(liveRows, statusPlacement)].slice(0, 2),
    [needsRows, workingRows, liveRows, statusPlacement]
  );
  const [archivedRowLimit, setArchivedRowLimit] = useState(RECENT_SESSION_INITIAL_ROWS);
  const bulk = useBulkArchiveActions(archivedRows, onArchiveSession, archiveSession, onDeleteSession, guardClosing);
  const { visibleRecentRows, revealMoreRecentRows } = useRecentRowLimit(recentRows, selection);
  const sessionReorder = useSessionRowReorder({
    favoriteRows,
    recentRows,
    recentOrder: rows,
    visibleRecentRowCount: visibleRecentRows.length,
    projectGroups,
    projectOrders,
    projectRowLimits: folders.projectRowLimits,
    projectOpen: folders.projectOpen,
    orderPrefs,
    updateOrderPrefs,
    updateCustomOrders,
  });
  const rowOrder = useRowOrder(activityOrder, agents.contacts, agents.rooms);
  const categoryMotion = useSidebarCategoryMotionCapture({
    scrollerRef: recentScrollerRef,
    open,
    panelActive,
    sessionsReady,
    statusPlacement,
    rowOrder,
  });
  const {
    recentSentinelRef,
    hasMoreRecentRows,
    archivedSentinelRef,
    visibleArchivedRows,
    hasMoreArchivedRows,
    handleRecentScroll,
  } = useSidebarListScroll({
    scrollerRef: recentScrollerRef,
    open,
    panelActive,
    selection,
    rows: recentRows,
    visibleRecentRowCount: visibleRecentRows.length,
    revealMoreRecentRows,
    recentOpen: openState.recentOpen,
    agentsOpen: openState.agentsOpen,
    favoritesOpen: openState.favoritesOpen,
    needsOpen: openState.needsOpen,
    workingOpen: openState.workingOpen,
    hiddenSections,
    archivedOpen: openState.archivedOpen,
    archivedRows,
    archivedRowLimit,
    setArchivedRowLimit,
    allRows,
    projectOpen: folders.projectOpen,
    projectGroups,
    projectRowLimits: folders.projectRowLimits,
    sectionOrder,
    statusPlacement,
    rowOrder,
    cancelMotion: categoryMotion.cancel,
  });
  useSidebarCategoryMotionPlay(categoryMotion);
  useSidebarBootSurface(open, sessionsReady);
  const requestPrefetch = useSessionPrefetch(onPrefetchSession, open, sessionsReady, likelyRows);
  const {
    contextMenu,
    menuOriginId,
    closeContextMenu,
    openSessionMenu,
    openProjectMenu,
    openMenu,
    projectRenameEditor,
  } = useSidebarMenus({
    onResumeSession,
    onOpenSessionInSplit,
    onInheritSession,
    onArchiveSession: archiveSession,
    onFavoriteSession,
    onMoveSessionToProject,
    onAddProject,
    openSessionEditor: editor.openSessionEditor,
    closeSessionEditor: editor.closeSessionEditor,
    requestDelete,
    sessionGroupKeys,
    projectGroups,
    moveSession,
    projectOpen: folders.projectOpen,
    onNewProjectTask,
    onNewTask,
    toggleProject: folders.toggleProject,
    onRevealProject,
    onRenameProject,
    onOpenProjectSettings,
  });
  const { openAgentMenu, openRoomMenu } = useAgentRowMenus(agents, openMenu);
  const [rowReorders] = useState(createRowReorderCache);
  const rowContext: SessionRowContext = {
    rowReorders,
    selection,
    workingSessionIds,
    attentionOf,
    editor,
    sessionReorder,
    requestPrefetch,
    onResumeSession,
    onDeleteSession: deleteSession,
    requestDelete,
    onArchiveSession: archiveSession,
    onFavoriteSession,
    openSessionMenu,
    onToggleFork: openState.toggleFork,
    setDraggedSession,
    setSessionDropKey,
  };
  const renderOrderedRow = (session: DesktopSessionSummary, listKey?: string, fork?: ForkRowRole) =>
    renderSessionRow(session, listKey, rowContext, fork);
  const selectedId = selection.kind === 'session' ? selection.id : '';
  const pinnedSessionIds = useMemo(
    () =>
      new Set(
        [
          selectedId,
          editor.editingSessionId,
          editor.confirmingSessionId,
          editor.deletingSessionId,
          menuOriginId,
        ].filter(Boolean)
      ),
    [selectedId, editor.editingSessionId, editor.confirmingSessionId, editor.deletingSessionId, menuOriginId]
  );
  const sectionContext: SidebarSectionContext = {
    agentContacts: agents.contacts,
    agentRooms: agents.rooms,
    onOpenRoom: agents.openRoom,
    selection,
    onOpenAgent: agents.openAgent,
    onOpenAgentMenu: openAgentMenu,
    onOpenRoomMenu: openRoomMenu,
    sectionOrder,
    openState,
    folders,
    favoriteRows,
    needsRows,
    workingRows,
    rows: recentRows,
    visibleRecentRows,
    hasMoreRecentRows,
    recentSentinelRef,
    projectGroups,
    projectOrder,
    sessionDrop,
    favoriteDrop,
    recentDrop,
    gapDrop,
    archivedRows,
    visibleArchivedRows,
    hasMoreArchivedRows,
    archivedSentinelRef,
    setArchivedRowLimit,
    ...bulk,
    scrollerRef: recentScrollerRef,
    pinnedSessionIds,
    openProjectMenu,
    projectRenameEditor,
    renderOrderedRow,
    sessionsReady,
    attentionOf,
    onNewProjectTask,
    onNewTask,
  };
  const displayedSidebarWidth = resizeStart.current?.pendingWidth ?? sidebarWidth;
  return (
    <aside
      id="session-sidebar"
      ref={sidebarRef}
      className={`sidebar session-sidebar ${open ? 'open' : ''}`}
      data-state={open ? 'open' : 'closed'}
      inert={phone ? undefined : !open}
      aria-hidden={!open}
      aria-label={t('Session manager')}
      style={
        {
          '--session-sidebar-width': `${displayedSidebarWidth}px`,
          '--session-sidebar-min-width': `${MIN_SIDEBAR_WIDTH}px`,
          '--session-sidebar-max-width': `${MAX_SIDEBAR_WIDTH}px`,
          maxWidth: open ? MAX_SIDEBAR_WIDTH : 0,
          /* Full-responsive shell: the open rail yields between its preferred
           width and the 252px floor before the workbench ever scrolls. */
          flexShrink: open ? 1 : 0,
        } as React.CSSProperties
      }
    >
      {sessionPanelHeader({
        panelActive,
        panelTitle,
        setPanelActionSlot,
        orderMenuItems: sessionOrderMenuItems(
          orderPrefs,
          updateOrderPrefs,
          showAgents,
          updateShowAgents,
          hiddenSections,
          toggleSectionHidden,
          onAddProject && (() => onAddProject())
        ),
        onNewTask,
      })}
      {hasSessionSurface && (
        <>
          <SidebarMotionCapture
            motion={categoryMotion}
            open={open}
            panelActive={panelActive}
            sessionsReady={sessionsReady}
            statusPlacement={statusPlacement}
            rowOrder={rowOrder}
          />
          {sessionsSurface({
            panelActive,
            scrollerRef: recentScrollerRef,
            onScroll: handleRecentScroll,
            sectionIds: sectionOrder.orderedIds,
            hiddenSections,
            sectionContext,
          })}
        </>
      )}
      {/* Rail destinations render here as compact visible lists; their
          editors open as popup dialogs portaled above the workspace. */}
      <div
        ref={panelsScrollerRef}
        className="session-sidebar-scroll session-sidebar-panels session-sidebar-surface"
        data-surface-active={panelActive ? 'true' : 'false'}
        inert={panelActive ? undefined : true}
        aria-hidden={panelActive ? undefined : true}
      >
        <SidebarPanelHeaderSlot.Provider value={panelActionSlot}>{children}</SidebarPanelHeaderSlot.Provider>
      </div>
      <ScmContextMenu state={contextMenu} onClose={closeContextMenu} />
      {busyPrompt && (
        <SettingsConfirmDialog options={busyPromptOptions(busyPrompt)} onClose={() => setBusyPrompt(null)} />
      )}
      {sidebarResizeHandle({
        width: displayedSidebarWidth,
        sidebarWidth,
        resizeStart,
        updateSidebarWidth,
        onFinishResize: finishSidebarResize,
      })}
    </aside>
  );
});
