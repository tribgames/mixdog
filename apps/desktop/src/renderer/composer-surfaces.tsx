// Presentational pieces of the composer: the three palettes, attachment
// chips and the mic/send discs. State stays in the
// composer hooks; these only paint what they are handed.
import { ArrowUp, Mic, X } from 'lucide-react';
import React, { type CSSProperties, type RefObject, useEffect, useLayoutEffect, useRef, useState } from 'react';
import { composerAttachmentSource } from './attachment-menu';
import { AttachmentCard, composerCardKind, composerCardMeta } from './attachment-card';
import { useAttachmentContextMenu, type AttachmentOpenFile } from './attachment-context-menu';
import { CapabilityIcon } from './CapabilityIcon';
import type { FileMatch } from '../shared/file-match';
import type { MentionItem } from './composer-mention-rows';
import type { SkillMentionResult } from './composer-skill-mentions';
import { readParkedPayload } from './composer-draft';
import { attachmentUnread, type ComposerAttachment } from './composer-support';
import { ComposerPalette } from './ComposerPalette';
import { t } from './i18n';
import { attachmentSummary, textWithoutAttachmentTokens } from './message-attachment-summary';
import { MxIcon } from './MxIcon';
import { ProgressSpinner } from './ProgressSpinner';
import { TOUCH_LONG_PRESS_MS, TOUCH_SLOP_PX } from './remote-touch-gestures';
import { isContextMenuKey, ScmContextMenu, type ScmContextMenuState } from './ScmContextMenu';
import { type desktopComposerSlashCommands, desktopSlashCommandDescription } from './slash-commands';
import { announceStatus } from './status-announcer';
import { useSurfaceInteractive } from './surface-activity';
import { holdFieldFocusOnPress } from './surface-input-focus';
import { oneLine } from './text-format';
import type { DictationState } from './use-composer-dictation';
import { emptyStateHost } from './empty-state-host';

type Anchor = RefObject<HTMLFormElement | null>;
type Panel = RefObject<HTMLDivElement | null>;

export function composerPlaceholder({
  hasConversation,
  fallback,
}: {
  hasConversation: boolean;
  fallback: string;
}): string {
  if (hasConversation) return '';
  return t(fallback);
}

/** A message's first non-empty line. */
function firstLinePreview(text: string): string {
  return (
    text
      .split(/\r?\n/)
      .map((line) => line.trim())
      .find(Boolean) || '[Attachment]'
  );
}

function preventFocusSteal(event: React.MouseEvent) {
  event.preventDefault();
}

export function MessageSelectorPalette({
  anchor,
  panel,
  messages,
  index,
  setIndex,
  onSelect,
}: {
  anchor: Anchor;
  panel: Panel;
  messages: Array<{ id: string; text: string }>;
  index: number;
  setIndex: (index: number) => void;
  onSelect: (id: string) => void;
}) {
  return (
    <ComposerPalette
      anchor={anchor}
      panel={panel}
      id="composer-message-selector"
      className="message-selector"
      label={t('Previous messages')}
    >
      <header>
        <span>{t('Jump back to a message')}</span>
      </header>
      {messages.map((message, rowIndex) => (
        <button
          type="button"
          role="option"
          aria-selected={rowIndex === index}
          key={message.id}
          id={`composer-message-option-${rowIndex}`}
          title={message.text}
          onMouseDown={preventFocusSteal}
          onMouseEnter={() => setIndex(rowIndex)}
          onClick={() => onSelect(message.id)}
        >
          {attachmentSummary(message.text) && (
            <small className="message-applied-skill">{attachmentSummary(message.text)}</small>
          )}
          <span>{oneLine(firstLinePreview(textWithoutAttachmentTokens(message.text)), 90)}</span>
        </button>
      ))}
    </ComposerPalette>
  );
}

