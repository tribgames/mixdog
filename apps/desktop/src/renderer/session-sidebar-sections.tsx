import { ChevronDown, ChevronRight, type FolderPlus, GitBranch, Plus, Star, Users } from 'lucide-react';
import { AgentAvatar } from './agent-avatar';
import type { AgentContact } from './agent-contacts-model';
import { useSessionDragSource } from './agent-row-parts';
import { useBotReorder } from './bot-reorder';
import type { SidebarRoomRow } from './session-sidebar-agents';
import { NotificationMuteMark } from './notification-controls';
import { contextMenuRowProps, elementMenuPoint, isContextMenuKey, pointerMenuPoint } from './ScmContextMenu';
import type { usePersistedListOrder } from './use-persisted-list-order';
import React, { useContext } from 'react';
import { createPortal } from 'react-dom';
import { InitialSurface } from './InitialSurface';
import type { DesktopProjectSummary, DesktopSessionSummary } from '../shared/contract';
import { groupSessionAttention, strongestSessionAttention, type SessionAttention } from '../shared/session-attention';
import { SectionHeadingStatus, SessionRowStatusIcon, SessionRowUnreadDot } from './session-status-mark';
import {
  clampDesktopPanelWidth,
  DESKTOP_SIDEBAR_DEFAULT_WIDTH,
  DESKTOP_SIDEBAR_MIN_WIDTH,
} from '../shared/window-layout';
import { t } from './i18n';
import { RowOverflowMenu, rowOverflowHostProps } from './RowOverflowMenu';
import { projectIdentity, sessionProjectKey } from './project-catalog-cache';
import { isOpen, type OpenMap } from './sidebar-open-state';
import { emptyStateHost } from './empty-state-host';

const DEFAULT_SIDEBAR_WIDTH = DESKTOP_SIDEBAR_DEFAULT_WIDTH;
export const MIN_SIDEBAR_WIDTH = DESKTOP_SIDEBAR_MIN_WIDTH;
export const MAX_SIDEBAR_WIDTH = 420;
const SIDEBAR_WIDTH_KEY = 'mixdog:session-sidebar-width';

/** A section header's click handler. A mouse/pen/touch click (detail > 0) must
 *  not leave DOM focus on the header: the next non-typing key (Shift, Ctrl,
 *  arrows, Esc...) would flip that mouse-focused button to :focus-visible and
 *  draw the focus box, with the header's ⋯ revealed by :focus-within. Keyboard
 *  activation (detail 0) keeps focus and its ring. */
export function toggleHeading(onToggle: () => void) {
  return (event: React.MouseEvent<HTMLButtonElement>) => {
    onToggle();
    if (event.detail > 0) event.currentTarget.blur();
  };
}

export function clampSidebarWidth(value: number) {
  return clampDesktopPanelWidth(value, MIN_SIDEBAR_WIDTH, MAX_SIDEBAR_WIDTH);
}

export function storedSidebarWidth() {
  try {
    const value = Number(window.localStorage.getItem(SIDEBAR_WIDTH_KEY));

    return Number.isFinite(value) && value > 0 ? clampSidebarWidth(value) : DEFAULT_SIDEBAR_WIDTH;
  } catch {
    return DEFAULT_SIDEBAR_WIDTH;
  }
}

/** Width persistence for the next window. Both the settled resize and the
 *  pagehide flush write through here: a storage failure only costs the next
 *  window its restored width, the live resize is already applied. */
export function persistSidebarWidth(width: number) {
  try {
    window.localStorage.setItem(SIDEBAR_WIDTH_KEY, String(width));
  } catch {
    // The current window can still resize when persistent storage is unavailable.
  }
}

export type SidebarResizeStart = {
  clientX: number;
  width: number;
  pendingWidth: number;
};

/** Renders `rows` as fork groups, covering at most `limit` rows (all by default).
 *  With `sentinelRef`, the list's paging sentinel follows them, standing in for
 *  the rows past `limit`. */
export type RenderForkRows = (
  rows: readonly DesktopSessionSummary[],
  limit?: number,
  sentinelRef?: React.Ref<HTMLDivElement>
) => React.ReactNode;

/** Panel-header action slot. Rail destinations (Projects/Workflows/Schedules/
 *  Webhooks) hand their primary action to the panel title row instead of
 *  printing a second page header inside the list. */
export const SidebarPanelHeaderSlot = React.createContext<HTMLElement | null>(null);

export function SidebarPanelAction({
  active = true,
  label,
  icon: Icon,
  className = '',
  disabled,
  onClick,
}: {
  /** Only the VISIBLE panel may own the shared header slot: every rail panel
   *  stays mounted behind [hidden] so its list keeps its scroll and data. */
  active?: boolean;
  label: string;
  icon: typeof FolderPlus;
  className?: string;
  disabled?: boolean;
  onClick(): void;
}) {
  const slot = useContext(SidebarPanelHeaderSlot);
  const button = (
    <button
      type="button"
      className={`session-panel-action ${className}`.trim()}
      aria-label={label}
      data-tooltip={label}
      disabled={disabled}
      onClick={onClick}
    >
      <Icon size={16} aria-hidden="true" />
    </button>
  );
  // No slot means the pane renders outside the sidebar (standalone hosts and
  // unit tests): keep the action inline so the surface stays complete.
  if (!slot) return button;
  return active ? createPortal(button, slot) : null;
}

