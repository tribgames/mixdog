import { Plus, Search } from 'lucide-react';
import type React from 'react';
import { Fragment } from 'react';
import type { DesktopSessionSummary } from '../shared/contract';
import { groupSessionAttention, type SessionAttention } from '../shared/session-attention';
import { CatalogIndexProgress } from './catalog-index-progress';
import { MigrationProgress } from './migration-progress';
import { t } from './i18n';
import type { NavigationSelection } from './nav-types';
import { RowOverflowMenu } from './RowOverflowMenu';
import { openSessionSearch } from './session-search';
import { groupForkRows, type ForkRowRole } from './session-fork-groups';
import { isOpen } from './sidebar-open-state';
import { listOrderId, type SessionOrderPrefs } from './session-order';
import { SideViewHeader, SideViewTitle } from './side-view-title';
import { SessionSidebarRow, type SessionRowReorder } from './session-sidebar-rows';
import { RECENT_SESSION_INITIAL_ROWS } from './session-sidebar-scroll';
import type { AgentContact } from './agent-contacts-model';
import type { SidebarRoomRow } from './session-sidebar-agents';
import {
  agentsSection,
  archivedSection,
  favoritesSection,
  projectsSection,
  recentSection,
  shownProjectGroups,
  statusSection,
  type ProjectSessionGroup,
  type RenderForkRows,
  type SectionSessionDrop,
  type SessionGapDrop,
} from './session-sidebar-sections';
import type { useProjectFolderState, useSidebarOpenState } from './session-sidebar-state';
import type { usePersistedListOrder } from './use-persisted-list-order';
import { type UnrevealedRows, VirtualSessionRows, type VirtualRowItem } from './session-sidebar-virtual-rows';

type ListOrder = ReturnType<typeof usePersistedListOrder>;
type ProjectsSectionProps = Parameters<typeof projectsSection>[0];

/** The inline rename and delete-confirmation state every row shares. */
interface SessionRowEditor {
  editingRowKey: string;
  sessionTitleDraft: string;
  setSessionTitleDraft(draft: string): void;
  sessionTitleInvalid: boolean;
  confirmingSessionId: string;
  setConfirmingSessionId: React.Dispatch<React.SetStateAction<string>>;
  deletingSessionId: string;
  setDeletingSessionId: React.Dispatch<React.SetStateAction<string>>;
  openSessionEditor(session: DesktopSessionSummary, rowKey: string): void;
  closeSessionEditor(): void;
  commitSessionEditor(session: DesktopSessionSummary, fromBlur?: boolean): void;
}

export interface SessionRowContext {
  selection: NavigationSelection;
  workingSessionIds?: ReadonlySet<string>;
  /** The strongest status of one session (needs you > failed > running > unread). */
  attentionOf(sessionId: string): SessionAttention | '';
  editor: SessionRowEditor;
  sessionReorder: Pick<ListOrder, 'getReorderProps'>;
  requestPrefetch(sessionId: string): void;
  onResumeSession(sessionId: string): void;
  onDeleteSession(sessionId: string): Promise<void>;
  /** Delete entry of a row: the inline confirm, or the busy dialog first. */
  requestDelete(sessionId: string): void;
  onArchiveSession(sessionId: string, archived: boolean): Promise<void>;
  onFavoriteSession(sessionId: string, favorite: boolean): Promise<void>;
  openSessionMenu(
    session: DesktopSessionSummary,
    point: { x: number; y: number },
    rowKey: string,
    shownTitle: string
  ): void;
  onToggleFork(sessionId: string): void;
  /** The dragged session and the list key its drag started in ('' = none). */
  setDraggedSession(sessionId: string, listKey?: string): void;
  setSessionDropKey(key: string): void;
  /** Owned by the sidebar for its lifetime (createRowReorderCache). */
  rowReorders: RowReorderCache;
}