export function SlashPalette({
  anchor,
  panel,
  commands,
  index,
  setIndex,
  onSelect,
}: {
  anchor: Anchor;
  panel: Panel;
  commands: ReturnType<typeof desktopComposerSlashCommands>;
  index: number;
  setIndex: (index: number) => void;
  onSelect: (usage: string) => void;
}) {
  return (
    <ComposerPalette anchor={anchor} panel={panel} id="composer-slash-palette" label={t('Slash commands')}>
      <header>
        <span>{t('Commands')}</span>
      </header>
      {commands.map((command, rowIndex) => (
        <button
          type="button"
          role="option"
          aria-selected={rowIndex === index}
          key={command.name}
          id={`composer-slash-option-${rowIndex}`}
          onMouseDown={preventFocusSteal}
          onMouseEnter={() => setIndex(rowIndex)}
          onClick={() => onSelect(command.usage)}
        >
          <code>{command.usage}</code>
          <span>{desktopSlashCommandDescription(command)}</span>
        </button>
      ))}
    </ComposerPalette>
  );
}

function splitMentionPath(path: string): { directory: string; filename: string } {
  // Folder rows end in `/`; the folder's own name is the bold part.
  const separator = path.lastIndexOf('/', path.length - 2);
  if (separator < 0) return { directory: '', filename: path };
  return { directory: path.slice(0, separator + 1), filename: path.slice(separator + 1) };
}

/** `text` is `path.slice(offset, offset + text.length)`; the part inside the
 *  matched range is drawn in accent ink. */
function highlightedPathText(text: string, offset: number, match: FileMatch | null): React.ReactNode {
  const start = match ? Math.max(match.start - offset, 0) : 0;
  const end = match ? Math.min(match.end - offset, text.length) : 0;
  if (end <= start) return text;
  return (
    <>
      {text.slice(0, start)}
      <b>{text.slice(start, end)}</b>
      {text.slice(end)}
    </>
  );
}

export function MentionPalette({
  anchor,
  panel,
  items,
  loading,
  index,
  setIndex,
  onSelect,
}: {
  anchor: Anchor;
  panel: Panel;
  /** Recent rows first, then project search results. */
  items: MentionItem[];
  loading: boolean;
  index: number;
  setIndex: (index: number) => void;
  onSelect: (path: string) => void;
}) {
  // Recent rows come first; without any, the list keeps its single "Files" group.
  const recentCount = items.filter((item) => item.group === 'recent').length;
  return (
    <ComposerPalette
      anchor={anchor}
      panel={panel}
      id="composer-mention-palette"
      className="mention-palette"
      label={t('Project files')}
    >
      <header>
        <MxIcon name={recentCount ? 'clock' : 'open-file'} size={14} />
        <span>{recentCount ? t('Recent work') : t('Files')}</span>
      </header>
      {items.map((item, rowIndex) => {
        const { path } = item;
        const { directory, filename } = splitMentionPath(path);
        return (
          <React.Fragment key={path}>
            {recentCount > 0 && rowIndex === recentCount && (
              <header>
                <MxIcon name="folder" size={14} />
                <span>{t('Project')}</span>
              </header>
            )}
            <button
              type="button"
              role="option"
              aria-selected={rowIndex === index}
              className={item.source ? 'mention-recent' : undefined}
              id={`composer-mention-option-${rowIndex}`}
              title={path}
              onMouseDown={preventFocusSteal}
              onMouseEnter={() => setIndex(rowIndex)}
              onClick={() => onSelect(path)}
            >
              <MxIcon name={path.endsWith('/') ? 'folder' : 'open-file'} size={14} />
              <span className="mention-path">
                <span>{highlightedPathText(directory, 0, item.match)}</span>
                <strong>{highlightedPathText(filename, directory.length, item.match)}</strong>
              </span>
              {item.source && (
                <small className="mention-chip">{item.source === 'changed' ? t('Changed') : t('Mentioned')}</small>
              )}
            </button>
          </React.Fragment>
        );
      })}
      {items.length === 0 && (
        <p className="mx-empty-state" ref={emptyStateHost} role="status">
          {loading ? t('Searching project files…') : t('No matching files.')}
        </p>
      )}
    </ComposerPalette>
  );
}

