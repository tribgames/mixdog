import {
  Archive,
  ArchiveRestore,
  ChevronDown,
  ChevronRight,
  CornerDownRight,
  GitFork,
  MessageCircle,
  Star,
  Trash2,
  X,
} from 'lucide-react';
import React, { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState, type RefObject } from 'react';
import type { DesktopSessionSummary } from '../shared/contract';
import type { SessionAttention } from '../shared/session-attention';
import { sessionDisplayTitle } from './session-display-title';
import { agentAvatar } from '../shared/core-src/runtime/shared/agent-avatar.mjs';
import { RoomMemberFace } from './agent-room-parts';
import { useArchivedBotIdentities } from './archived-bot-identity';
import { SessionRowStatusIcon, SessionRowUnreadDot } from './session-status-mark';
import { t } from './i18n';
import { useSessionOpenIntent } from './session-open-intent';
import { NotificationMuteMark } from './notification-controls';
import { beginPaneDrag, finishPaneDrag, type PaneDragSession } from './pane-drag-session';
import { elementMenuPoint, isContextMenuKey, pointerMenuPoint } from './ScmContextMenu';
import { rowGrip } from './separate/part-menu';
import type { usePersistedListOrder } from './use-persisted-list-order';

export function sessionLabel(session: DesktopSessionSummary) {
  return sessionDisplayTitle(session, t('Untitled session'));
}

/** The question before a deleted bot's archived chat is deleted for good. */
export function permanentBotDeleteMessage(name: string): string {
  return t(
    "Delete {{name}} for good? Its conversation history, its schedules and webhooks, and the bot's remaining data are deleted and cannot be restored.",
    { name }
  );
}

/** The face a deleted bot left (archived-bot-identity.ts), else its id's default. */
function DeletedBotFace({ agentId }: { agentId: string }) {
  const identity = useArchivedBotIdentities().get(agentId);
  return (
    <RoomMemberFace
      member={{ id: agentId, name: identity?.name ?? agentId, avatar: identity?.avatar ?? agentAvatar(agentId, null) }}
      className="session-row-bot-face"
    />
  );
}

/** Display-only title of the n-th fork; the stored title is unchanged. */
function forkDisplayTitle(title: string, n: number) {
  return t('{{title}} (fork {{n}})', { title, n });
}

/** Drag-reorder props for one row (see usePersistedListOrder.getReorderProps). */
export type SessionRowReorder = ReturnType<ReturnType<typeof usePersistedListOrder>['getReorderProps']>;

