// Presentational pieces of the composer: the three palettes, attachment
// chips and the mic/send discs. State stays in the
// composer hooks; these only paint what they are handed.
import { ArrowUp, Mic, X } from 'lucide-react';
import React, { type CSSProperties, type RefObject, useEffect, useRef } from 'react';
import { composerAttachmentSource } from './attachment-menu';
import { AttachmentCard, composerCardKind, composerCardMeta } from './attachment-card';
import { openAttachmentSource, useAttachmentContextMenu, type AttachmentOpenFile } from './attachment-context-menu';
import { CapabilityIcon } from './CapabilityIcon';
import type { FileMatch } from '../shared/file-match';
import type { MentionItem } from './composer-mention-rows';
import type { SkillMentionResult } from './composer-skill-mentions';
import type { ComposerAttachment } from './composer-support';
import { ComposerPalette } from './ComposerPalette';
import { t } from './i18n';
import { attachmentSummary, textWithoutAttachmentTokens } from './message-attachment-summary';
import { MxIcon } from './MxIcon';
import { ProgressSpinner } from './ProgressSpinner';
import { TOUCH_LONG_PRESS_MS, TOUCH_SLOP_PX } from './remote-touch-gestures';
import { type desktopComposerSlashCommands, desktopSlashCommandDescription } from './slash-commands';
import { announceStatus } from './status-announcer';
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
  onRemove,
  onEdit,
  onError,
  onOpenFile,
}: {
  /** Same editor-pane opener the transcript's file links use. */
  onOpenFile?: AttachmentOpenFile;
  attachments: ComposerAttachment[];
  onRemove: (attachment: ComposerAttachment) => void;
  /** Opens the editor for a folded paste chip. */
  onEdit: (attachment: ComposerAttachment) => void;
  onError: (message: string) => void;
}) {
  const { menuProps, menuElement } = useAttachmentContextMenu(onOpenFile);
  return (
    // biome-ignore lint/a11y/useAriaPropsSupportedByRole: the chip list container keeps its tag; the label names the attachments
    <div className="composer-attachments" aria-label={t('Attachments')}>
      {menuElement}
      {attachments.map((attachment) => {
        const editable = attachment.kind === 'text' && attachment.source === 'paste';
        const image = attachment.kind === 'image';
        return (
          <AttachmentCard
            key={attachment.id}
            kind={composerCardKind(attachment)}
            name={attachment.name}
            imageUrl={image ? `data:${attachment.mimeType};base64,${attachment.data}` : undefined}
            content={image ? undefined : attachment.data}
            contentDigest={
              attachment.contentDigest?.of === attachment.data ? attachment.contentDigest.sha256 : undefined
            }
            meta={composerCardMeta(attachment)}
            menu={menuProps(composerAttachmentSource(attachment))}
            onOpen={
              image
                ? () => {
                    onError('');
                    openAttachmentSource(composerAttachmentSource(attachment), onOpenFile);
                  }
                : undefined
            }
            onEdit={editable ? () => onEdit(attachment) : undefined}
            onRemove={() => onRemove(attachment)}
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
}: {
  state: DictationState;
  /** Why the last take failed; shown until the next one starts. */
  error: string;
  disabled: boolean;
  onToggle: () => void;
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

/** While "Run after this task" is offered, the disc's other way: a long press that stays on the disc, or Ctrl+Enter on
 *  it, sends that one message after the running turn. A mouse's primary button or a pen is held for the product's
 *  long-press time here; a touch press is told by the long-press `contextmenu` (touch-gestures.ts, or the platform's)
 *  arriving while that touch is down on the disc, so a right-click or the context key does nothing new. The pointer
 *  sequence a long press took never activates the disc, whatever it has become since (Stop, once the draft left). */
function useSendLaterPress(sendLater: (() => void) | null) {
  const press = useRef<{ id: number; touch: boolean; x: number; y: number; timer: number } | null>(null);
  const took = useRef(false);
  const latest = useRef(sendLater);
  latest.current = sendLater;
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
    latest.current?.();
  };
  const handlers = {
    onPointerDown: (event: React.PointerEvent<HTMLButtonElement>) => {
      took.current = false;
      release();
      if (!latest.current || !event.isPrimary || event.button !== 0) return;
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
      if (!press.current?.touch || !latest.current) return;
      event.preventDefault();
      fire();
    },
    onKeyDown: (event: React.KeyboardEvent<HTMLButtonElement>) => {
      if (event.key !== 'Enter' || !event.ctrlKey || event.shiftKey || event.altKey || event.metaKey) return;
      if (!latest.current) return;
      event.preventDefault();
      latest.current();
    },
  };
  /** The click that ends a press a long press took is not an activation. */
  const takeClick = (event: React.MouseEvent<HTMLButtonElement>) => {
    const taken = took.current && event.detail !== 0;
    took.current = false;
    if (taken) event.preventDefault();
    return taken;
  };
  return { handlers, takeClick, shortcut: sendLater ? 'Control+Enter' : undefined };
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
  onSendLater,
  onStop,
  onStopDictationAndSend,
  levelRef,
}: {
  stopOnly: boolean;
  /** A take records: the disc stops it and sends, and its arrow becomes a wave moving with `levelRef`'s level. */
  voiceSend: boolean;
  levelRef?: RefObject<number>;
  /** A turn runs and the draft can go after it: the disc sends into the turn, and a long press, its context action
   *  or Ctrl+Enter sends this one message after the turn (`onSendLater`). */
  laterOffered?: boolean;
  onSendLater?: () => void;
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
  const { handlers: laterPress, takeClick, shortcut } = useSendLaterPress(later);
  let action: (() => void) | undefined;
  if (stopOnly) action = onStop;
  else if (voiceSend) action = onStopDictationAndSend;
  const disabled = !stopOnly && !voiceSend && (!sendable || transitioning || dictationState !== 'idle');
  let label = t('Send message');
  if (stopOnly) label = t('Stop generation');
  else if (voiceSend) label = t('Stop dictation and send');
  else if (submitting) label = hasConversation ? t('Sending message') : t('Starting session');
  else if (later) label = t('Insert now');
  const laterHint = later ? t('Hold or press Ctrl+Enter to run after this task') : undefined;
  let tooltip = t('Send · Enter');
  if (stopOnly) tooltip = t('Stop');
  else if (voiceSend) tooltip = t('Stop and send');
  else if (later) tooltip = `${t('Insert now · Enter')} · ${laterHint}`;
  let glyph = <ArrowUp size={16} />;
  if (stopOnly) glyph = <MxIcon name="stop" size={16} />;
  else if (voiceSend && levelRef) glyph = <DictationWave levelRef={levelRef} />;
  else if (submitting) glyph = <ProgressSpinner className="composer-mic-spinner" size={16} />;
  return (
    <button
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
      data-tooltip={tooltip}
      data-tooltip-side="top"
      {...laterPress}
    >
      {glyph}
    </button>
  );
});