/** `$` palette, built like the `@` file palette: the user's enabled custom
 *  skills. Built-ins are recognised when typed in full but not listed. */
export function SkillMentionPalette({
  anchor,
  panel,
  results,
  available,
  query,
  index,
  setIndex,
  onSelect,
  onOpenSkillSettings,
}: {
  anchor: Anchor;
  panel: Panel;
  results: SkillMentionResult[];
  /** Whether the user has any enabled custom skill at all. */
  available: boolean;
  query: string;
  index: number;
  setIndex: (index: number) => void;
  onSelect: (name: string) => void;
  /** Settings › Skills, the same destination as the + menu's manage entry. */
  onOpenSkillSettings: () => void;
}) {
  return (
    <ComposerPalette
      anchor={anchor}
      panel={panel}
      id="composer-skill-mention-palette"
      className="mention-palette skill-mention-palette"
      label={t('Skills')}
    >
      <header>
        <CapabilityIcon name="skill" size={14} />
        <span>{t('Skills')}</span>
      </header>
      {results.map(({ skill, start }, rowIndex) => (
        <button
          type="button"
          role="option"
          aria-selected={rowIndex === index}
          key={skill.name}
          id={`composer-skill-mention-option-${rowIndex}`}
          title={skill.description ? `$${skill.name} — ${skill.description}` : `$${skill.name}`}
          onMouseDown={preventFocusSteal}
          onMouseEnter={() => setIndex(rowIndex)}
          onClick={() => onSelect(skill.name)}
        >
          <CapabilityIcon name={skill.name} size={14} />
          <span className="skill-mention-name">
            <span className="skill-mention-sigil">$</span>
            {skill.name.slice(0, start)}
            {query ? <b>{skill.name.slice(start, start + query.length)}</b> : null}
            {skill.name.slice(start + query.length)}
          </span>
          <span className="skill-mention-description">{skill.description}</span>
        </button>
      ))}
      {results.length === 0 && available && (
        <p className="mx-empty-state" ref={emptyStateHost} role="status">
          {t('No matching skills.')}
        </p>
      )}
      {!available && (
        <p className="mx-empty-state" ref={emptyStateHost} role="status">
          {/* One line: the settings link reads inline after the note. */}
          <span>
            {t('No skills are on.')}{' '}
            <button
              type="button"
              className="skill-mention-settings"
              onMouseDown={preventFocusSteal}
              onClick={onOpenSkillSettings}
            >
              {t('Open skill settings')}
            </button>
          </span>
        </p>
      )}
    </ComposerPalette>
  );
}