export const SessionSidebarRow = React.memo(function SessionSidebarRow({
  session,
  reorder,
  active,
  working,
  attention,
  rowKey,
  editingRowKey,
  sessionTitleDraft,
  sessionTitleInvalid,
  confirmingSessionId,
  deletingSessionId,
  onTitleDraftChange,
  onStartRename,
  onCancelRename,
  onCommitRename,
  onPrefetchSession,
  onResumeSession,
  onCloseEditor,
  onSetConfirming,
  onSetDeleting,
  onRequestDelete,
  onArchiveSession,
  onFavoriteSession,
  onDeleteSession,
  onOpenMenu,
  forkKind,
  forkExpanded,
  forkNumber,
  onToggleFork,
}: {
  session: DesktopSessionSummary;
  reorder?: Partial<SessionRowReorder>;
  active: boolean;
  working?: boolean;
  /** The strongest status (needs you > failed > running > unread). */
  attention: SessionAttention | '';
  /** Fork grouping: the original (`root`, with its expansion) or a numbered fork. */
  forkKind?: 'root' | 'child';
  forkExpanded?: boolean;
  forkNumber?: number;
  onToggleFork?(sessionId: string): void;
  /** Right-click / Menu key: the sidebar owns the menu and its items. */
  onOpenMenu?(
    session: DesktopSessionSummary,
    point: { x: number; y: number },
    rowKey: string,
    shownTitle: string
  ): void;
  /** Row identifier; the inline editor opens on one row only. */
  rowKey: string;
  editingRowKey: string;
  sessionTitleDraft: string;
  sessionTitleInvalid: boolean;
  confirmingSessionId: string;
  deletingSessionId: string;
  onTitleDraftChange(value: string): void;
  onStartRename(session: DesktopSessionSummary, rowKey: string): void;
  onCancelRename(): void;
  onCommitRename(session: DesktopSessionSummary, fromBlur?: boolean): void;
  onPrefetchSession(sessionId: string): void;
  onResumeSession(sessionId: string): void;
  onCloseEditor(): void;
  onSetConfirming: React.Dispatch<React.SetStateAction<string>>;
  onSetDeleting: React.Dispatch<React.SetStateAction<string>>;
  onRequestDelete(sessionId: string): void;
  onArchiveSession(sessionId: string, archived: boolean): Promise<void>;
  onFavoriteSession(sessionId: string, favorite: boolean): Promise<void>;
  onDeleteSession(sessionId: string): Promise<void>;
}) {
  return (
    <SessionRow
      session={session}
      reorder={reorder}
      active={active}
      working={working}
      attention={attention}
      editing={editingRowKey === rowKey}
      titleDraft={sessionTitleDraft}
      titleInvalid={sessionTitleInvalid}
      onArchiveSession={onArchiveSession}
      onFavoriteSession={onFavoriteSession}
      onOpenMenu={onOpenMenu && ((target, point, shownTitle) => onOpenMenu(target, point, rowKey, shownTitle))}
      forkKind={forkKind}
      forkExpanded={forkExpanded}
      forkNumber={forkNumber}
      onToggleFork={onToggleFork}
      onTitleDraftChange={onTitleDraftChange}
      onStartRename={(target) => onStartRename(target, rowKey)}
      onCancelRename={onCancelRename}
      onCommitRename={onCommitRename}
      onPrefetchSession={onPrefetchSession}
      onResumeSession={onResumeSession}
      confirmingDelete={confirmingSessionId === session.id}
      deleting={deletingSessionId === session.id}
      onStartDelete={(target) => {
        onCloseEditor();
        onRequestDelete(target.id);
      }}
      onCancelDelete={() => onSetConfirming('')}
      onConfirmDelete={(target) => {
        onSetDeleting(target.id);
        void onDeleteSession(target.id)
          .then(() => onSetConfirming(''))
          .catch(() => {})
          .finally(() => onSetDeleting(''));
      }}
    />
  );
});

/** Whether the title is wider than its slot: only then does it fade at the row edge. */
function useTitleOverflow(label: string) {
  const titleRef = useRef<HTMLElement>(null);
  const [overflowing, setOverflowing] = useState(false);
  // biome-ignore lint/correctness/useExhaustiveDependencies: label is not read, but a new title changes the text width and must re-measure.
  useLayoutEffect(() => {
    const title = titleRef.current;
    if (!title) return undefined;
    const measure = () => setOverflowing(title.scrollWidth > title.clientWidth);
    measure();
    // Test DOMs have no observer; they only need the first measurement.
    if (typeof ResizeObserver === 'undefined') return undefined;
    const observer = new ResizeObserver(measure);
    observer.observe(title);
    return () => observer.disconnect();
  }, [label]);
  return { titleRef, overflowing };
}

/** Pressing F2 in the composer renames the session it sends to. */
function useComposerRenameShortcut(
  enabled: boolean,
  session: DesktopSessionSummary,
  titleInput: RefObject<HTMLInputElement | null>,
  onStartRename: (session: DesktopSessionSummary) => void
) {
  useEffect(() => {
    if (!enabled) return undefined;
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key !== 'F2' || event.defaultPrevented || event.isComposing) return;
      if (event.ctrlKey || event.metaKey || event.altKey || event.shiftKey) return;
      if (!(event.target instanceof Element) || !event.target.matches('form.composer textarea')) return;
      if (event.target.closest<HTMLElement>('form.composer')?.dataset.composerSessionId !== session.id) return;
      // A parked (closed drawer, retained) sidebar is inert.
      if (!titleInput.current || titleInput.current.closest('[inert]')) return;
      event.preventDefault();
      onStartRename(session);
    };
    window.addEventListener('keydown', onKeyDown);
    return () => window.removeEventListener('keydown', onKeyDown);
  }, [enabled, onStartRename, session, titleInput]);
}