/** Agents section: one single-line row per agent (face + name, a dot for an
 *  unread reply), opening that agent's chat on the Agents page. Right-click
 *  or Menu / Shift+F10 opens the 봇 page's contact menu. */
export function agentsSection(props: AgentsSectionProps) {
  return <AgentsSection {...props} />;
}

interface AgentsSectionProps {
  contacts: readonly AgentContact[];
  /** A session's status as its sidebar row shows it. */
  attentionOf?(sessionId: string): SessionAttention | '';
  /** Group rooms, in the 봇 page's order; listed right under the bots. */
  rooms?: readonly SidebarRoomRow[];
  onOpenRoom?(row: SidebarRoomRow): void;
  open: boolean;
  onToggleOpen(): void;
  selectedSessionId: string;
  onOpenAgent(contact: AgentContact): void;
  onOpenMenu?(contact: AgentContact, point: { x: number; y: number }): void;
  onOpenRoomMenu?(row: SidebarRoomRow, point: { x: number; y: number }): void;
  headerProps?: ReorderProps;
}

function indicatorAttention(indicator: { kind: string } | null | undefined, asking?: boolean): SessionAttention | '' {
  if (indicator?.kind === 'attention') return asking ? 'asking' : 'needs-you';
  if (indicator?.kind === 'running') return 'running';
  if (indicator?.kind === 'unread') return 'unread';
  return '';
}

/** The status a bot's row shows (running spinner, needs-you, failure, unread);
 *  a running home thread the caller's signal missed still spins. */
function contactAttention(
  contact: AgentContact,
  attentionOf?: (sessionId: string) => SessionAttention | ''
): SessionAttention | '' {
  return strongestSessionAttention([
    contact.session ? (attentionOf?.(contact.session.id) ?? '') : '',
    indicatorAttention(contact.indicator, contact.asking),
  ]);
}

function SectionHeadingToggle({
  label,
  open,
  onToggleOpen,
  status,
  className = '',
  unreadLabel,
  keyShortcuts,
}: {
  label: string;
  open: boolean;
  onToggleOpen(): void;
  status: SessionAttention | '';
  className?: string;
  unreadLabel?: string;
  /** The section's reorder keys (its header takes them from this button). */
  keyShortcuts?: string;
}) {
  return (
    <button
      type="button"
      className={`sidebar-recent-heading sidebar-heading-toggle ${className}`.trim()}
      aria-expanded={open}
      aria-keyshortcuts={keyShortcuts}
      onClick={toggleHeading(onToggleOpen)}
    >
      <span>{label}</span>
      {open ? <ChevronDown size={12} /> : <ChevronRight size={12} />}
      <SectionHeadingStatus
        status={status}
        name={label}
        unreadLabel={unreadLabel ?? t('{{name}} has new activity', { name: label })}
      />
    </button>
  );
}

function sectionDropHandlers(sessionDrop: SectionSessionDrop | undefined, reorder: ReturnType<typeof reorderTarget>) {
  return {
    onDragOver: (event: React.DragEvent<HTMLElement>) => {
      if (!sessionDrop?.onDragOver(event)) reorder?.onDragOver?.(event);
    },
    onDragLeave: sessionDrop?.onDragLeave,
    onDrop: (event: React.DragEvent<HTMLElement>) => {
      if (!sessionDrop?.onDrop(event)) reorder?.onDrop?.(event);
    },
  };
}

/** One bot row: a session drag source (drop it on a pane to open it) and a
 *  reorder target (drop it on another bot's row, or Alt+Arrow, to move it). */