/** Each row's reorder props as last built, and the object the row was given. */
interface RowReorderCache {
  latest: Map<string, Partial<SessionRowReorder> | undefined>;
  shown: Map<string, Partial<SessionRowReorder>>;
}

export function createRowReorderCache(): RowReorderCache {
  return { latest: new Map(), shown: new Map() };
}

const REORDER_HANDLERS = ['onDragStart', 'onDragOver', 'onDrop', 'onDragEnd', 'onKeyDownCapture'] as const;
type ReorderHandler = (event: React.SyntheticEvent<HTMLElement>) => void;

/** Same drag marks and the same handlers present: only closures differ. */
function sameReorderShape(left: Partial<SessionRowReorder>, right: Partial<SessionRowReorder>): boolean {
  const fields = left as Record<string, unknown>;
  const others = right as Record<string, unknown>;
  for (const key of new Set([...Object.keys(fields), ...Object.keys(others)])) {
    const a = fields[key];
    const b = others[key];
    if (typeof a === 'function' || typeof b === 'function') {
      if (typeof a !== typeof b) return false;
    } else if (a !== b) return false;
  }
  return true;
}

function stableRowReorder(
  cache: RowReorderCache,
  rowKey: string,
  next: Partial<SessionRowReorder> | undefined
): Partial<SessionRowReorder> | undefined {
  cache.latest.set(rowKey, next);
  if (!next) {
    cache.shown.delete(rowKey);
    return undefined;
  }
  const shown = cache.shown.get(rowKey);
  if (shown && sameReorderShape(shown, next)) return shown;
  const kept: Record<string, unknown> = { ...next };
  for (const name of REORDER_HANDLERS) {
    if (typeof next[name] !== 'function') continue;
    const forward: ReorderHandler = (event) =>
      (cache.latest.get(rowKey)?.[name] as ReorderHandler | undefined)?.(event);
    kept[name] = forward;
  }
  const result = kept as Partial<SessionRowReorder>;
  cache.shown.set(rowKey, result);
  return result;
}

/** Every session list renders the same row with the same rename/confirm
 *  wiring; only the session and its reorder list (none for unordered lists)
 *  differ. A session lists once, so its row key is the session: the row keeps
 *  its rename and menu when the session moves to another group. */