function SessionRowActions({
  session,
  label,
  editing,
  confirmingDelete,
  deleting,
  finalizeOpen,
  onStartDelete,
  onCancelDelete,
  onConfirmDelete,
  onArchiveSession,
  onFavoriteSession,
}: {
  session: DesktopSessionSummary;
  label: string;
  editing: boolean;
  confirmingDelete: boolean;
  deleting: boolean;
  finalizeOpen(): void;
  onStartDelete(session: DesktopSessionSummary): void;
  onCancelDelete(): void;
  onConfirmDelete(session: DesktopSessionSummary): void;
  onArchiveSession(sessionId: string, archived: boolean): Promise<void>;
  onFavoriteSession(sessionId: string, favorite: boolean): Promise<void>;
}) {
  return (
    <div
      className="session-row-actions"
      onClickCapture={finalizeOpen}
      inert={editing ? true : undefined}
      aria-hidden={editing ? true : undefined}
    >
      {/* Archived rows always carry restore/delete; any other row shows the
          same cancel/confirm pair while a menu-started delete awaits
          confirmation. */}
      {(session.archived === true || confirmingDelete) && (
        <>
          {/* A deleted bot's chat restores the bot with it (session-sidebar.tsx). */}
          <button
            type="button"
            className={`session-row-action ${confirmingDelete ? 'session-row-delete-cancel' : 'session-row-restore'}`}
            aria-label={
              confirmingDelete ? t('Cancel deleting {{name}}', { name: label }) : t('Restore {{name}}', { name: label })
            }
            data-tooltip={confirmingDelete ? t('Cancel') : t('Restore')}
            disabled={confirmingDelete && deleting}
            onClick={(event) => {
              event.preventDefault();
              event.stopPropagation();
              if (confirmingDelete) onCancelDelete();
              else void onArchiveSession(session.id, false).catch(() => {});
            }}
          >
            {confirmingDelete ? <X size={14} /> : <ArchiveRestore size={14} />}
          </button>
          <button
            type="button"
            className={`session-row-action ${
              confirmingDelete ? 'session-row-delete-confirm' : 'session-row-delete danger'
            }`}
            aria-label={
              confirmingDelete ? t('Confirm deleting {{name}}', { name: label }) : t('Delete {{name}}', { name: label })
            }
            data-tooltip={confirmingDelete ? t('Delete') : undefined}
            disabled={confirmingDelete && deleting}
            onClick={(event) => {
              event.preventDefault();
              event.stopPropagation();
              if (confirmingDelete) onConfirmDelete(session);
              else onStartDelete(session);
            }}
          >
            <Trash2 size={confirmingDelete ? 12 : 13} />
          </button>
        </>
      )}
      {session.archived !== true && !confirmingDelete && (
        <>
          <button
            type="button"
            className={`session-row-action session-row-favorite ${session.favorite === true ? 'active' : ''}`}
            aria-label={session.favorite === true ? t('Remove from favorites') : t('Add to favorites')}
            aria-pressed={session.favorite === true}
            data-tooltip={session.favorite === true ? t('Remove from favorites') : t('Add to favorites')}
            onClick={(event) => {
              event.preventDefault();
              event.stopPropagation();
              void onFavoriteSession(session.id, session.favorite !== true).catch(() => {});
            }}
          >
            <Star size={14} fill={session.favorite === true ? 'currentColor' : 'none'} />
          </button>
          <button
            type="button"
            className="session-row-action session-row-archive"
            aria-label={t('Archive {{name}}', { name: label })}
            data-tooltip={t('Archive')}
            onClick={(event) => {
              event.preventDefault();
              event.stopPropagation();
              void onArchiveSession(session.id, true).catch(() => {});
            }}
          >
            <Archive size={14} />
          </button>
        </>
      )}
    </div>
  );
}

