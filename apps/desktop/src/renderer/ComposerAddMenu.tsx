import * as React from 'react';
import { useEffect, useId, useRef, useState, type RefObject } from 'react';
import { ComposerPalette } from './ComposerPalette';
import { CapabilityIcon } from './CapabilityIcon';
import { ErrorNotice } from './ErrorNotice';
import { MxIcon } from './MxIcon';
import { t } from './i18n';
import { useMobileBack } from './mobile-back';
import { closeOnFramePress } from './menu-dismiss';
import { usePhoneSheet } from './phone-sheet';
import { useSurfaceActive } from './surface-activity';
import { skillTitle, type ComposerSkill } from './composer-skill';
import { cachedSkillCatalog, refreshSkillCatalog } from './composer-skill-mentions';
import { wrappedNavigationIndex } from './list-navigation';
import { ClipboardPaste, UserPlus } from 'lucide-react';
import { RoomMemberFace, type RoomMemberLabel } from './agent-room-parts';
import { emptyStateHost } from './empty-state-host';
import { pasteClipboardImage, useClipboardImage } from './native-image-paste';
import './desktop/composer-add-menu.css';

// Roving focus over the enabled menu items, wrapping at both ends.
function moveComposerAddMenuFocus(
  event: React.KeyboardEvent<HTMLDivElement>,
  panel: RefObject<HTMLDivElement | null>
): void {
  if (!['ArrowDown', 'ArrowUp', 'Home', 'End'].includes(event.key)) return;
  const buttons = [...(panel.current?.querySelectorAll<HTMLButtonElement>('[role="menuitem"]:not(:disabled)') || [])];
  if (!buttons.length) return;
  event.preventDefault();
  const current = buttons.indexOf(document.activeElement as HTMLButtonElement);
  const next = wrappedNavigationIndex(event.key, current, buttons.length, event.key === 'ArrowDown' ? 1 : -1);
  buttons[next]?.focus();
}

// While the menu is open it owns focus: the first entry takes it, a pointer
// outside collapses the menu, and Escape returns focus to the trigger.
function useComposerAddMenuDismiss({
  open,
  panel,
  trigger,
  close,
  setOpen,
}: {
  open: boolean;
  panel: RefObject<HTMLDivElement | null>;
  trigger: RefObject<HTMLButtonElement | null>;
  close(): void;
  setOpen(open: boolean): void;
}): void {
  // Off screen (retained or parked conversation) the menu takes no press or
  // Escape: they belong to the shown conversation.
  const surfaceActive = useSurfaceActive();
  // biome-ignore lint/correctness/useExhaustiveDependencies: must run only when open changes; re-running on callback identity would refocus the first menu item
  useEffect(() => {
    if (!open || !surfaceActive) return;
    panel.current?.querySelector<HTMLElement>('[role="menuitem"]')?.focus();
    const pointer = (event: PointerEvent) => {
      if (
        event.target instanceof Node &&
        !panel.current?.contains(event.target) &&
        !trigger.current?.contains(event.target)
      )
        setOpen(false);
    };
    const key = (event: KeyboardEvent) => {
      if (event.key === 'Escape') {
        event.preventDefault();
        event.stopPropagation();
        close();
      }
    };
    document.addEventListener('pointerdown', pointer, true);
    document.addEventListener('keydown', key, true);
    const stopFrames = closeOnFramePress(() => setOpen(false));
    return () => {
      document.removeEventListener('pointerdown', pointer, true);
      document.removeEventListener('keydown', key, true);
      stopFrames();
    };
  }, [open, surfaceActive]);
}

function useComposerAddMenuSkills(open: boolean, session: string, project: string) {
  const [skills, setSkills] = useState<ComposerSkill[]>(() => cachedSkillCatalog(session, project)?.selectable || []);
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState('');
  useEffect(() => {
    if (!open) return;
    let cancelled = false;
    const cached = cachedSkillCatalog(session, project);
    setSkills(cached?.selectable || []);
    setLoading(!cached);
    setError('');
    void refreshSkillCatalog(session, project)
      .then((next) => {
        if (!cancelled) setSkills(next.selectable);
      })
      .catch((reason: unknown) => {
        if (!cancelled) setError(reason instanceof Error ? reason.message : String(reason));
      })
      .finally(() => {
        if (!cancelled) setLoading(false);
      });
    return () => {
      cancelled = true;
    };
  }, [open, session, project]);
  return { skills, loading, error };
}