function AgentBotRow({
  contact,
  selected,
  status,
  reorderProps,
  onReorderKey,
  onOpenAgent,
  onOpenMenu,
}: {
  contact: AgentContact;
  selected: boolean;
  status: SessionAttention | '';
  reorderProps: ReturnType<ReturnType<ReturnType<typeof useBotReorder>['bind']>['rowProps']>;
  onReorderKey?(event: React.KeyboardEvent<HTMLElement>): void;
  onOpenAgent(contact: AgentContact): void;
  onOpenMenu?(contact: AgentContact, point: { x: number; y: number }): void;
}) {
  const { dragProps, clickSuppressed } = useSessionDragSource(
    contact.session?.id ?? '',
    contact.name,
    contact.mixy ? undefined : contact.agentId
  );
  return (
    <div
      className={`session-row agent-session-row${selected ? ' selected' : ''}${status === 'running' ? ' working' : ''}`}
      data-agent-contact={contact.agentId}
      data-drag-frame="row"
      {...reorderProps}
      data-reordering={dragProps['data-dragging']}
      {...(onOpenMenu ? contextMenuRowProps((point) => onOpenMenu(contact, point)) : {})}
    >
      <button
        type="button"
        className="session-row-main"
        aria-current={selected ? 'page' : undefined}
        aria-haspopup={onOpenMenu ? 'menu' : undefined}
        aria-keyshortcuts={onReorderKey ? 'Alt+ArrowUp Alt+ArrowDown' : undefined}
        data-drag-handle={dragProps.draggable ? '' : undefined}
        {...dragProps}
        onKeyDown={onReorderKey}
        onClick={() => {
          if (!clickSuppressed()) onOpenAgent(contact);
        }}
      >
        <span className="session-agent-avatar">
          <AgentAvatar
            agentId={contact.agentId}
            avatar={contact.avatar}
            className="agent-contact-mascot"
            priority={2}
          />
          {contact.mixy && (
            <span className="agent-contact-badge" title={t('Representative bot')}>
              <Star size={8} fill="currentColor" strokeWidth={0} aria-hidden="true" />
            </span>
          )}
        </span>
        <span className="session-row-copy">
          <b>{contact.name}</b>
        </span>
        <NotificationMuteMark target={{ kind: 'agent', id: contact.agentId }} />
      </button>
      {status && status !== 'unread' && (
        <span className="session-row-status" data-working={status === 'running' || undefined}>
          <SessionRowStatusIcon status={status} name={contact.name} count={contact.approvals} />
        </span>
      )}
      {status === 'unread' && <SessionRowUnreadDot name={contact.name} />}
    </div>
  );
}

function AgentsSection({
  contacts,
  rooms = [],
  onOpenRoom,
  open,
  onToggleOpen,
  selectedSessionId,
  onOpenAgent,
  onOpenMenu,
  onOpenRoomMenu,
  attentionOf,
  headerProps,
}: AgentsSectionProps) {
  const botList = useBotReorder().bind(contacts);
  const reorder = reorderTarget(headerProps);
  const headingStatus = open
    ? ''
    : strongestSessionAttention([
        ...contacts.map((contact) => contactAttention(contact, attentionOf)),
        ...rooms.map(({ indicator }) => indicatorAttention(indicator)),
      ]);
  return (
    <section className="sidebar-recent sidebar-agents" aria-label={t('Bots')} {...reorder}>
      <div className="sidebar-category-header" {...reorderHandle(headerProps)}>
        <SectionHeadingToggle
          label={t('Bots')}
          open={open}
          onToggleOpen={onToggleOpen}
          status={headingStatus}
          keyShortcuts={headerProps?.['aria-keyshortcuts']}
        />
      </div>
      {open && (
        <nav className="session-list agent-session-list" aria-label={t('Bots')} {...botList.listProps}>
          {contacts.map((contact) => {
            const selected = Boolean(contact.session) && contact.session?.id === selectedSessionId;
            const status = contactAttention(contact, attentionOf);
            return (
              <AgentBotRow
                key={contact.agentId}
                contact={contact}
                selected={selected}
                status={status}
                reorderProps={botList.rowProps(contact)}
                onReorderKey={contact.mixy ? undefined : (event) => botList.onKeyDown(contact, event)}
                onOpenAgent={onOpenAgent}
                onOpenMenu={onOpenMenu}
              />
            );
          })}
          {rooms.map((row) => {
            const selected = row.sessionId === selectedSessionId;
            const { indicator } = row;
            return (
              <div
                key={row.sessionId}
                className={`session-row agent-session-row${selected ? ' selected' : ''}`}
                data-agent-room={row.room.id}
                {...(onOpenRoomMenu ? contextMenuRowProps((point) => onOpenRoomMenu(row, point)) : {})}
              >
                <button
                  type="button"
                  className="session-row-main"
                  aria-current={selected ? 'page' : undefined}
                  aria-haspopup={onOpenRoomMenu ? 'menu' : undefined}
                  onClick={() => onOpenRoom?.(row)}
                >
                  <span className="session-agent-avatar session-row-slot-room">
                    <Users size={14} aria-hidden="true" />
                  </span>
                  <span className="session-row-copy">
                    <b>{row.name}</b>
                  </span>
                  <NotificationMuteMark target={{ kind: 'room', id: row.room.id }} />
                </button>
                {indicator?.kind === 'running' && <SessionRowStatusIcon status="running" name={row.name} />}
                {indicator?.kind === 'unread' && <SessionRowUnreadDot name={row.name} />}
              </div>
            );
          })}
        </nav>
      )}
    </section>
  );
}

/** Scroller-level drag handlers: the dead space around the drop targets
 *  (side padding, gaps between sections) resolves to the nearest target. */
export interface SessionGapDrop {
  onDragOver(event: React.DragEvent<HTMLElement>): void;
  onDragLeave(event: React.DragEvent<HTMLElement>): void;
  onDrop(event: React.DragEvent<HTMLElement>): void;
}