export function AttachmentChips({
  attachments,
  locked,
  onRemove,
  onEdit,
  onError,
  onOpenFile,
}: {
  /** Same editor-pane opener the transcript's file links use. */
  onOpenFile?: AttachmentOpenFile;
  attachments: ComposerAttachment[];
  /** The draft is locked: its chips open, and none goes. */
  locked: boolean;
  onRemove: (attachment: ComposerAttachment) => void;
  /** Opens the editor for a folded paste chip. */
  onEdit: (attachment: ComposerAttachment) => void;
  onError: (message: string) => void;
}) {
  const { menuProps, menuElement, pressed } = useAttachmentContextMenu(onOpenFile);
  return (
    // biome-ignore lint/a11y/useAriaPropsSupportedByRole: the chip list container keeps its tag; the label names the attachments
    <div className="composer-attachments" aria-label={t('Attachments')}>
      {menuElement}
      {attachments.map((attachment) => {
        const editable = attachment.kind === 'text' && attachment.source === 'paste';
        const image = attachment.kind === 'image';
        // A paste is edited by a press, and one that is lost has nothing to open.
        const opens = !editable && !attachment.parked?.lost;
        // A chip whose payload is still being read back draws the card it drew before; what needs its bytes reads them.
        const preview = attachment.parked?.preview;
        const unread = attachmentUnread(attachment);
        const readBack = async (): Promise<ComposerAttachment> =>
          unread && attachment.parked
            ? { ...attachment, data: await readParkedPayload(attachment.parked.id) }
            : attachment;
        const readFailed = () =>
          onError(t('{{name}} could not be read back. Remove it and attach it again.', { name: attachment.name }));
        let imageUrl: string | undefined;
        if (image) imageUrl = unread ? preview?.imageUrl : `data:${attachment.mimeType};base64,${attachment.data}`;
        const open = (event: React.MouseEvent<HTMLElement>) => {
          onError('');
          const openSource = pressed(event);
          if (!unread) openSource(composerAttachmentSource(attachment));
          else readBack().then((held) => openSource(composerAttachmentSource(held)), readFailed);
        };
        return (
          <AttachmentCard
            key={attachment.id}
            kind={composerCardKind(attachment)}
            name={attachment.name}
            mimeType={attachment.mimeType}
            imageUrl={imageUrl}
            imageDraggable={unread ? false : undefined}
            content={image || unread ? undefined : attachment.data}
            code={unread ? preview?.code : undefined}
            minimap={unread ? preview?.minimap : undefined}
            pageUrl={preview?.pageUrl}
            contentDigest={
              !unread && attachment.contentDigest?.of === attachment.data ? attachment.contentDigest.sha256 : undefined
            }
            meta={unread ? preview?.meta : composerCardMeta(attachment)}
            problem={attachment.parked?.lost ? t('Could not be read') : undefined}
            menu={
              unread
                ? menuProps(composerAttachmentSource({ ...attachment, data: ' ' }), {
                    load: () => readBack().then(composerAttachmentSource),
                    opens,
                  })
                : menuProps(composerAttachmentSource(attachment), { opens })
            }
            onOpen={opens ? open : undefined}
            onEdit={editable ? () => onEdit(attachment) : undefined}
            onRemove={() => onRemove(attachment)}
            removeDisabled={locked}
          />
        );
      })}
    </div>
  );
}

// The mic disc alone carries the take: its glyph is the state, its frame never
// changes, so nothing in or above the composer moves while dictating.
export function DictationButton({
  state,
  error,
  disabled,
  onToggle,
  onTouchDown,
  onTouchCancel,
}: {
  state: DictationState;
  /** Why the last take failed; shown until the next one starts. */
  error: string;
  disabled: boolean;
  onToggle: () => void;
  /** A finger landed on the disc: `onToggle` follows if it proves a tap, `onTouchCancel` if the browser takes it over. */
  onTouchDown: () => void;
  onTouchCancel: () => void;
}) {
  const live = state === 'recording' || state === 'preparing';
  const failed = state === 'idle' && Boolean(error);
  let tooltip = failed ? error : t('Dictate');
  if (state === 'recording') tooltip = `${t('Stop and transcribe · Enter')} · ${t('Discard · Esc')}`;
  else if (state === 'preparing') tooltip = t('Starting microphone…');
  else if (state === 'transcribing') tooltip = t('Transcribing…');
  const failedName = t('{{label}} failed', { label: t('Voice transcription') });
  let label = t('Dictate with voice');
  if (live) label = t('Stop dictation');
  else if (state === 'transcribing') label = t('Transcribing…');
  else if (failed) label = `${failedName} · ${label}`;
  // The disc carries no live region of its own: a take starting, recording or transcribing is said once from the
  // window's status region, wherever focus is. A failure is said, with its reason, by the error notice alone.
  let announcement = '';
  if (state === 'preparing') announcement = t('Starting microphone…');
  else if (state === 'recording') announcement = t('Recording…');
  else if (state === 'transcribing') announcement = t('Transcribing…');
  const announced = useRef(announcement);
  useEffect(() => {
    if (announced.current === announcement) return;
    announced.current = announcement;
    if (announcement) announceStatus(announcement);
  }, [announcement]);
  let glyph = <Mic size={16} />;
  if (state === 'transcribing') glyph = <ProgressSpinner className="composer-mic-spinner" size={16} />;
  else if (state === 'recording') glyph = <MxIcon name="stop" size={16} />;
  let stateClass = state === 'idle' ? '' : ` is-${state}`;
  if (failed) stateClass = ' is-error';
  return (
    <button
      type="button"
      className={`composer-tool composer-mic${stateClass}`}
      disabled={disabled}
      aria-label={label}
      aria-description={failed ? error : undefined}
      aria-pressed={live}
      data-tooltip={tooltip}
      data-tooltip-side="top"
      onPointerDown={(event) => {
        if (event.pointerType === 'touch' && event.isPrimary) onTouchDown();
      }}
      onPointerCancel={onTouchCancel}
      onClick={onToggle}
    >
      {glyph}
    </button>
  );
}