function renderComposerSkillEntry(skill: ComposerSkill, dismiss: () => void, onSkill: (name: string) => void) {
  return (
    <button
      type="button"
      role="menuitem"
      key={skill.name}
      onClick={() => {
        dismiss();
        onSkill(skill.name);
      }}
    >
      <CapabilityIcon name={skill.name} />
      <span>
        <b>{skillTitle(skill.name)}</b>
        <small>{skill.description}</small>
      </span>
    </button>
  );
}

// `close` returns focus to the trigger; `dismiss` only collapses the menu,
// because the entries that hand work to the composer move focus themselves.
function renderComposerAddMenuPanel({
  anchor,
  panel,
  id,
  skills,
  loading,
  error,
  goalDisabled,
  close,
  dismiss,
  onAttach,
  onSkill,
  onGoal,
  onMore,
  room,
  simple,
  clipboardImage,
  sheet,
}: {
  /** Agent mode: attachments (and, in a room, "Call an agent") only. */
  simple: boolean;
  /** The phone's clipboard holds an image. */
  clipboardImage: boolean;
  /** A phone's bottom sheet (ComposerPalette `sheet`). */
  sheet: boolean;
  anchor: RefObject<HTMLElement | null>;
  panel: RefObject<HTMLDivElement | null>;
  id: string;
  skills: ComposerSkill[];
  loading: boolean;
  error: string;
  goalDisabled: boolean;
  close(): void;
  dismiss(): void;
  onAttach(): void;
  onSkill(name: string): void;
  onGoal(command: string): Promise<boolean>;
  onMore(): void;
  /** In a group room: "Call an agent", which unfolds the members. */
  room: { members: RoomMemberLabel[]; open: boolean; setOpen(open: boolean): void; onAsk(id: string): void } | null;
}) {
  return (
    <ComposerPalette
      anchor={anchor}
      panel={panel}
      id={id}
      label={t('Add to message')}
      role="menu"
      className="composer-add-menu"
      sheet={sheet}
    >
      {/* biome-ignore lint/a11y/noStaticElementInteractions: the menu panel wrapper only routes arrow-key focus between its menuitems */}
      <div onKeyDown={(event) => moveComposerAddMenuFocus(event, panel)}>
        {/* A group room's files go to the members its message reaches (agent-rooms.ts). */}
        <button
          type="button"
          role="menuitem"
          onClick={() => {
            close();
            onAttach();
          }}
        >
          <CapabilityIcon name="attach-files" />
          <span>{t('Attach files')}</span>
        </button>
        {clipboardImage && (
          <button
            type="button"
            role="menuitem"
            onClick={() => {
              close();
              pasteClipboardImage();
            }}
          >
            <ClipboardPaste size={16} aria-hidden="true" />
            <span>{t('Paste image from clipboard')}</span>
          </button>
        )}
        {room && (
          <button type="button" role="menuitem" aria-expanded={room.open} onClick={() => room.setOpen(!room.open)}>
            <UserPlus size={16} aria-hidden="true" />
            <span>
              <b>{t('Call a bot')}</b>
              <small>{t('Ask only one member of this room')}</small>
            </span>
          </button>
        )}
        {room?.open &&
          room.members.map((member) => (
            <button
              type="button"
              role="menuitem"
              key={member.id}
              className="agent-room-ask-option"
              onClick={() => {
                dismiss();
                room.onAsk(member.id);
              }}
            >
              <RoomMemberFace member={member} />
              <span>{member.name}</span>
            </button>
          ))}
        {!simple && (
          <>
            <button
              type="button"
              role="menuitem"
              disabled={goalDisabled}
              onClick={() => {
                dismiss();
                void onGoal('/goal');
              }}
            >
              <CapabilityIcon name="goal" />
              <span>
                <b>{t('Set a goal')}</b>
                <small>{t('Track work that runs past this turn.')}</small>
              </span>
            </button>
            <div className="composer-add-heading">{t('Skills')}</div>
            {loading && (
              <p className="mx-empty-state" ref={emptyStateHost} role="status">
                {t('Loading skills…')}
              </p>
            )}
            {!loading && !skills.length && !error && (
              <p className="mx-empty-state" ref={emptyStateHost}>
                {t('No enabled skills.')}
              </p>
            )}
            {skills.map((skill) => renderComposerSkillEntry(skill, dismiss, onSkill))}
            {/* biome-ignore lint/a11y/useSemanticElements: the divider element must stay a div to keep DOM and styling */}
            <div className="composer-add-divider" role="separator" />
            <button
              type="button"
              role="menuitem"
              onClick={() => {
                close();
                onMore();
              }}
            >
              <CapabilityIcon name="setup" />
              <span>{t('Manage skills, plugins and MCP')}</span>
            </button>
          </>
        )}
      </div>
      {error && <ErrorNotice error={error} className="composer-add-error" />}
    </ComposerPalette>
  );
}