/** A session row dragged onto Favorites stars it; onto Recent, it leaves the
 *  grouping its drag started in. */
export interface SectionSessionDrop {
  /** Drop-zone key of the section (never a project key). */
  key: string;
  /** A session this section can take is being dragged. */
  available: boolean;
  /** The section is highlighted as the drop target. */
  active: boolean;
  /** True when the dragged session may drop here (claims the event). */
  onDragOver(event: React.DragEvent<HTMLElement>): boolean;
  onDragLeave(event: React.DragEvent<HTMLElement>): void;
  onDrop(event: React.DragEvent<HTMLElement>): boolean;
}

/** Favorites section: starred, non-archived sessions pinned above Recent. */
export function favoritesSection({
  rows,
  sessionDrop,
  open,
  onToggleOpen,
  headerProps,
  renderRows,
  attentionOf,
}: {
  rows: DesktopSessionSummary[];
  sessionDrop?: SectionSessionDrop;
  open: boolean;
  onToggleOpen(): void;
  headerProps?: ReorderProps;
  renderRows: RenderForkRows;
  attentionOf(sessionId: string): SessionAttention | '';
}) {
  const reorder = reorderTarget(headerProps);
  const headingStatus = groupSessionAttention(
    !open,
    rows.map((session) => session.id),
    attentionOf
  );
  return (
    <section
      className="sidebar-recent sidebar-favorites"
      aria-label={t('Favorites')}
      data-session-drop={sessionDrop?.active ? 'true' : undefined}
      data-session-drop-zone={sessionDrop?.key}
      {...reorder}
      {...sectionDropHandlers(sessionDrop, reorder)}
    >
      <div className="sidebar-category-header" {...reorderHandle(headerProps)}>
        <SectionHeadingToggle
          label={t('Favorites')}
          open={open}
          onToggleOpen={onToggleOpen}
          status={headingStatus}
          keyShortcuts={headerProps?.['aria-keyshortcuts']}
        />
      </div>
      {open && (
        <nav className="session-list favorite-session-list" aria-label={t('Favorites')}>
          {renderRows(rows)}
        </nav>
      )}
    </section>
  );
}

/** 확인 필요 and 작업 중 (session-sidebar-status-groups.ts): sessions by their
 *  status, newest first, whatever their project. Unordered and no drop
 *  target: a session leaves the group when its status does. */
export function statusSection({
  group,
  label,
  rows,
  open,
  onToggleOpen,
  headerProps,
  renderRows,
  attentionOf,
}: {
  group: string;
  label: string;
  rows: DesktopSessionSummary[];
  open: boolean;
  onToggleOpen(): void;
  headerProps?: ReorderProps;
  renderRows: RenderForkRows;
  attentionOf(sessionId: string): SessionAttention | '';
}) {
  const headingStatus = groupSessionAttention(
    !open,
    rows.map((session) => session.id),
    attentionOf
  );
  return (
    <section
      className="sidebar-recent sidebar-status-group"
      data-status-group={group}
      aria-label={label}
      {...reorderTarget(headerProps)}
    >
      <div className="sidebar-category-header" {...reorderHandle(headerProps)}>
        <SectionHeadingToggle
          label={label}
          open={open}
          onToggleOpen={onToggleOpen}
          status={headingStatus}
          keyShortcuts={headerProps?.['aria-keyshortcuts']}
        />
      </div>
      {open && (
        <nav className="session-list status-session-list" aria-label={label}>
          {renderRows(rows)}
        </nav>
      )}
    </section>
  );
}

/** Recent section: the primary session catalog. Owns the invisible end
 *  sentinel that reveals the next page — pagination has NO control of its own
 *  (no "Show more"). */