/** Shown only while a take runs: ends it with nothing inserted, an upload still transcribing included, so a take is
 *  left by touch as Esc leaves it by keyboard. */
export function DictationDiscard({ onDiscard }: { onDiscard: () => void }) {
  return (
    <button
      type="button"
      className="composer-tool composer-dictation-discard"
      aria-label={t('Discard recording')}
      data-tooltip={t('Discard · Esc')}
      data-tooltip-side="top"
      onClick={onDiscard}
    >
      <X size={16} aria-hidden="true" />
    </button>
  );
}

/** While "Run after this task" is offered, the disc's other ways: a long press that stays on the disc, a right-click,
 *  the menu key or Shift+F10 open the menu of the two ways to send (`openMenu`, null while the draft cannot be held);
 *  Ctrl+Enter on the disc sends that one message after the running turn at once (`sendLater`). A mouse's primary button
 *  or a pen is held for the product's long-press time here; a touch press is told by the long-press `contextmenu`
 *  (touch-gestures.ts, or the platform's) arriving while that touch is down on the disc. The physical release that
 *  ends a press a long press took never activates the disc, whatever it has become or was clicked for in between
 *  (Stop, once the draft left). */
function useSendWayPress(ways: { openMenu: (() => void) | null; sendLater: (() => void) | null }) {
  const press = useRef<{ id: number; touch: boolean; x: number; y: number; timer: number } | null>(null);
  const took = useRef(false);
  const latest = useRef(ways);
  latest.current = ways;
  const release = () => {
    if (press.current?.timer) window.clearTimeout(press.current.timer);
    press.current = null;
  };
  useEffect(
    () => () => {
      if (press.current?.timer) window.clearTimeout(press.current.timer);
    },
    []
  );
  const fire = () => {
    release();
    took.current = true;
    latest.current.openMenu?.();
  };
  const handlers = {
    onPointerDown: (event: React.PointerEvent<HTMLButtonElement>) => {
      took.current = false;
      release();
      if (!latest.current.openMenu || !event.isPrimary || event.button !== 0) return;
      const touch = event.pointerType === 'touch';
      press.current = { id: event.pointerId, touch, x: event.clientX, y: event.clientY, timer: 0 };
      if (!touch) press.current.timer = window.setTimeout(fire, TOUCH_LONG_PRESS_MS);
    },
    onPointerMove: (event: React.PointerEvent<HTMLButtonElement>) => {
      const held = press.current;
      if (held?.id === event.pointerId && Math.hypot(event.clientX - held.x, event.clientY - held.y) > TOUCH_SLOP_PX) {
        release();
      }
    },
    onPointerLeave: release,
    onPointerUp: release,
    onPointerCancel: release,
    onContextMenu: (event: React.MouseEvent<HTMLButtonElement>) => {
      const openMenu = latest.current.openMenu;
      if (!openMenu) return;
      event.preventDefault();
      if (press.current?.touch) fire();
      else openMenu();
    },
    onKeyDown: (event: React.KeyboardEvent<HTMLButtonElement>) => {
      const { openMenu, sendLater } = latest.current;
      if (openMenu && isContextMenuKey(event)) {
        event.preventDefault();
        openMenu();
        return;
      }
      if (!sendLater || event.key !== 'Enter' || !event.ctrlKey || event.shiftKey || event.altKey || event.metaKey) {
        return;
      }
      event.preventDefault();
      sendLater();
    },
  };
  /** A click with a pointer behind it (`detail` > 0) ends the press: the one a long press took is not an activation.
   *  A programmatic or keyboard click in between (`detail` 0) neither is taken nor ends the hold. */
  const takeClick = (event: React.MouseEvent<HTMLButtonElement>) => {
    if (event.detail === 0) return false;
    const taken = took.current;
    took.current = false;
    if (taken) event.preventDefault();
    return taken;
  };
  return { handlers, takeClick, shortcut: ways.sendLater ? 'Control+Enter' : undefined };
}