function leadingSlotIcon(forkKind: 'root' | 'child' | undefined, deletedBot: string) {
  if (forkKind === 'root') {
    return <GitFork className="session-row-fork-icon" data-fork="root" size={14} aria-hidden="true" />;
  }
  if (forkKind === 'child') {
    return <CornerDownRight className="session-row-fork-icon" data-fork="child" size={14} aria-hidden="true" />;
  }
  if (deletedBot) return <DeletedBotFace agentId={deletedBot} />;
  return <MessageCircle className="session-row-chat-icon" size={14} aria-hidden="true" />;
}

const SessionRow = React.memo(function SessionRow({
  session,
  reorder,
  active,
  working,
  attention,
  editing,
  titleDraft,
  titleInvalid,
  onTitleDraftChange,
  onStartRename,
  onCancelRename,
  onCommitRename,
  onPrefetchSession,
  onResumeSession,
  confirmingDelete,
  deleting,
  onStartDelete,
  onCancelDelete,
  onConfirmDelete,
  onArchiveSession,
  onFavoriteSession,
  onOpenMenu,
  forkKind,
  forkExpanded,
  forkNumber,
  onToggleFork,
}: {
  session: DesktopSessionSummary;
  reorder?: Partial<SessionRowReorder>;
  active: boolean;
  working?: boolean;
  attention: SessionAttention | '';
  forkKind?: 'root' | 'child';
  forkExpanded?: boolean;
  forkNumber?: number;
  onToggleFork?(sessionId: string): void;
  onOpenMenu?(session: DesktopSessionSummary, point: { x: number; y: number }, shownTitle: string): void;
  editing: boolean;
  titleDraft: string;
  titleInvalid: boolean;
  onTitleDraftChange(value: string): void;
  onStartRename(session: DesktopSessionSummary): void;
  onCancelRename(): void;
  onCommitRename(session: DesktopSessionSummary, fromBlur?: boolean): void;
  onPrefetchSession(sessionId: string): void;
  onResumeSession(sessionId: string): void;
  confirmingDelete: boolean;
  deleting: boolean;
  onStartDelete(session: DesktopSessionSummary): void;
  onCancelDelete(): void;
  onConfirmDelete(session: DesktopSessionSummary): void;
  onArchiveSession(sessionId: string, archived: boolean): Promise<void>;
  onFavoriteSession(sessionId: string, favorite: boolean): Promise<void>;
}) {
  const resume = useCallback(() => onResumeSession(session.id), [onResumeSession, session.id]);
  const titleInput = useRef<HTMLInputElement>(null);
  const nativeDrag = useRef<PaneDragSession | null>(null);
  const dragSourceMounted = useRef(true);
  const suppressClick = useRef(false);
  const [dragging, setDragging] = useState(false);
  const label = forkNumber ? forkDisplayTitle(sessionLabel(session), forkNumber) : sessionLabel(session);
  // A deleted bot's archived chat: the bot's face before its name.
  const deletedBot = session.agentDeleted === true ? session.agentHome || '' : '';
  const { titleRef, overflowing } = useTitleOverflow(label);
  const dragSelection = useMemo(
    () => ({ kind: 'session' as const, id: session.id, title: label }),
    [label, session.id]
  );
  useLayoutEffect(() => {
    if (!editing) return;
    titleInput.current?.focus({ preventScroll: true });
    titleInput.current?.select();
  }, [editing]);
  // Pressing a row (mouse, touch, pen) or focusing it is the commitment to
  // open it: request the lane then, so it is usually held by the click's
  // commit. The sidebar dedupes per session and the read joins the open's.
  const openIntent = useSessionOpenIntent(session.id, onPrefetchSession, {
    warmContext: !active && !editing && !confirmingDelete && !deleting,
  });
  const { handlers: openHandlers, finalize: finalizeOpen } = openIntent;
  const activateFromClick = useCallback(() => {
    try {
      if (suppressClick.current) {
        suppressClick.current = false;
        return;
      }
      if (editing || confirmingDelete || deleting) return;
      resume();
    } finally {
      // Opening confirmed the intent synchronously if it navigated.
      finalizeOpen();
    }
  }, [confirmingDelete, deleting, editing, resume, finalizeOpen]);
  const toggleFork = (event: React.SyntheticEvent) => {
    finalizeOpen();
    event.preventDefault();
    event.stopPropagation();
    onToggleFork?.(session.id);
  };
  useComposerRenameShortcut(!editing && !confirmingDelete && !deleting, session, titleInput, onStartRename);
  const clearNativeDrag = useCallback(() => {
    const drag = nativeDrag.current;
    nativeDrag.current = null;
    delete document.body.dataset.tabDragging;
    if (!dragSourceMounted.current) return;
    setDragging(false);
    if (!drag) return;
    suppressClick.current = true;
    window.setTimeout(() => {
      suppressClick.current = false;
    }, 0);
  }, []);
  useEffect(() => {
    dragSourceMounted.current = true;
    return () => {
      dragSourceMounted.current = false;
      if (nativeDrag.current) finishPaneDrag();
      nativeDrag.current = null;
      delete document.body.dataset.tabDragging;
    };
  }, []);
  const draggable = !editing && !confirmingDelete && !deleting;
  return (
    // biome-ignore lint/a11y/noStaticElementInteractions: draggable row container; its keyboard-operable controls are the nested buttons
    // biome-ignore lint/a11y/useKeyWithClickEvents: the row click is a pointer shortcut; the title button inside is the keyboard path
    <div
      className={`session-row ${active ? 'selected' : ''} ${working ? 'working' : ''} ${editing ? 'editing' : ''} ${confirmingDelete ? 'confirming-delete' : ''}`}
      data-session-id={session.id}
      data-drag-handle={draggable ? '' : undefined}
      data-dragging={dragging ? 'true' : undefined}
      data-drop-line={reorder ? 'row' : undefined}
      data-reordering={reorder?.['data-reordering'] ?? (dragging ? 'true' : undefined)}
      data-drop-position={reorder?.['data-drop-position']}
      onKeyDownCapture={reorder?.onKeyDownCapture}
      onDragOver={reorder?.onDragOver}
      onDrop={reorder?.onDrop}
      aria-current={active ? 'page' : undefined}
      aria-grabbed={dragging ? 'true' : undefined}
      draggable={draggable}
      {...rowGrip(session.id, draggable)}
      {...openHandlers}
      onDragStart={(event) => {
        if ((event.target as Element | null)?.closest?.('.session-row-actions, .session-title-input')) {
          event.preventDefault();
          return;
        }
        reorder?.onDragStart?.(event);
        const drag: PaneDragSession = {
          kind: 'session',
          key: `session:${session.id}`,
          title: label,
          selection: dragSelection,
        };
        beginPaneDrag(event.nativeEvent, drag, event.currentTarget, clearNativeDrag);
        nativeDrag.current = drag;
        setDragging(true);
        document.body.dataset.tabDragging = '1';
      }}
      onDragEnd={() => {
        finalizeOpen();
        reorder?.onDragEnd?.();
        finishPaneDrag();
      }}
      onClick={activateFromClick}
      onContextMenu={(event) => {
        finalizeOpen();
        if (!onOpenMenu || editing || deleting) return;
        event.preventDefault();
        onOpenMenu(session, pointerMenuPoint(event), label);
      }}
      onDoubleClick={(event) => {
        if (
          editing ||
          confirmingDelete ||
          deleting ||
          (event.target as Element | null)?.closest?.('.session-row-actions, .session-title-input')
        )
          return;
        event.preventDefault();
        event.stopPropagation();
        onStartRename(session);
      }}
    >
      <input
        ref={titleInput}
        className="session-title-input"
        value={titleDraft}
        maxLength={160}
        disabled={!editing}
        tabIndex={editing ? undefined : -1}
        aria-hidden={editing ? undefined : true}
        aria-label={t('Rename {{name}}', { name: label })}
        aria-invalid={titleInvalid || undefined}
        onInput={(event) => onTitleDraftChange(event.currentTarget.value)}
        onClick={(event) => {
          finalizeOpen();
          event.stopPropagation();
        }}
        onDoubleClick={(event) => event.stopPropagation()}
        onKeyDown={(event) => {
          event.stopPropagation();
          if (event.key === 'Enter' && !event.nativeEvent.isComposing) {
            event.preventDefault();
            onCommitRename(session);
          } else if (event.key === 'Escape') {
            event.preventDefault();
            onCancelRename();
          }
        }}
        onBlur={() => {
          if (editing) onCommitRename(session, true);
        }}
      />
      <button
        type="button"
        className="session-row-main"
        inert={editing ? true : undefined}
        aria-hidden={editing ? true : undefined}
        aria-haspopup={onOpenMenu ? 'menu' : undefined}
        aria-keyshortcuts={reorder?.['aria-keyshortcuts']}
        onKeyDown={(event) => {
          if (event.key === 'F2' && !confirmingDelete && !deleting) {
            event.preventDefault();
            onStartRename(session);
            return;
          }
          if (!onOpenMenu || !isContextMenuKey(event)) return;
          event.preventDefault();
          onOpenMenu(session, elementMenuPoint(event.currentTarget), label);
        }}
      >
        {/* The 16px leading slot: every row's name starts on one line. */}
        <span className="session-row-slot" aria-hidden="true">
          {leadingSlotIcon(forkKind, deletedBot)}
        </span>
        <span className="session-row-copy">
          <b ref={titleRef} data-overflow={overflowing || undefined}>
            {label}
          </b>{' '}
        </span>
        {forkKind === 'root' && (
          // A span, not a button: it sits inside the row's button and the
          // click must not open the session.
          // biome-ignore lint/a11y/useSemanticElements: a nested <button> inside the row's button is invalid HTML.
          <span
            role="button"
            tabIndex={0}
            className="session-row-fork-toggle"
            aria-expanded={forkExpanded === true}
            aria-label={
              forkExpanded
                ? t('Collapse forks of {{name}}', { name: label })
                : t('Expand forks of {{name}}', { name: label })
            }
            onClick={toggleFork}
            onKeyDown={(event) => {
              if (event.key === 'Enter' || event.key === ' ') toggleFork(event);
            }}
          >
            {forkExpanded ? (
              <ChevronDown size={12} aria-hidden="true" />
            ) : (
              <ChevronRight size={12} aria-hidden="true" />
            )}
          </span>
        )}
        <NotificationMuteMark target={{ kind: 'session', id: session.id }} />
        <span className="session-row-status" data-working={working || undefined}>
          <SessionRowStatusIcon status={attention} name={label} />
        </span>
        {attention === 'unread' && <SessionRowUnreadDot name={label} />}
      </button>
      <SessionRowActions
        session={session}
        label={label}
        editing={editing}
        confirmingDelete={confirmingDelete}
        deleting={deleting}
        finalizeOpen={finalizeOpen}
        onStartDelete={onStartDelete}
        onCancelDelete={onCancelDelete}
        onConfirmDelete={onConfirmDelete}
        onArchiveSession={onArchiveSession}
        onFavoriteSession={onFavoriteSession}
      />
    </div>
  );
});