export function recentSection({
  sessionsReady,
  rowCount,
  visibleRows,
  hasMoreRows,
  sentinelRef,
  open,
  onToggleOpen,
  headingStatus,
  archiveAllDisabled,
  onArchiveAll,
  headerProps,
  sessionDrop,
  renderRows,
  allRows,
}: {
  headerProps?: ReorderProps;
  sessionDrop?: SectionSessionDrop;
  sessionsReady: boolean;
  rowCount: number;
  visibleRows: DesktopSessionSummary[];
  hasMoreRows: boolean;
  sentinelRef: React.RefObject<HTMLDivElement | null>;
  open: boolean;
  onToggleOpen(): void;
  /** The collapsed heading's status (groupSessionAttention). */
  headingStatus: SessionAttention | '';
  archiveAllDisabled: boolean;
  onArchiveAll(): void;
  /** Renders the full list's fork groups, covering `visibleRows.length` rows. */
  renderRows: RenderForkRows;
  allRows: readonly DesktopSessionSummary[];
}) {
  const reorder = reorderTarget(headerProps);
  return (
    // A zone only while it can take the drag: it would otherwise win the gaps
    // its neighbours reach into (nearestDropZone).
    <section
      className="sidebar-recent"
      aria-label={t('Recent sessions')}
      data-session-drop={sessionDrop?.active ? 'true' : undefined}
      data-session-drop-zone={sessionDrop?.available ? sessionDrop.key : undefined}
      {...reorder}
      {...sectionDropHandlers(sessionDrop, reorder)}
    >
      <div className="sidebar-category-header" {...reorderHandle(headerProps)} {...rowOverflowHostProps()}>
        <SectionHeadingToggle
          label={t('Recent')}
          open={open}
          onToggleOpen={onToggleOpen}
          status={headingStatus}
          unreadLabel={t('Recent has new activity')}
          keyShortcuts={headerProps?.['aria-keyshortcuts']}
        />
        <RowOverflowMenu
          label={t('Actions')}
          items={[
            {
              id: 'archive-all',
              label: t('Archive all'),
              disabled: archiveAllDisabled,
              onSelect: onArchiveAll,
            },
          ]}
        />
      </div>
      {open && (
        <nav id="recent-session-list" className="session-list recent-session-list" aria-label={t('Recent sessions')}>
          {rowCount === 0 &&
            (!sessionsReady ? (
              <InitialSurface />
            ) : (
              <p className="sidebar-section-empty mx-empty-state" ref={emptyStateHost}>
                {t('No sessions.')}
              </p>
            ))}
          {renderRows(allRows, visibleRows.length, hasMoreRows ? sentinelRef : undefined)}
        </nav>
      )}
    </section>
  );
}

/** Sessions a project folder shows when opened; More reveals the next batch. */
export const PROJECT_SESSION_PAGE_ROWS = 5;

/** Drag-reorder props from usePersistedListOrder, spread on a section header
 *  or a project folder row. */
type ReorderProps = ReturnType<ReturnType<typeof usePersistedListOrder>['getReorderProps']>;

/** The heading/folder row is the grip (drag, and Alt+Arrow from its focused
 *  button, which names the keys); the whole section/folder group is the drop
 *  target, so releasing over its rows still reorders. */
function reorderHandle(props?: ReorderProps) {
  return (
    props && {
      draggable: props.draggable,
      'data-drag-handle': props['data-drag-handle'],
      onDragStart: props.onDragStart,
      onDragEnd: props.onDragEnd,
      onKeyDownCapture: props.onKeyDownCapture,
    }
  );
}
function reorderTarget(props?: ReorderProps) {
  if (!props) return undefined;
  const {
    draggable: _grip,
    'data-drag-handle': _handle,
    onDragStart: _start,
    onDragEnd: _end,
    'aria-keyshortcuts': _shortcuts,
    onKeyDownCapture: _keys,
    ...target
  } = props;
  return target;
}

export type ProjectSessionGroup = {
  key: string;
  path: string;
  name: string;
  rows: DesktopSessionSummary[];
  /** The project's sessions another group shows (즐겨찾기, a status group). */
  shownElsewhere?: number;
};

/** Registered projects as sidebar folders. A session belongs to the project
 *  the user moved it to, else the deepest project containing its projectPath,
 *  worktree project or cwd; other sessions stay in Recent only. Folders come newest-activity first; the user's drag order is
 *  applied on top of that. Expects activity-desc rows. */
export function groupProjectSessions(
  projects: readonly DesktopProjectSummary[],
  activityOrderedRows: readonly DesktopSessionSummary[]
): ProjectSessionGroup[] {
  const byKey = new Map<string, ProjectSessionGroup>();
  for (const project of projects) {
    const key = projectIdentity(project.path);
    if (!key || byKey.has(key)) continue;
    const name = project.alias?.trim() || project.name?.trim() || project.path;
    byKey.set(key, { key, path: project.path, name, rows: [] });
  }
  const keys = [...byKey.keys()];
  for (const session of activityOrderedRows) {
    byKey.get(sessionProjectKey(session, keys))?.rows.push(session);
  }
  const newest = (group: ProjectSessionGroup) =>
    group.rows.length ? Number(group.rows[0].activityAt) || group.rows[0].updatedAt : 0;
  return [...byKey.values()].sort((left, right) => newest(right) - newest(left));
}