export function renderSessionRow(
  session: DesktopSessionSummary,
  listKey: string | undefined,
  ctx: SessionRowContext,
  fork?: ForkRowRole
) {
  const { editor, selection } = ctx;
  // The row's drag tells the folders which session travels; in an ordered list
  // it is also the row's own reorder drag.
  const sessionDrag: Pick<SessionRowReorder, 'onDragStart' | 'onDragEnd'> = {
    onDragStart: () => ctx.setDraggedSession(session.id, listKey),
    onDragEnd: () => {
      ctx.setDraggedSession('');
      ctx.setSessionDropKey('');
    },
  };
  const withSessionDrag = (base: SessionRowReorder): SessionRowReorder => ({
    ...base,
    onDragStart: (event) => {
      base.onDragStart(event);
      sessionDrag.onDragStart(event);
    },
    onDragEnd: () => {
      base.onDragEnd();
      sessionDrag.onDragEnd();
    },
  });
  // A group reorders as one unit through its original: forks are neither drag
  // sources nor drop targets, and the "after" drop line sits under the group's
  // last visible row rather than between the original and its forks.
  const reorderFor = (): Partial<SessionRowReorder> | undefined => {
    // A list without an order of its own (Needs you, Working) still hands its
    // sessions to Favorites and the project folders; an archived one goes nowhere.
    if (!listKey) return fork?.kind === 'child' || session.archived ? undefined : sessionDrag;
    if (fork?.kind === 'child') {
      const root = ctx.sessionReorder.getReorderProps(listOrderId(listKey, fork.rootId));
      return fork.last && root['data-drop-position'] === 'after' ? { 'data-drop-position': 'after' } : undefined;
    }
    const base = withSessionDrag(ctx.sessionReorder.getReorderProps(listOrderId(listKey, session.id)));
    return fork?.kind === 'root' && fork.expanded && base['data-drop-position'] === 'after'
      ? { ...base, 'data-drop-position': undefined }
      : base;
  };
  const rowKey = session.id;
  return (
    <SessionSidebarRow
      key={session.id}
      session={session}
      reorder={stableRowReorder(ctx.rowReorders, rowKey, reorderFor())}
      active={selection.kind === 'session' && selection.id === session.id}
      working={ctx.workingSessionIds?.has(session.id) === true}
      attention={ctx.attentionOf(session.id)}
      rowKey={rowKey}
      editingRowKey={editor.editingRowKey}
      sessionTitleDraft={editor.sessionTitleDraft}
      sessionTitleInvalid={editor.sessionTitleInvalid}
      confirmingSessionId={editor.confirmingSessionId}
      deletingSessionId={editor.deletingSessionId}
      onTitleDraftChange={editor.setSessionTitleDraft}
      onStartRename={editor.openSessionEditor}
      onCancelRename={editor.closeSessionEditor}
      onCommitRename={editor.commitSessionEditor}
      onPrefetchSession={ctx.requestPrefetch}
      onResumeSession={ctx.onResumeSession}
      onCloseEditor={editor.closeSessionEditor}
      onSetConfirming={editor.setConfirmingSessionId}
      onSetDeleting={editor.setDeletingSessionId}
      onRequestDelete={ctx.requestDelete}
      onDeleteSession={ctx.onDeleteSession}
      onArchiveSession={ctx.onArchiveSession}
      onFavoriteSession={ctx.onFavoriteSession}
      onOpenMenu={ctx.openSessionMenu}
      forkKind={fork?.kind}
      forkExpanded={fork?.kind === 'root' ? fork.expanded : undefined}
      forkNumber={fork?.kind === 'child' ? fork.n : undefined}
      onToggleFork={ctx.onToggleFork}
    />
  );
}

/** `rows` as fork groups: each original with its forks beneath it while the
 *  group is expanded. Rows stay keyed by session, so toggling keeps them mounted.
 *  A paged list's sentinel stands in for the rows past `limit`. */
function renderForkRows(
  ctx: SidebarSectionContext,
  rows: readonly DesktopSessionSummary[],
  limit: number | undefined,
  listKey?: string,
  sentinelRef?: React.Ref<HTMLDivElement>
) {
  const items = forkRowItems(ctx, rows, limit);
  const unrevealed = sentinelRef
    ? { count: forkRowItems(ctx, rows, undefined).length - items.length, sentinelRef }
    : undefined;
  return renderSessionItems(ctx, items, listKey, unrevealed);
}

/** One rendered row of a session list: the session and its fork role. */
interface SessionRowItem extends VirtualRowItem {
  session: DesktopSessionSummary;
  fork?: ForkRowRole;
}

/** `rows` flattened into the rows they render as fork groups (whole groups,
 *  covering at most `limit` rows): each original, then its forks while expanded. */
function forkRowItems(
  ctx: SidebarSectionContext,
  rows: readonly DesktopSessionSummary[],
  limit: number | undefined
): SessionRowItem[] {
  return groupForkRows(rows, limit).flatMap(({ session, forks }): SessionRowItem[] => {
    const item = (row: DesktopSessionSummary, fork?: ForkRowRole) => ({
      key: row.id,
      sessionId: row.id,
      session: row,
      fork,
    });
    if (forks.length === 0) return [item(session)];
    const expanded = isOpen(ctx.openState.forkOpen, session.id);
    return [
      item(session, { kind: 'root', expanded }),
      ...(expanded
        ? forks.map((fork, index) =>
            item(fork, { kind: 'child', n: index + 1, rootId: session.id, last: index === forks.length - 1 })
          )
        : []),
    ];
  });
}