// The wave's envelope: one shared level, five bars, tallest in the middle so
// the glyph reads as a voice instead of a progress bar.
const DICTATION_BAR_GAINS = [0.42, 0.72, 1, 0.78, 0.5];

/** The send disc's glyph while a take records. It owns its animation frame and writes only a CSS variable, so a live
 *  level never re-renders the composer around it. */
function DictationWave({ levelRef }: { levelRef: RefObject<number> }) {
  const host = useRef<HTMLSpanElement>(null);
  useEffect(() => {
    let frame = window.requestAnimationFrame(function paint() {
      host.current?.style.setProperty('--mx-dictation-level', levelRef.current.toFixed(3));
      frame = window.requestAnimationFrame(paint);
    });
    return () => window.cancelAnimationFrame(frame);
  }, [levelRef]);
  return (
    <span className="send-wave" ref={host} aria-hidden="true">
      {DICTATION_BAR_GAINS.map((gain, index) => (
        // biome-ignore lint/suspicious/noArrayIndexKey: fixed wave bars are positional and never reorder
        <span key={index} style={{ '--mx-dictation-gain': gain } as CSSProperties} />
      ))}
    </span>
  );
}

export const SendButton = React.memo(function SendButton({
  stopOnly,
  voiceSend,
  submitting,
  transitioning,
  hasConversation,
  dictationState,
  sendable,
  laterOffered = false,
  menuOffered = true,
  onSendLater,
  field,
  onStop,
  onStopDictationAndSend,
  levelRef,
}: {
  stopOnly: boolean;
  /** A take records: the disc stops it and sends, and its arrow becomes a wave moving with `levelRef`'s level. */
  voiceSend: boolean;
  levelRef?: RefObject<number>;
  /** A turn runs and the draft can go after it: the disc sends into the turn; a long press, right-click, the menu key
   *  or Shift+F10 open the menu of both ways, and Ctrl+Enter sends this one message after the turn (`onSendLater`). */
  laterOffered?: boolean;
  /** The draft can be held for the turn's end; false for input the submission runs or refuses at once (a slash
   *  command), which then has no menu: a long press on it is an ordinary press. */
  menuOffered?: boolean;
  onSendLater?: () => void;
  /** The message field: where focus goes when the menu closes. */
  field?: RefObject<HTMLTextAreaElement | null>;
  submitting: boolean;
  transitioning: boolean;
  hasConversation: boolean;
  dictationState: DictationState;
  /** The draft or attachments hold something to send, or visualize pins or
   *  picks are queued. Derived by the composer so typing re-renders this
   *  button only when sendability flips. */
  sendable: boolean;
  onStop: () => void;
  onStopDictationAndSend: () => void;
}) {
  const later = laterOffered && onSendLater ? onSendLater : null;
  const offersMenu = Boolean(later) && menuOffered;
  // The menu portals to document.body, beyond the reach of the surface's `inert`: it opens, lives and acts only while
  // its conversation is the one the user works in, so no choice in it reaches a conversation left or handing over.
  const interactive = useSurfaceInteractive();
  const menuReachable = offersMenu && interactive;
  const reachable = useRef(menuReachable);
  useLayoutEffect(() => {
    reachable.current = menuReachable;
  });
  const button = useRef<HTMLButtonElement>(null);
  const [menu, setMenu] = useState<ScmContextMenuState | null>(null);
  useEffect(() => {
    if (!menuReachable) setMenu(null);
  }, [menuReachable]);
  const choose = (way: () => void) => () => {
    if (reachable.current) way();
  };
  const openMenu = () => {
    const rect = button.current?.getBoundingClientRect();
    setMenu({
      label: t('Send message'),
      x: rect?.right ?? 0,
      y: (rect?.bottom ?? 0) + 4,
      alignEnd: true,
      flipY: (rect?.top ?? 0) - 4,
      items: [
        // The disc's own activation: whatever a tap on it does now.
        { id: 'insert-now', label: t('Insert now'), onSelect: choose(() => button.current?.click()) },
        { id: 'run-after', label: t('Run after this task'), onSelect: choose(() => onSendLater?.()) },
      ],
    });
  };
  const {
    handlers: wayPress,
    takeClick,
    shortcut,
  } = useSendWayPress({ openMenu: menuReachable ? openMenu : null, sendLater: later });
  let action: (() => void) | undefined;
  if (stopOnly) action = onStop;
  else if (voiceSend) action = onStopDictationAndSend;
  const disabled = !stopOnly && !voiceSend && (!sendable || transitioning || dictationState !== 'idle');
  let label = t('Send message');
  if (stopOnly) label = t('Stop generation');
  else if (voiceSend) label = t('Stop dictation and send');
  else if (submitting) label = hasConversation ? t('Sending message') : t('Starting session');
  else if (later) label = t('Insert now');
  const laterHint = offersMenu
    ? t('Hold or press Shift+F10 for both ways to send · Ctrl+Enter runs after this task')
    : undefined;
  let tooltip = t('Send · Enter');
  if (stopOnly) tooltip = t('Stop');
  else if (voiceSend) tooltip = t('Stop and send');
  else if (laterHint) tooltip = `${t('Insert now · Enter')} · ${laterHint}`;
  else if (later) tooltip = t('Insert now · Enter');
  let glyph = <ArrowUp size={16} />;
  if (stopOnly) glyph = <MxIcon name="stop" size={16} />;
  else if (voiceSend && levelRef) glyph = <DictationWave levelRef={levelRef} />;
  else if (submitting) glyph = <ProgressSpinner className="composer-mic-spinner" size={16} />;
  return (
    <>
      <button
        ref={button}
        type={stopOnly || voiceSend ? 'button' : 'submit'}
        className={`send-button${stopOnly ? ' stop' : ''}`}
        onClick={(event) => {
          if (takeClick(event)) return;
          action?.();
        }}
        onMouseDown={holdFieldFocusOnPress}
        disabled={disabled}
        aria-label={label}
        aria-description={laterHint}
        aria-keyshortcuts={shortcut}
        aria-haspopup={offersMenu ? 'menu' : undefined}
        aria-expanded={offersMenu ? menuReachable && menu !== null : undefined}
        data-tooltip={tooltip}
        data-tooltip-side="top"
        // A touch that begins on the disc is its press or hold, never a drawer swipe (touch-gestures.ts).
        data-no-edge-swipe=""
        {...wayPress}
      >
        {glyph}
      </button>
      <ScmContextMenu
        state={menuReachable ? menu : null}
        onClose={() => setMenu(null)}
        anchorRef={button}
        returnFocusRef={field}
      />
    </>
  );
});