interface ProjectsSectionProps {
  /** A session row dragged over a folder moves it into that project. */
  sessionDrop?: {
    /** Key of the folder currently highlighted as the drop target. */
    activeKey: string;
    /** True while a session row is being dragged. */
    dragging: boolean;
    /** True when the dragged session may drop on this folder (claims the event). */
    onDragOver(group: ProjectSessionGroup, event: React.DragEvent<HTMLElement>): boolean;
    onDragLeave(group: ProjectSessionGroup, event: React.DragEvent<HTMLElement>): void;
    onDrop(group: ProjectSessionGroup, event: React.DragEvent<HTMLElement>): boolean;
  };
  /** Right-click / Menu key on a folder row. */
  onFolderMenu?(group: ProjectSessionGroup, point: { x: number; y: number }): void;
  /** Inline rename of one folder (its project display name). */
  rename?: {
    key: string;
    draft: string;
    onDraft(value: string): void;
    onCommit(group: ProjectSessionGroup): void;
    onCancel(): void;
  } | null;
  groups: ProjectSessionGroup[];
  /** Explicit folder open choices; a folder without an entry is open. */
  projectOpen: OpenMap;
  onToggleProject(key: string): void;
  rowLimits: ReadonlyMap<string, number>;
  onShowMore(key: string): void;
  onNewTask(projectPath: string): void;
  folderReorderProps(key: string): ReorderProps;
  /** The projects' place among the sidebar's sections. The projects have no
   *  heading of their own to drag, but another section's heading drops before
   *  or after them on any folder. */
  sectionReorder?: ReorderProps;
  /** The strongest status of one session; a collapsed folder shows its
   *  sessions' strongest. */
  attentionOf(sessionId: string): SessionAttention | '';
  renderRows(rows: readonly DesktopSessionSummary[], limit: number, groupKey: string): React.ReactNode;
}

/** A project's sessions by branch. Sessions on one branch (the project's own
 *  checkout, usually main) list plainly (`branches` empty). Once they span
 *  several, each branch is a sub-category: the checkout's branch first (it also
 *  holds sessions with no known branch), the rest by newest activity. */
export function splitBranchRows(rows: readonly DesktopSessionSummary[]) {
  const checkout =
    rows.find((session) => session.workspace && !session.workspace.worktreeId && session.workspace.branch)?.workspace
      ?.branch ||
    rows.find((session) => session.workspace?.mergeTarget)?.workspace?.mergeTarget ||
    'main';
  const byBranch = new Map<string, { name: string; rows: DesktopSessionSummary[]; newest: number }>();
  for (const session of rows) {
    const branch = (session.workspace?.worktreeId && session.workspace.branch) || checkout;
    const activity = Number(session.activityAt) || session.updatedAt;
    const entry = byBranch.get(branch) ?? { name: branch, rows: [], newest: 0 };
    entry.rows.push(session);
    entry.newest = Math.max(entry.newest, activity);
    byBranch.set(branch, entry);
  }
  if (byBranch.size < 2) return { branches: [] };
  const branches = [...byBranch.values()].sort(
    (a, b) => Number(b.name === checkout) - Number(a.name === checkout) || b.newest - a.newest
  );
  return { branches };
}

/** Open-state key of a branch sub-category inside a project folder. */
export function projectBranchKey(groupKey: string, branch: string) {
  return `${groupKey}\n${branch}`;
}

function ProjectFolderRename({
  rename,
  group,
}: {
  rename: NonNullable<ProjectsSectionProps['rename']>;
  group: ProjectSessionGroup;
}) {
  return (
    <input
      className="session-title-input project-folder-rename"
      value={rename.draft}
      maxLength={160}
      // biome-ignore lint/a11y/noAutofocus: rename starts from an explicit menu action
      autoFocus
      aria-label={t('Rename')}
      onFocus={(event) => event.currentTarget.select()}
      onInput={(event) => rename.onDraft(event.currentTarget.value)}
      onKeyDown={(event) => {
        event.stopPropagation();
        if (event.key === 'Enter' && !event.nativeEvent.isComposing) {
          event.preventDefault();
          rename.onCommit(group);
        } else if (event.key === 'Escape') {
          event.preventDefault();
          rename.onCancel();
        }
      }}
      onBlur={() => rename.onCommit(group)}
    />
  );
}

/** One project folder: its drag/drop target, folder row (with inline rename and
 *  menu), and the opened sessions page. */