/** A session list's rows, windowed to the scroller viewport once it is long. */
function renderSessionItems(
  ctx: SidebarSectionContext,
  items: readonly SessionRowItem[],
  listKey?: string,
  unrevealed?: UnrevealedRows
) {
  return (
    <VirtualSessionRows
      items={items}
      scrollerRef={ctx.scrollerRef}
      pinnedIds={ctx.pinnedSessionIds}
      unrevealed={unrevealed}
      renderItem={(item) => ctx.renderOrderedRow(item.session, listKey, item.fork)}
    />
  );
}

/** The panel title row; other panels portal their primary action into its slot. */
export function sessionPanelHeader({
  panelActive,
  panelTitle,
  panelTitleDragProps,
  setPanelActionSlot,
  orderMenuItems,
  onNewTask,
}: {
  panelActive: boolean;
  panelTitle: string;
  panelTitleDragProps?: React.HTMLAttributes<HTMLSpanElement>;
  setPanelActionSlot(slot: HTMLDivElement | null): void;
  orderMenuItems: React.ComponentProps<typeof RowOverflowMenu>['items'];
  onNewTask(): void;
}) {
  // The panel titles itself; every primary navigation control lives on the
  // Activity Rail to the left.
  return (
    <SideViewHeader className="session-panel-header">
      <SideViewTitle {...panelTitleDragProps} className="session-panel-title">
        {panelActive ? t(panelTitle) : t('Sessions')}
      </SideViewTitle>
      {!panelActive && <MigrationProgress />}
      {!panelActive && <CatalogIndexProgress />}
      {/* Creation belongs to Sessions rather than the Activity Rail: this
            button creates an ordinary task tab and never owns a selected
            navigation state; the + at the row's end owns creation, and
            ⋯ holds the session sort options. Other panels
            portal their own primary action into the same title-row slot. */}
      <div className="session-panel-header-actions" ref={setPanelActionSlot}>
        {!panelActive && (
          <>
            <button
              type="button"
              className="session-panel-action session-search-open"
              aria-label={t('Search sessions')}
              data-tooltip={t('Search sessions')}
              onClick={openSessionSearch}
            >
              <Search size={16} aria-hidden="true" />
            </button>
            <RowOverflowMenu label={t('Session order')} items={orderMenuItems} />
            <button
              type="button"
              className="session-panel-action session-new-task"
              aria-label={t('New task')}
              data-tooltip={t('New task')}
              onClick={onNewTask}
            >
              <Plus size={16} aria-hidden="true" />
            </button>
          </>
        )}
      </div>
    </SideViewHeader>
  );
}

/** Sessions surface: the scrolling section list. The surface flags
 *  (active/inert/hidden) live on this wrapper so the list hides while a rail
 *  panel is shown. */
export function sessionsSurface({
  panelActive,
  scrollerRef,
  onScroll,
  sectionIds,
  hiddenSections,
  sectionContext,
}: {
  panelActive: boolean;
  hiddenSections?: ReadonlySet<string>;
  scrollerRef: React.RefObject<HTMLDivElement | null>;
  onScroll(): void;
  sectionIds: readonly string[];
  sectionContext: SidebarSectionContext;
}) {
  return (
    <div
      className="session-sidebar-surface session-sidebar-sessions"
      data-surface-active={panelActive ? 'false' : 'true'}
      inert={panelActive ? true : undefined}
      aria-hidden={panelActive ? true : undefined}
    >
      {/* The fade under the header: follows the scroller's position (useScrollProgress hosts). */}
      <div className="session-sidebar-top-fade" aria-hidden="true" />
      {/* biome-ignore lint/a11y/noStaticElementInteractions: drag-and-drop gap handling; the keyboard path is the session menu's Move to project */}
      <div
        className="session-sidebar-scroll"
        ref={scrollerRef}
        onScroll={onScroll}
        onDragOver={sectionContext.gapDrop.onDragOver}
        onDragLeave={sectionContext.gapDrop.onDragLeave}
        onDrop={sectionContext.gapDrop.onDrop}
      >
        {sectionIds
          .filter((section) => !hiddenSections?.has(section))
          .map((section) => (
            <Fragment key={section}>{renderSidebarSection(section, sectionContext)}</Fragment>
          ))}
      </div>
    </div>
  );
}