export const ComposerAddMenu = React.memo(function ComposerAddMenu({
  anchor,
  disabled,
  goalDisabled,
  sessionId,
  projectPath,
  openRequest = 0,
  roomMembers = null,
  onAskMember,
  onAttach,
  onSkill,
  onGoal,
  onMore,
  simple = false,
}: {
  /** Agent mode: attachments (and, in a room, "Call an agent") only. */
  simple?: boolean;
  anchor: RefObject<HTMLElement | null>;
  disabled: boolean;
  goalDisabled: boolean;
  sessionId?: string | null;
  /** Without a session (a new-task draft): the Project whose skills apply. */
  projectPath?: string | null;
  /** Each change opens the menu (/skills); the value at mount is already handled. */
  openRequest?: number;
  /** A group room's members ("Call an agent"); null outside rooms. */
  roomMembers?: RoomMemberLabel[] | null;
  onAskMember?(agentId: string): void;
  onAttach(): void;
  onSkill(name: string): void;
  onGoal(command: string): Promise<boolean>;
  onMore(): void;
}) {
  const [open, setOpen] = useState(false);
  const [askOpen, setAskOpen] = useState(false);
  useEffect(() => {
    if (!open) setAskOpen(false);
  }, [open]);
  const session = sessionId || '';
  const project = session ? '' : projectPath || '';
  const { skills, loading, error } = useComposerAddMenuSkills(open, session, project);
  const clipboardImage = useClipboardImage(open);
  const panel = useRef<HTMLDivElement>(null);
  const trigger = useRef<HTMLButtonElement>(null);
  const id = useId();
  const close = () => {
    setOpen(false);
    trigger.current?.focus();
  };
  useMobileBack(open, () => setOpen(false));
  const sheet = usePhoneSheet(open, () => setOpen(false));
  useComposerAddMenuDismiss({ open, panel, trigger, close, setOpen });
  useEffect(() => {
    if (disabled) setOpen(false);
  }, [disabled]);
  const handledOpenRequest = useRef(openRequest);
  useEffect(() => {
    if (openRequest === handledOpenRequest.current) return;
    handledOpenRequest.current = openRequest;
    if (!disabled) setOpen(true);
  }, [openRequest, disabled]);
  return (
    <React.Fragment>
      <button
        ref={trigger}
        type="button"
        className="composer-tool"
        disabled={disabled}
        aria-label={t('Add to message')}
        data-tooltip={t('Add to message')}
        data-tooltip-side="top"
        aria-haspopup="menu"
        aria-expanded={open}
        aria-controls={open ? id : undefined}
        onClick={() => setOpen((value) => !value)}
      >
        <MxIcon name="plus" size={16} />
      </button>
      {open &&
        renderComposerAddMenuPanel({
          anchor,
          panel,
          id,
          skills,
          loading,
          error,
          goalDisabled,
          close,
          dismiss: () => setOpen(false),
          onAttach,
          onSkill,
          onGoal,
          onMore,
          simple,
          clipboardImage,
          sheet,
          room:
            roomMembers && onAskMember
              ? { members: roomMembers, open: askOpen, setOpen: setAskOpen, onAsk: onAskMember }
              : null,
        })}
    </React.Fragment>
  );
});