function projectFolderGroup(
  group: ProjectSessionGroup,
  {
    projectOpen,
    rowLimits,
    onShowMore,
    onNewTask,
    onToggleProject,
    folderReorderProps,
    sectionReorder,
    attentionOf,
    renderRows,
    onFolderMenu,
    rename,
    sessionDrop,
  }: ProjectsSectionProps,
  edge: { first: boolean; last: boolean }
) {
  const expanded = isOpen(projectOpen, group.key);
  const reorder = folderReorderProps(group.key);
  // A section heading dropped on the projects lands before the first folder or after the last: its line shows there.
  const sectionDrop = sectionReorder?.['data-drop-position'];
  const sectionLine = (sectionDrop === 'before' && edge.first) || (sectionDrop === 'after' && edge.last);
  const limit = rowLimits.get(group.key) ?? PROJECT_SESSION_PAGE_ROWS;
  // A collapsed folder speaks for its hidden sessions with their strongest status.
  const attention = groupSessionAttention(
    !expanded,
    group.rows.map((session) => session.id),
    attentionOf
  );
  const { branches } = splitBranchRows(group.rows);
  return (
    <section
      className="sidebar-recent project-group"
      key={group.key}
      aria-label={group.name}
      data-project-key={group.key}
      data-session-drop={sessionDrop?.activeKey === group.key ? 'true' : undefined}
      data-session-drop-zone={sessionDrop ? group.key : undefined}
      {...reorderTarget(reorder)}
      data-drop-position={reorder['data-drop-position'] ?? (sectionLine ? sectionDrop : undefined)}
      // Each order answers only the drag it began: a folder's, or a section heading's.
      onDragOver={(event) => {
        if (sessionDrop?.onDragOver(group, event)) return;
        reorder.onDragOver?.(event);
        sectionReorder?.onDragOver(event);
      }}
      onDragLeave={sessionDrop ? (event) => sessionDrop.onDragLeave(group, event) : undefined}
      onDrop={(event) => {
        if (sessionDrop?.onDrop(group, event)) return;
        reorder.onDrop?.(event);
        sectionReorder?.onDrop(event);
      }}
    >
      {/* biome-ignore lint/a11y/noStaticElementInteractions: right-click is a pointer shortcut; the folder button inside opens the same menu from the keyboard (Menu / Shift+F10). */}
      <div
        className="sidebar-category-header project-folder"
        {...(rename?.key === group.key ? {} : reorderHandle(reorder))}
        onContextMenu={
          onFolderMenu
            ? (event) => {
                event.preventDefault();
                onFolderMenu(group, pointerMenuPoint(event));
              }
            : undefined
        }
      >
        {rename?.key === group.key && <ProjectFolderRename rename={rename} group={group} />}
        <button
          type="button"
          className="sidebar-recent-heading sidebar-heading-toggle project-folder-toggle"
          aria-expanded={expanded}
          aria-haspopup={onFolderMenu ? 'menu' : undefined}
          aria-keyshortcuts={reorder['aria-keyshortcuts']}
          data-tooltip={group.path}
          hidden={rename?.key === group.key}
          onClick={toggleHeading(() => onToggleProject(group.key))}
          onKeyDown={(event) => {
            if (!onFolderMenu || !isContextMenuKey(event)) return;
            event.preventDefault();
            onFolderMenu(group, elementMenuPoint(event.currentTarget));
          }}
        >
          <span>{group.name}</span>
          {expanded ? <ChevronDown size={12} /> : <ChevronRight size={12} />}
          <SectionHeadingStatus
            status={attention}
            name={group.name}
            unreadLabel={t('{{name}} has new activity', { name: group.name })}
          />
        </button>
        {/* Like a collapsed section heading: the status mark takes the
            trailing slot, so the + yields until the folder opens. */}
        {!attention && (
          <button
            type="button"
            className="row-overflow-trigger project-folder-new"
            aria-label={t('New task')}
            data-tooltip={t('New task')}
            onClick={() => onNewTask(group.path)}
          >
            <Plus size={14} aria-hidden="true" />
          </button>
        )}
      </div>
      {expanded && (
        <nav
          className={`session-list project-session-list${branches.length > 0 ? ' project-session-list-split' : ''}`}
          aria-label={group.name}
        >
          {branches.length === 0 && renderRows(group.rows, limit, group.key)}
          {branches.map((branch) => {
            const branchKey = projectBranchKey(group.key, branch.name);
            const branchOpen = isOpen(projectOpen, branchKey);
            return (
              <React.Fragment key={branchKey}>
                <button
                  type="button"
                  className="session-subheading"
                  aria-expanded={branchOpen}
                  onClick={() => onToggleProject(branchKey)}
                >
                  <span className="session-row-slot" aria-hidden="true">
                    <GitBranch size={14} />
                  </span>
                  <span className="session-subheading-name">{branch.name}</span>
                  {branchOpen ? <ChevronDown size={12} /> : <ChevronRight size={12} />}
                </button>
                {branchOpen && renderRows(branch.rows, branch.rows.length, group.key)}
              </React.Fragment>
            );
          })}
          {branches.length === 0 && group.rows.length > limit && (
            <button type="button" className="session-row project-group-more" onClick={() => onShowMore(group.key)}>
              <span className="session-row-slot" aria-hidden="true" />
              <span className="session-row-copy">
                <b>{t('More')}</b>
              </span>
            </button>
          )}
        </nav>
      )}
    </section>
  );
}

/** The project folders that show: a project with no sessions has none,
 *  except while a session is dragged, so it can be dropped into one. */
export function shownProjectGroups(groups: readonly ProjectSessionGroup[], sessionDragging: boolean) {
  return sessionDragging ? groups : groups.filter((group) => group.rows.length > 0 || group.shownElsewhere);
}

/** One top-level category per registered project. The heading is the drag
 *  handle for reordering and its hover + starts a task in that project. */
export function projectsSection(props: ProjectsSectionProps) {
  const groups = shownProjectGroups(props.groups, Boolean(props.sessionDrop?.dragging));
  return (
    <>
      {groups.map((group, index) =>
        projectFolderGroup(group, props, { first: index === 0, last: index === groups.length - 1 })
      )}
    </>
  );
}

/** Archived section: restore and permanent-delete of parked sessions, kept
 *  apart from Recent because those are the only bulk actions that leave or
 *  destroy the catalog. */