/** The Sessions header ⋯ menu: sort mode of the session lists and of Favorites. */
export function sessionOrderMenuItems(
  orderPrefs: SessionOrderPrefs,
  updateOrderPrefs: (update: Partial<SessionOrderPrefs>) => void,
  showAgents: boolean,
  updateShowAgents: (show: boolean) => void,
  hiddenSections: ReadonlySet<string> = new Set(),
  toggleSectionHidden: (section: string) => void = () => {},
  onAddProject?: () => void
): React.ComponentProps<typeof RowOverflowMenu>['items'] {
  const sectionLabels: readonly (readonly [string, string])[] = [
    ['agents', t('Bots')],
    ['favorites', t('Favorites')],
    ['needs', t('Needs you')],
    ['working', t('Working')],
    ['projects', t('Projects')],
    ['recent', t('Recent')],
    ['archived', t('Archived')],
  ];
  return [
    {
      id: 'sessions-lead-only',
      label: t('Show Lead sessions only'),
      checked: !showAgents,
      onSelect: () => updateShowAgents(false),
    },
    {
      id: 'sessions-all',
      label: t('Show all sessions'),
      checked: showAgents,
      onSelect: () => updateShowAgents(true),
    },
    { id: 'sessions-order-label', label: t('Session order'), heading: true, separatorBefore: true },
    ...(['recent', 'custom'] as const).map((mode) => ({
      id: `sessions-order-${mode}`,
      label: mode === 'recent' ? t('Recent activity') : t('Custom'),
      checked: orderPrefs.sessions === mode,
      onSelect: () => updateOrderPrefs({ sessions: mode }),
    })),
    { id: 'favorites-order-label', label: t('Favorites order'), heading: true, separatorBefore: true },
    ...(['recent', 'custom'] as const).map((mode) => ({
      id: `favorites-order-${mode}`,
      label: mode === 'recent' ? t('Recent activity') : t('Custom'),
      checked: orderPrefs.favorites === mode,
      onSelect: () => updateOrderPrefs({ favorites: mode }),
    })),
    {
      id: 'sessions-sections',
      label: t('Show sections'),
      separatorBefore: true,
      children: sectionLabels.map(([section, label]) => ({
        id: `sessions-section-${section}`,
        label,
        checked: !hiddenSections.has(section),
        closeOnSelect: false,
        onSelect: () => toggleSectionHidden(section),
      })),
    },
    ...(onAddProject
      ? [{ id: 'sessions-add-project', label: t('Add project'), separatorBefore: true, onSelect: onAddProject }]
      : []),
  ];
}

export interface SidebarSectionContext {
  agentContacts: readonly AgentContact[];
  agentRooms: readonly SidebarRoomRow[];
  onOpenRoom(row: SidebarRoomRow): void;
  selection: NavigationSelection;
  onOpenAgent(contact: AgentContact): void;
  onOpenAgentMenu?(contact: AgentContact, point: { x: number; y: number }): void;
  onOpenRoomMenu?(row: SidebarRoomRow, point: { x: number; y: number }): void;
  sectionOrder: Pick<ListOrder, 'getReorderProps'>;
  openState: ReturnType<typeof useSidebarOpenState>;
  folders: Omit<ReturnType<typeof useProjectFolderState>, 'updateProjectOpen'>;
  favoriteRows: DesktopSessionSummary[];
  /** 확인 필요 and 작업 중 (session-sidebar-status-groups.ts). */
  needsRows: DesktopSessionSummary[];
  workingRows: DesktopSessionSummary[];
  /** 최근: the quiet sessions outside every project folder. */
  rows: DesktopSessionSummary[];
  visibleRecentRows: DesktopSessionSummary[];
  hasMoreRecentRows: boolean;
  recentSentinelRef: React.RefObject<HTMLDivElement | null>;
  projectGroups: ProjectSessionGroup[];
  projectOrder: Pick<ListOrder, 'getReorderProps'>;
  sessionDrop: ProjectsSectionProps['sessionDrop'];
  favoriteDrop: SectionSessionDrop;
  recentDrop: SectionSessionDrop;
  gapDrop: SessionGapDrop;
  archivedRows: readonly DesktopSessionSummary[];
  visibleArchivedRows: DesktopSessionSummary[];
  hasMoreArchivedRows: boolean;
  archivedSentinelRef: React.RefObject<HTMLDivElement | null>;
  setArchivedRowLimit(limit: number): void;
  bulkAction: string;
  updateSessionArchives(
    action: 'archive-recent' | 'restore',
    targets: readonly DesktopSessionSummary[],
    archived: boolean
  ): Promise<void>;
  deleteAllArchived(): Promise<void>;
  /** The Sessions scroller every list windows against. */
  scrollerRef: React.RefObject<HTMLDivElement | null>;
  /** Sessions whose rows stay mounted however far they scroll away. */
  pinnedSessionIds: ReadonlySet<string>;
  openProjectMenu: ProjectsSectionProps['onFolderMenu'];
  projectRenameEditor: ProjectsSectionProps['rename'];
  renderOrderedRow(session: DesktopSessionSummary, listKey?: string, fork?: ForkRowRole): React.ReactNode;
  sessionsReady: boolean;
  attentionOf(sessionId: string): SessionAttention | '';
  onNewProjectTask?(projectPath: string): void;
  onNewTask(): void;
}

/** Whether a session category shows at all: an empty one stays out, except
 *  where a drag can drop its first row. */
export function sidebarSectionShown(section: string, ctx: SidebarSectionContext): boolean {
  switch (section) {
    case 'agents':
      return ctx.agentContacts.length > 0 || ctx.agentRooms.length > 0;
    case 'favorites':
      return ctx.favoriteRows.length > 0 || ctx.favoriteDrop.available;
    case 'needs':
      return ctx.needsRows.length > 0;
    case 'working':
      return ctx.workingRows.length > 0;
    case 'projects':
      return shownProjectGroups(ctx.projectGroups, Boolean(ctx.sessionDrop?.dragging)).length > 0;
    case 'recent': {
      // Empty Recent stays only as the whole list's empty state: with sessions
      // in another section it appears while a drag can drop a row back here.
      const elsewhere =
        ctx.favoriteRows.length > 0 ||
        ctx.needsRows.length > 0 ||
        ctx.workingRows.length > 0 ||
        ctx.projectGroups.some((group) => group.rows.length > 0);
      return ctx.rows.length > 0 || !ctx.sessionsReady || !elsewhere || ctx.recentDrop.available;
    }
    case 'archived':
      return ctx.archivedRows.length > 0;
  }
  return false;
}

/** One session category through its section builder; the heading row is its
 *  drag handle for the persisted category order. */