export function archivedSection({
  visibleRows,
  hasMoreRows,
  sentinelRef,
  open,
  onToggleOpen,
  actionsDisabled,
  onRestoreAll,
  onDeleteAll,
  headerProps,
  renderRows,
  allRows,
  attentionOf,
}: {
  headerProps?: ReorderProps;
  allRows: readonly DesktopSessionSummary[];
  visibleRows: DesktopSessionSummary[];
  hasMoreRows: boolean;
  sentinelRef: React.RefObject<HTMLDivElement | null>;
  open: boolean;
  onToggleOpen(): void;
  actionsDisabled: boolean;
  onRestoreAll(): void;
  onDeleteAll(): void;
  renderRows: RenderForkRows;
  attentionOf(sessionId: string): SessionAttention | '';
}) {
  const headingStatus = groupSessionAttention(
    !open,
    allRows.map((session) => session.id),
    attentionOf
  );
  return (
    <section
      className="sidebar-recent sidebar-archived"
      aria-label={t('Archived sessions')}
      {...reorderTarget(headerProps)}
    >
      <div className="sidebar-category-header" {...reorderHandle(headerProps)} {...rowOverflowHostProps()}>
        <SectionHeadingToggle
          label={t('Archived')}
          className="sidebar-archived-toggle"
          open={open}
          onToggleOpen={onToggleOpen}
          status={headingStatus}
          keyShortcuts={headerProps?.['aria-keyshortcuts']}
        />
        <RowOverflowMenu
          label={t('Actions')}
          items={[
            {
              id: 'restore-all',
              label: t('Restore all'),
              disabled: actionsDisabled,
              onSelect: onRestoreAll,
            },
            {
              id: 'delete-all-archived',
              label: t('Delete all archived sessions'),
              danger: true,
              separatorBefore: true,
              disabled: actionsDisabled,
              children: [
                {
                  id: 'confirm-delete-all-archived',
                  label: t('Confirm delete'),
                  danger: true,
                  onSelect: onDeleteAll,
                },
              ],
            },
          ]}
        />
      </div>
      {open && (
        <nav className="session-list archived-session-list" aria-label={t('Archived sessions')}>
          {renderRows(allRows, visibleRows.length, hasMoreRows ? sentinelRef : undefined)}
        </nav>
      )}
    </section>
  );
}

/** Drag separator for the sidebar width. The live pointer width is written
 *  straight to the element and the ref so a drag never re-renders the session
 *  lists; only the settled width reaches state and storage. */
export function sidebarResizeHandle({
  width,
  sidebarWidth,
  resizeStart,
  updateSidebarWidth,
  onFinishResize,
}: {
  width: number;
  sidebarWidth: number;
  resizeStart: { current: SidebarResizeStart | null };
  updateSidebarWidth(value: number): void;
  onFinishResize(): void;
}) {
  return (
    // biome-ignore lint/a11y/useSemanticElements: focusable, draggable splitter handle; an hr cannot take focus or children semantics here
    <div
      className="session-sidebar-resize"
      role="separator"
      tabIndex={0}
      aria-label={t('Resize session sidebar')}
      aria-orientation="vertical"
      aria-valuemin={MIN_SIDEBAR_WIDTH}
      aria-valuemax={MAX_SIDEBAR_WIDTH}
      aria-valuenow={width}
      aria-valuetext={`${width} pixels`}
      onDoubleClick={() => updateSidebarWidth(DEFAULT_SIDEBAR_WIDTH)}
      onKeyDown={(event) => {
        if (event.key === 'ArrowLeft') updateSidebarWidth(sidebarWidth - 16);
        else if (event.key === 'ArrowRight') updateSidebarWidth(sidebarWidth + 16);
        else if (event.key === 'Home') updateSidebarWidth(MIN_SIDEBAR_WIDTH);
        else if (event.key === 'End') updateSidebarWidth(MAX_SIDEBAR_WIDTH);
        else return;
        event.preventDefault();
      }}
      onPointerDown={(event) => {
        if (event.button !== 0) return;
        resizeStart.current = {
          clientX: event.clientX,
          width: sidebarWidth,
          pendingWidth: sidebarWidth,
        };
        event.currentTarget.setPointerCapture?.(event.pointerId);
        document.body.classList.add('session-sidebar-resizing');
        event.preventDefault();
      }}
      onPointerMove={(event) => {
        const start = resizeStart.current;
        if (!start) return;
        const next = clampSidebarWidth(start.width + event.clientX - start.clientX);
        start.pendingWidth = next;
        const sidebar = event.currentTarget.closest<HTMLElement>('.session-sidebar');
        sidebar?.style.setProperty('--session-sidebar-width', `${next}px`);
        event.currentTarget.setAttribute('aria-valuenow', String(next));
        event.currentTarget.setAttribute('aria-valuetext', `${next} pixels`);
      }}
      onPointerUp={onFinishResize}
      onPointerCancel={onFinishResize}
    />
  );
}