function renderSidebarSection(section: string, ctx: SidebarSectionContext): React.ReactNode {
  if (!sidebarSectionShown(section, ctx)) return false;
  const { openState, folders, rows, archivedRows, bulkAction } = ctx;
  const { onNewProjectTask, onNewTask } = ctx;
  const headerProps = ctx.sectionOrder.getReorderProps(section);
  const renderUnorderedRows: RenderForkRows = (list, limit, sentinelRef) =>
    renderForkRows(ctx, list, limit, undefined, sentinelRef);
  switch (section) {
    case 'agents':
      return agentsSection({
        contacts: ctx.agentContacts,
        rooms: ctx.agentRooms,
        onOpenRoom: ctx.onOpenRoom,
        open: openState.agentsOpen,
        onToggleOpen: () => openState.toggleSection('agents'),
        selectedSessionId: ctx.selection.kind === 'session' ? ctx.selection.id : '',
        onOpenAgent: ctx.onOpenAgent,
        onOpenMenu: ctx.onOpenAgentMenu,
        onOpenRoomMenu: ctx.onOpenRoomMenu,
        attentionOf: ctx.attentionOf,
        headerProps,
      });
    case 'favorites':
      return favoritesSection({
        rows: ctx.favoriteRows,
        sessionDrop: ctx.favoriteDrop,
        open: openState.favoritesOpen,
        onToggleOpen: () => openState.toggleSection('favorites'),
        headerProps,
        attentionOf: ctx.attentionOf,
        renderRows: (list, limit) => renderForkRows(ctx, list, limit, 'favorites'),
      });
    case 'needs':
    case 'working': {
      const needs = section === 'needs';
      const list = needs ? ctx.needsRows : ctx.workingRows;
      return statusSection({
        group: section,
        label: needs ? t('Needs you') : t('Working'),
        rows: list,
        open: needs ? openState.needsOpen : openState.workingOpen,
        onToggleOpen: () => openState.toggleSection(section),
        headerProps,
        attentionOf: ctx.attentionOf,
        renderRows: renderUnorderedRows,
      });
    }
    case 'projects':
      return projectsSection({
        sessionDrop: ctx.sessionDrop,
        groups: ctx.projectGroups,
        projectOpen: folders.projectOpen,
        onToggleProject: folders.toggleProject,
        rowLimits: folders.projectRowLimits,
        onShowMore: folders.showMoreProjectRows,
        onNewTask: (projectPath) => (onNewProjectTask ? onNewProjectTask(projectPath) : onNewTask()),
        folderReorderProps: ctx.projectOrder.getReorderProps,
        sectionReorder: headerProps,
        attentionOf: ctx.attentionOf,
        renderRows: (list, limit, groupKey) => renderForkRows(ctx, list, limit, `project:${groupKey}`),
        onFolderMenu: ctx.openProjectMenu,
        rename: ctx.projectRenameEditor,
      });
    case 'recent':
      return recentSection({
        sessionsReady: ctx.sessionsReady,
        rowCount: rows.length,
        visibleRows: ctx.visibleRecentRows,
        hasMoreRows: ctx.hasMoreRecentRows,
        sentinelRef: ctx.recentSentinelRef,
        open: openState.recentOpen,
        onToggleOpen: () => openState.toggleSection('recent'),
        headingStatus: groupSessionAttention(
          !openState.recentOpen,
          rows.map((session) => session.id),
          ctx.attentionOf
        ),
        archiveAllDisabled: Boolean(bulkAction) || rows.length === 0,
        onArchiveAll: () => {
          void ctx.updateSessionArchives('archive-recent', rows, true);
        },
        headerProps,
        sessionDrop: ctx.recentDrop,
        allRows: rows,
        renderRows: (list, limit, sentinelRef) => renderForkRows(ctx, list, limit, 'recent', sentinelRef),
      });
    case 'archived':
      return archivedSection({
        visibleRows: ctx.visibleArchivedRows,
        hasMoreRows: ctx.hasMoreArchivedRows,
        sentinelRef: ctx.archivedSentinelRef,
        open: openState.archivedOpen,
        onToggleOpen: () => {
          ctx.setArchivedRowLimit(RECENT_SESSION_INITIAL_ROWS);
          openState.toggleSection('archived');
        },
        actionsDisabled: Boolean(bulkAction) || archivedRows.length === 0,
        onRestoreAll: () => {
          void ctx.updateSessionArchives('restore', archivedRows, false);
        },
        onDeleteAll: () => {
          void ctx.deleteAllArchived();
        },
        headerProps,
        attentionOf: ctx.attentionOf,
        allRows: archivedRows,
        renderRows: renderUnorderedRows,
      });
  }
}
