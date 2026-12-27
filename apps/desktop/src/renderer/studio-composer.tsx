import { ArrowUp, Plus, X, Zap } from 'lucide-react';
import {
  type ChangeEvent,
  type ComponentProps,
  type Dispatch,
  type RefObject,
  type SetStateAction,
  useCallback,
  useEffect,
  useLayoutEffect,
  useRef,
  useState,
} from 'react';

import { t } from './i18n';
import { isMobileDeviceSurface, usePhoneSurfaceMarked } from './mobile-surface';
import { ComposerTray, EASED_BOX_STYLE, typedInput, useEasedHeight } from './ComposerTray';
import { zoneDraws } from './composer-surface-layout';
import { useComposerView } from './composer-zones';
import { isComposerNewlineChord } from './renderer-logic.mjs';
import { holdFieldFocusOnPress } from './surface-input-focus';
import type { StudioModelEntry, StudioOptionRow, StudioSliderRow } from './studio-route-menu-model';
import { StudioModelSelect } from './studio-model-select';
import { StudioDurationChip, StudioPriceCheck, StudioPriceSlot } from './studio-composer-popovers';
import { type StudioNotice, StudioNoticeLine } from './studio-composer-notice';
import type { StudioSlotTarget } from './studio-attachments';
import type { StudioReference } from './studio-media-types';
import { StudioBoardPicker } from './studio-board-components';
import type { StudioBoard } from './studio-boards';
import { fileInputKind, runStudioGenerate } from './studio-pane-generation';
import { studioReferenceName } from './studio-pane-support';
import {
  contentKeys,
  SlotCue,
  StudioKeptIndicator,
  type StudioKeptItem,
  type StudioSlotEntry,
  studioSlotTargets,
  type StudioWayChoice,
  StudioWayPicker,
  StudioWaySlots,
  useStudioSlotDrops,
} from './studio-reference-ways';
import { StudioDropNote, useStudioDrag } from './studio-attach-drag';
import { StudioInputIcon, StudioPicture } from './studio-input-icon';
import { StudioAttachMenu } from './studio-attach-menu';
import type { StudioRecentItem } from './studio-pane-references';
import { studioRoomSize } from './studio-request-options';
import {
  creditsLeftText,
  MEDIA_KINDS,
  type MediaKind,
  mediaKindLabel,
  type StudioClip,
  type StudioInput,
  type StudioRoom,
} from './studio-support';
import type { StudioPrice } from './studio-price';
import { StudioOptionSelect } from './studio-option-select';
import { ProgressSpinner } from './ProgressSpinner';
import { Segmented } from './ui/segments';
import { useComposerIme } from './use-composer-ime';

/** What one press spends on a lane that prices in credits; nothing on other lanes. `over`: more than one run
 *  may spend. `left`: what the account has, beside the price. */
function StudioPriceTag({ price, over, left = '' }: { price: StudioPrice; over: boolean; left?: string }) {
  if (!price.pending && price.credits === null && !price.error) return null;
  return (
    <StudioPriceSlot>
      <StudioPriceState price={price} over={over} left={left} />
    </StudioPriceSlot>
  );
}

function StudioPriceState({ price, over, left }: { price: StudioPrice; over: boolean; left: string }) {
  if (price.pending) {
    const text = t('Checking cost…');
    return (
      <span className="studio-price" role="status" aria-label={text} data-tooltip={text}>
        <ProgressSpinner size={12} aria-hidden="true" />
      </span>
    );
  }
  if (price.credits !== null) {
    const total = price.credits.toLocaleString();
    const text = price.cutout
      ? t('Up to {{credits}} credits + background removal', { credits: total })
      : t('Up to {{credits}} credits', { credits: total });
    return (
      <span
        className="studio-price"
        role="status"
        aria-label={left ? `${text} · ${t('Dreamina credits left')} ${left}` : text}
        data-tooltip={text}
        data-tone={over ? 'warning' : undefined}
      >
        <Zap size={14} aria-hidden="true" />
        {total}
        {price.cutout ? '+' : ''}
        {left && <span className="studio-price-left">/ {left}</span>}
      </span>
    );
  }
  return <StudioPriceCheck error={price.error} onRecheck={price.recheck} />;
}

/** The face of an attached file: a small tile on a PC and in the session panel, the session composer's attachment card
 *  on a phone. */
const REF_TILE = { list: 'studio-refs', item: 'studio-ref', open: 'studio-ref-open', remove: 'studio-ref-remove' };
const REF_CARD = {
  list: 'composer-attachments',
  item: 'attachment-card thumb',
  open: 'attachment-card-open',
  remove: 'attachment-card-remove',
};

export function StudioReferenceChips({
  references,
  clips = [],
  keptCount = 0,
  kept = [],
  onClearKept,
  onOpenReference,
  onSlotMove,
  onSlotRemove,
  slots,
}: {
  references: StudioReference[];
  /** Video and audio clips, after the pictures: a glyph and the clip's name. */
  clips?: StudioClip[];
  /** Held attachments the current room does not show. */
  keptCount?: number;
  kept?: StudioKeptItem[];
  onClearKept?: () => void;
  onOpenReference: (reference: StudioReference, index: number) => Promise<void>;
  onSlotMove: (from: StudioSlotTarget, to: StudioSlotTarget, position?: 'before' | 'after') => void;
  onSlotRemove: (target: StudioSlotTarget) => void;
  /** The session panel's frames: square slots four a row, an add frame while there is room, and the
   *  rest of the slots drawn empty when the model takes four or fewer. */
  slots?: { max: number; addLabel: string; onAttach(): void };
}) {
  const drag = useStudioSlotDrops(onSlotMove);
  const cards = usePhoneSurfaceMarked() && !slots;
  const face = cards ? REF_CARD : REF_TILE;
  if (!slots && references.length === 0 && clips.length === 0 && keptCount <= 0) return null;
  const referenceKeys = contentKeys(references.map((reference) => reference.url));
  const videos = clips.filter((clip) => clip.kind === 'video');
  const audios = clips.filter((clip) => clip.kind === 'audio');
  const videoKeys = contentKeys(videos.map((clip) => clip.assetId || clip.name));
  const audioKeys = contentKeys(audios.map((clip) => clip.assetId || clip.name));
  const room = slots ? Math.max(0, slots.max - references.length - videos.length - audios.length) : 0;
  const empty = slots && slots.max <= 4 ? Array.from({ length: Math.max(0, room - 1) }, (_, at) => slots.max - at) : [];
  const imageOrder = studioSlotTargets('image', references.length);
  const videoOrder = studioSlotTargets('video', videos.length);
  const audioOrder = studioSlotTargets('audio', audios.length);
  const renderClip = (clip: StudioClip, key: string, target: StudioSlotTarget, order: StudioSlotTarget[]) => {
    const entry: StudioSlotEntry = {
      target,
      item: clip.kind === 'video' ? { kind: 'video', item: clip } : { kind: 'audio', item: clip },
      look: clip.poster,
    };
    const label = clip.kind === 'video' ? t('Video clip') : t('Audio clip');
    const cue = drag.cue(target);
    return (
      <span
        key={key}
        className={cards ? 'attachment-card' : 'studio-ref studio-ref-clip'}
        data-clip={clip.kind}
        data-target={cue ? '' : undefined}
        title={clip.name}
        data-reordering={drag.isDragging(target) ? 'true' : undefined}
        data-drop-line="column"
        data-drop-position={drag.dropSide(target)}
        {...drag.drag(entry)}
        {...drag.drop(target, true)}
      >
        <button
          type="button"
          className={cards ? 'attachment-card-file' : 'studio-ref-open'}
          aria-label={label}
          {...drag.box(entry, order, label)}
        >
          {cards ? (
            <>
              <span className="attachment-card-shot">
                <StudioInputIcon input={clip.kind} />
              </span>
              <span className="attachment-card-bar">
                <span className="attachment-card-name">{clip.name || label}</span>
              </span>
            </>
          ) : (
            <StudioInputIcon input={clip.kind} />
          )}
          <SlotCue action={cue} />
        </button>
        <button
          type="button"
          className={face.remove}
          aria-label={t('Remove clip')}
          onClick={() => onSlotRemove(target)}
        >
          <X size={12} aria-hidden="true" />
        </button>
      </span>
    );
  };
  return (
    // biome-ignore lint/a11y/useAriaPropsSupportedByRole: label names the reference group without adding a role, which would change screen-reader semantics
    <div
      className={slots ? 'studio-refs studio-ref-slots' : face.list}
      aria-label={t('Reference images')}
      {...drag.strip}
    >
      {references.map((reference, index) => {
        const target = imageOrder[index];
        const entry: StudioSlotEntry = { target, item: { kind: 'image', item: reference }, look: reference.url };
        const cue = drag.cue(target);
        return (
          <span
            key={referenceKeys[index]}
            className={face.item}
            data-target={cue ? '' : undefined}
            data-reordering={drag.isDragging(target) ? 'true' : undefined}
            data-drop-line="column"
            data-drop-position={drag.dropSide(target)}
            {...drag.drag(entry)}
            {...drag.drop(target, true)}
          >
            <button
              type="button"
              className={face.open}
              aria-label={`${t('Open image')} ${index + 1}`}
              {...drag.box(entry, imageOrder, studioReferenceName(reference, index))}
              onClick={() => {
                if (!drag.justEnded()) void onOpenReference(reference, index);
              }}
            >
              <StudioPicture src={reference.url} input="image" />
              <SlotCue action={cue} />
            </button>
            {references.length > 1 && (
              <span className="studio-ref-order" aria-hidden="true">
                {index + 1}
              </span>
            )}
            <button
              type="button"
              className={face.remove}
              aria-label={t('Remove reference')}
              onClick={() => onSlotRemove(target)}
            >
              <X size={12} aria-hidden="true" />
            </button>
          </span>
        );
      })}
      {videos.map((clip, index) => renderClip(clip, videoKeys[index], videoOrder[index], videoOrder))}
      {audios.map((clip, index) => renderClip(clip, audioKeys[index], audioOrder[index], audioOrder))}
      {slots && room > 0 && (
        <button
          type="button"
          className="studio-ref-add"
          aria-label={slots.addLabel}
          data-tooltip={slots.addLabel}
          data-target={drag.cue(null) ? '' : undefined}
          onClick={() => slots.onAttach()}
          {...drag.drop(null, false)}
        >
          <Plus size={16} aria-hidden="true" />
        </button>
      )}
      {empty.map((slot) => (
        <span key={slot} className="studio-ref-empty" aria-hidden="true" />
      ))}
      <StudioKeptIndicator count={keptCount} items={kept} onClear={onClearKept} />
      {drag.menuElement}
    </div>
  );
}

function pastedClipboardFiles(clipboard: DataTransfer): File[] {
  const itemFiles = Array.from(clipboard.items || [])
    .filter((item) => item.kind === 'file')
    .map((item) => item.getAsFile())
    .filter((file): file is File => Boolean(file));
  return itemFiles.length ? itemFiles : Array.from(clipboard.files || []);
}

function StudioPromptTextarea({
  kind,
  placeholder,
  prompt,
  promptRef,
  room,
  ways,
  onFiles,
  onGenerate,
  onPromptChange,
  onTyped,
}: {
  kind: MediaKind;
  placeholder: string;
  prompt: string;
  promptRef: RefObject<HTMLTextAreaElement | null>;
  room: StudioRoom;
  ways: StudioWayChoice | null;
  onFiles: (files: FileList | File[]) => Promise<void>;
  onGenerate: () => void;
  onPromptChange: (prompt: string) => void;
  /** Before a typed change is drawn. */
  onTyped?: (event: ChangeEvent<HTMLTextAreaElement>) => void;
}) {
  const composingRef = useRef(false);
  const suppressImeLineBreakRef = useRef(false);
  const imeCommitEnterRef = useRef(false);
  // Kept separate from `draftRef`, which `useComposerIme` mutates to `element.value` before invoking `setDraft`.
  const promptValueRef = useRef(prompt);
  promptValueRef.current = prompt;
  const draftRef = useRef(prompt);
  draftRef.current = prompt;
  const onPromptChangeRef = useRef(onPromptChange);
  onPromptChangeRef.current = onPromptChange;
  const setDraft = useCallback<Dispatch<SetStateAction<string>>>((next) => {
    const current = promptValueRef.current;
    const value = typeof next === 'function' ? next(current) : next;
    if (value === current) return;
    promptValueRef.current = value;
    draftRef.current = value;
    onPromptChangeRef.current(value);
  }, []);
  const setCaretOffset = useCallback(() => {}, []);
  const imeNewlineRef = useComposerIme({
    textarea: promptRef,
    composingRef,
    suppressImeLineBreakRef,
    draftRef,
    setDraft,
    setCaretOffset,
  });
  const syncOverflow = useCallback((element: HTMLTextAreaElement | null) => {
    if (!element) return;
    const max = element.scrollHeight - element.clientHeight;
    const syncFlag = (attr: string, active: boolean) => {
      if (active) {
        if (element.getAttribute(attr) !== 'true') element.setAttribute(attr, 'true');
      } else if (element.hasAttribute(attr)) {
        element.removeAttribute(attr);
      }
    };
    syncFlag('data-overflow-top', max > 1 && element.scrollTop > 1);
    syncFlag('data-overflow-bottom', max > 1 && element.scrollTop < max - 1);
  }, []);
  // biome-ignore lint/correctness/useExhaustiveDependencies: prompt changes textarea scrollHeight and requires re-measuring overflow
  useLayoutEffect(() => {
    syncOverflow(promptRef.current);
  }, [prompt, promptRef, syncOverflow]);
  useEffect(() => {
    const element = promptRef.current;
    if (!element || typeof ResizeObserver === 'undefined') return;
    const observer = new ResizeObserver(() => syncOverflow(element));
    observer.observe(element);
    return () => observer.disconnect();
  }, [promptRef, syncOverflow]);
  const insertNewline = useCallback(
    (element: HTMLTextAreaElement) => {
      const start = element.selectionStart;
      const end = element.selectionEnd;
      const atEnd = end === element.value.length;
      setDraft((current) => `${current.slice(0, start)}\n${current.slice(end)}`);
      window.setTimeout(() => {
        if (promptRef.current !== element) return;
        element.focus();
        element.setSelectionRange(start + 1, start + 1);
        if (atEnd) element.scrollTop = element.scrollHeight;
        syncOverflow(element);
      }, 0);
    },
    [promptRef, setDraft, syncOverflow]
  );

  return (
    <textarea
      value={prompt}
      rows={1}
      ref={promptRef}
      aria-label={t('Generation prompt')}
      placeholder={placeholder}
      onChange={(event) => {
        onTyped?.(event);
        const value = event.currentTarget.value;
        promptValueRef.current = value;
        draftRef.current = value;
        onPromptChange(value);
      }}
      onScroll={(event) => syncOverflow(event.currentTarget)}
      onBlur={() => {
        imeCommitEnterRef.current = false;
        suppressImeLineBreakRef.current = false;
      }}
      onKeyUp={(event) => {
        // The IME's line break can trail the release, so only the send guard ends with the press.
        if (event.code === 'Enter' || event.code === 'NumpadEnter' || event.key === 'Enter') {
          imeCommitEnterRef.current = false;
        }
      }}
      onPaste={(event) => {
        // Rich copies (Word, Excel, browsers) carry a rendered picture beside their text, so a picture attaches only
        // when the clipboard holds no plain text; a video or sound is never such a rendering.
        const text = Boolean((event.clipboardData.getData('text/plain') || '').trim());
        const files = pastedClipboardFiles(event.clipboardData).filter((file) => {
          const input = fileInputKind(file);
          if (!input || (text && input === 'image')) return false;
          if (room[input] > 0) return true;
          // A multi-way video model can switch ways in onFiles when another way takes that clip.
          return kind === 'video' && Boolean(ways && ways.ways.length > 1);
        });
        if (!files.length) return;
        event.preventDefault();
        void onFiles(files);
      }}
      onKeyDown={(event) => {
        // Touch keyboards (phones, tablets, unfolded foldables) have no
        // Shift+Enter, so Enter keeps its native line break there and the send
        // button submits.
        const mobile = isMobileDeviceSurface();
        const composing = event.nativeEvent.isComposing || composingRef.current || event.nativeEvent.keyCode === 229;
        // Windows names a key the IME takes `Process`; its code still says Enter.
        const imeEnter = composing && (event.code === 'Enter' || event.code === 'NumpadEnter');
        const key = imeEnter ? 'Enter' : event.key;
        const newlineChord = isComposerNewlineChord({
          key,
          shiftKey: event.shiftKey,
          ctrlKey: event.ctrlKey,
          metaKey: event.metaKey,
          altKey: event.altKey,
        });
        if (!composing && key !== 'Enter') {
          suppressImeLineBreakRef.current = false;
          imeCommitEnterRef.current = false;
        }
        if (composing && key === 'Enter' && !mobile) {
          suppressImeLineBreakRef.current = true;
          if (!newlineChord) imeCommitEnterRef.current = true;
        }
        if (composing && newlineChord && !mobile) {
          // A break written into the open composition lands before the syllable the IME then commits.
          const element = event.currentTarget;
          const newline = () => insertNewline(element);
          if (composingRef.current) {
            imeNewlineRef.current.pending = newline;
          } else {
            imeNewlineRef.current.done = true;
            newline();
          }
          return;
        }
        if (newlineChord && imeNewlineRef.current.done && !mobile) {
          event.preventDefault();
          return;
        }
        if (
          composing &&
          (key === 'Enter' || event.key === 'Escape' || event.key === 'Tab' || event.key.startsWith('Arrow'))
        ) {
          event.stopPropagation();
          return;
        }
        if (event.key === 'Enter' && !mobile && !newlineChord && imeCommitEnterRef.current) {
          event.preventDefault();
          return;
        }
        if (event.key === 'Enter' && !mobile && event.repeat) {
          event.preventDefault();
          return;
        }
        if (event.key === 'Enter') {
          if (mobile) return;
          event.preventDefault();
          if (newlineChord) insertNewline(event.currentTarget);
          else onGenerate();
        }
      }}
    />
  );
}

/** The prompt in the session composer's own field on a phone, whose height eases as it does there. */
function StudioPhoneField(props: Omit<ComponentProps<typeof StudioPromptTextarea>, 'onTyped'>) {
  const follow = useEasedHeight(props.promptRef, '');
  return (
    <div className="composer-input-row">
      <div className="composer-text-field" style={EASED_BOX_STYLE}>
        <StudioPromptTextarea
          {...props}
          onTyped={(event) => {
            const { inputType, isComposing } = event.nativeEvent as InputEvent;
            if (typedInput(inputType)) follow(!isComposing && !inputType.includes('Composition'));
          }}
        />
      </div>
    </div>
  );
}

/** The room of the line a conversation keeps under its composer on a phone, so the Studio's card stands where that one
 *  does. */
export function StudioPhoneLine() {
  const view = useComposerView({ phone: true });
  const drawn = view.look ? view.look !== 'simple' : zoneDraws(view, 'below');
  return drawn ? <div className="composer-model-line" /> : null;
}

export function StudioComposer({
  balance = null,
  block = null,
  boardId,
  boards,
  dropping,
  error = null,
  fileInput,
  hidden = false,
  keptCount = 0,
  kept = [],
  kind,
  kindsOffered = [],
  lane,
  model,
  modelEmptyText,
  modelEntries,
  price,
  priceOver = false,
  prompt,
  promptRef,
  railTaken,
  references,
  clips,
  room,
  ways,
  routeRows,
  slider,
  warning = null,
  recent = [],
  recentRefusal = () => null,
  onAddRecent,
  onForgetRecent,
  onAttach,
  onClearKept,
  onKindChange,
  onFiles,
  onPickedFiles,
  onGenerate,
  onOpenReference,
  onPromptChange,
  onSlotMove,
  onSlotRemove,
  onSelectBoard,
  onSelectModel,
}: {
  /** The credits a connector account has left, shown beside the price on a phone. */
  balance?: number | string | null;
  /** Why Generate cannot run besides an empty prompt: the models loading, no provider, a missing input, a price
   *  over the limit. */
  block?: StudioNotice | null;
  /** The board new runs join ('' = none). */
  boardId: string;
  boards: readonly StudioBoard[];
  dropping: boolean;
  /** What went wrong in the pane, shown on the card's top edge ahead of the rest. */
  error?: StudioNotice | null;
  /** The reference picker, shared with the session panel's Add row. */
  fileInput: RefObject<HTMLInputElement | null>;
  /** The selection bar has the composer's place: only the reference picker stays. */
  hidden?: boolean;
  /** Held attachments the current room does not show. */
  keptCount?: number;
  kept?: StudioKeptItem[];
  kind: MediaKind;
  /** The kinds a phone switches between here; a PC has the switch over its gallery. */
  kindsOffered?: readonly MediaKind[];
  lane: string;
  model: string;
  /** Why the model catalog is empty before any search. */
  modelEmptyText?: string;
  modelEntries: StudioModelEntry[];
  price: StudioPrice;
  /** The price is more than one run may spend. */
  priceOver?: boolean;
  prompt: string;
  promptRef: RefObject<HTMLTextAreaElement | null>;
  /** The session panel shows the board, model, options and price: the composer keeps only the prompt. */
  railTaken: boolean;
  /** The pictures in the active slots (`null` marks an emptied frame slot). */
  references: (StudioReference | null)[];
  clips: StudioClip[];
  /** How many of each input the run takes. */
  room: StudioRoom;
  /** A video model's ways: tabs over the card and the way's slots in it, while the panel is closed. */
  ways: StudioWayChoice | null;
  routeRows: StudioOptionRow[];
  slider: StudioSliderRow | null;
  /** A lane's catalog warning, shown when nothing else is. */
  warning?: StudioNotice | null;
  /** The files used lately and not attached now, newest first: the + menu offers them under Choose a file. */
  recent?: StudioRecentItem[];
  /** Why the model takes no file of this kind; null when it takes one. */
  recentRefusal?: (input: StudioInput) => string | null;
  onAddRecent?: (entry: StudioRecentItem) => void;
  onForgetRecent?: (entry: StudioRecentItem) => void;
  onAttach?: (target?: StudioSlotTarget) => void;
  onClearKept?: () => void;
  onKindChange?: (kind: MediaKind) => void;
  onFiles: (files: FileList | File[]) => Promise<void>;
  /** Files chosen from `fileInput` (separate from paste so a clicked slot target applies only to its picker). */
  onPickedFiles?: (files: FileList | File[]) => Promise<void>;
  onGenerate: () => unknown;
  onOpenReference: (reference: StudioReference, index: number) => Promise<void>;
  onPromptChange: (prompt: string) => void;
  onSlotMove: (from: StudioSlotTarget, to: StudioSlotTarget, position?: 'before' | 'after') => void;
  onSlotRemove: (target: StudioSlotTarget) => void;
  onSelectBoard: (boardId: string) => void;
  onSelectModel: (entry: StudioModelEntry) => void;
}) {
  const phone = usePhoneSurfaceMarked();
  const [starting, setStarting] = useState(false);
  const startingRef = useRef(false);
  const mountedRef = useRef(true);
  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
    };
  }, []);
  const reason: StudioNotice | null = block ?? (prompt.trim() ? null : { tone: 'warning', text: t('Enter a prompt.') });
  const canGenerate = Boolean(lane && !reason);
  // An error always shows first. A press that cannot run shows why on the card's edge, until the reason changes or
  // an error arrives; a reason that holds again later waits for the next press.
  const askKey = JSON.stringify([reason?.text ?? null, error?.text ?? null]);
  const [askedAt, setAskedAt] = useState<string | null>(null);
  if (askedAt !== null && askedAt !== askKey) setAskedAt(null);
  const triggerGenerate = useCallback(() => {
    if (!canGenerate) {
      setAskedAt(askKey);
      return;
    }
    if (startingRef.current) return;
    const pending = runStudioGenerate(onGenerate);
    if (!pending) return;
    startingRef.current = true;
    setStarting(true);
    void pending.finally(() => {
      startingRef.current = false;
      if (mountedRef.current) setStarting(false);
    });
  }, [askKey, canGenerate, onGenerate]);
  const asked = askedAt === askKey ? reason : null;
  const notice = error ?? asked ?? (block?.onAsk ? null : block) ?? warning;
  // The model button opens the catalog itself: the options ride their own chips.
  const modelMenu = (
    <StudioModelSelect
      place="composer"
      entries={modelEntries}
      lane={lane}
      model={model}
      emptyText={modelEmptyText}
      onSelect={onSelectModel}
    />
  );
  const optionChips = (
    <>
      {routeRows.map((row) => (
        <StudioOptionSelect key={row.id} row={row} chip />
      ))}
      {slider && <StudioDurationChip slider={slider} />}
    </>
  );
  const shownReferences = references.filter((entry): entry is StudioReference => entry !== null);
  const held = (input: StudioInput) =>
    input === 'image' ? shownReferences.length : clips.filter((clip) => clip.kind === input).length;
  // A rework's next video replaces the one it changes.
  const attachable =
    Boolean(ways?.rework) ||
    (shownReferences.length + clips.length < studioRoomSize(room) &&
      MEDIA_KINDS.some((input) => room[input] > held(input)));
  const openAttach = (target?: StudioSlotTarget) => {
    if (onAttach) onAttach(target);
    else fileInput.current?.click();
  };
  const hub = useStudioDrag();
  const card = useRef<HTMLDivElement & HTMLFormElement>(null);
  const attachButton = useRef<HTMLButtonElement>(null);
  const [menuOpen, setMenuOpen] = useState(false);
  // With files used lately, + opens a menu of Choose a file and those; without, it opens the picker.
  const offersRecent = recent.length > 0 && Boolean(onAddRecent && onForgetRecent);
  // The menu closes with its last recent file, handing the focus back to +, which opens the picker from then on.
  useEffect(() => {
    if (!menuOpen || offersRecent) return;
    setMenuOpen(false);
    attachButton.current?.focus({ preventScroll: true });
  }, [menuOpen, offersRecent]);
  const reworkLabel = clips.some((clip) => clip.kind === 'video') ? t('Replace source video') : t('Add source video');
  const attach = (
    <button
      ref={attachButton}
      type="button"
      className="composer-tool studio-attach"
      aria-label={ways?.rework ? reworkLabel : t('Attach reference image')}
      aria-haspopup={offersRecent ? 'menu' : undefined}
      aria-expanded={offersRecent ? menuOpen : undefined}
      disabled={!attachable && !offersRecent}
      data-tooltip={ways?.rework ? reworkLabel : t('Attach reference')}
      onClick={() => (offersRecent ? setMenuOpen((open) => !open) : openAttach())}
    >
      <Plus size={16} aria-hidden="true" />
    </button>
  );
  let placeholder = t('Describe the image…');
  if (kind === 'video') placeholder = t('Describe the video…');
  if (ways?.rework && ways.way === 'extend') placeholder = t('Describe what happens next…');
  if (ways?.rework && ways.way === 'edit') placeholder = t('Describe the changes…');
  if (kind === 'audio') placeholder = t('Enter speech text or describe music…');
  const field = {
    kind,
    placeholder,
    prompt,
    promptRef,
    room,
    ways,
    onFiles,
    onGenerate: triggerGenerate,
    onPromptChange,
  };
  // Disables with a spinner only until startMediaJob answers; once the tile
  // lands, the next press can queue another run behind it.
  let sendLabel = t('Generate');
  if (starting) sendLabel = t('Starting generation');
  else if (reason) sendLabel = `${t('Generate')} · ${reason.text}`;
  const send = (
    <button
      type="button"
      className="send-button"
      aria-label={sendLabel}
      aria-busy={starting || undefined}
      data-tooltip={sendLabel}
      disabled={!canGenerate || starting}
      onMouseDown={holdFieldFocusOnPress}
      onClick={triggerGenerate}
      data-no-edge-swipe=""
    >
      {starting ? (
        <ProgressSpinner className="composer-mic-spinner" size={16} aria-hidden="true" />
      ) : (
        <ArrowUp size={16} aria-hidden="true" />
      )}
    </button>
  );

  const picker = (
    <input
      ref={fileInput}
      type="file"
      accept={MEDIA_KINDS.filter((input) => room[input])
        .map((input) => `${input}/*`)
        .join(',')}
      multiple
      hidden
      onChange={(event) => {
        if (event.currentTarget.files) void (onPickedFiles ?? onFiles)(event.currentTarget.files);
        event.currentTarget.value = '';
      }}
    />
  );
  if (hidden) return picker;

  const attached = (
    <>
      {ways ? (
        <StudioWaySlots
          choice={ways}
          room={room}
          references={references}
          clips={clips}
          keptCount={keptCount}
          kept={kept}
          onClearKept={onClearKept}
          place="composer"
          onAttach={openAttach}
          onOpenReference={onOpenReference}
          onSlotMove={onSlotMove}
          onSlotRemove={onSlotRemove}
        />
      ) : (
        <StudioReferenceChips
          references={shownReferences}
          clips={clips}
          keptCount={keptCount}
          kept={kept}
          onClearKept={onClearKept}
          onOpenReference={onOpenReference}
          onSlotMove={onSlotMove}
          onSlotRemove={onSlotRemove}
        />
      )}
      <StudioDropNote />
    </>
  );
  const cardDrop = {
    'data-dropping': dropping || hub?.over?.action === 'add' ? 'true' : undefined,
    onDragOver: hub?.anywhere.onDragOver,
    onDrop: hub?.anywhere.onDrop,
  };
  const attachMenu = menuOpen && offersRecent && onAddRecent && onForgetRecent && (
    <StudioAttachMenu
      anchor={card}
      trigger={attachButton}
      chooseDisabled={!attachable}
      items={recent}
      refusal={recentRefusal}
      onClose={() => setMenuOpen(false)}
      onChooseFile={() => openAttach()}
      onPick={onAddRecent}
      onForget={onForgetRecent}
    />
  );

  // A phone's Studio is the session window's composer: its chips line, its card and the room under it. A phone has no
  // session panel, so the kinds, the board and each option ride the chips line.
  if (phone) {
    return (
      <>
        {picker}
        <div className="composer-context-line">
          <div className="composer-model-line-context">
            {kindsOffered.length > 1 && onKindChange && (
              <Segmented
                size="sm"
                label={t('Media kind')}
                value={kind}
                options={kindsOffered.map((value) => ({ value, label: mediaKindLabel(value) }))}
                onChange={onKindChange}
              />
            )}
            <StudioBoardPicker boards={boards} openId={boardId} onSelect={onSelectBoard} />
            {optionChips}
          </div>
        </div>
        {ways && ways.ways.length > 1 && (
          <div className="composer-context-line">
            <StudioWayPicker choice={ways} place="phone" />
          </div>
        )}
        {notice && <StudioNoticeLine notice={notice} />}
        <form ref={card} className="composer" data-card="" onSubmit={(event) => event.preventDefault()} {...cardDrop}>
          <ComposerTray scope="">{attached}</ComposerTray>
          {attachMenu}
          <StudioPhoneField {...field} />
          <div className="composer-footer">
            {attach}
            <span className="composer-model-line-controls">
              {modelMenu}
              <StudioPriceTag price={price} over={priceOver} left={balance === null ? '' : creditsLeftText(balance)} />
            </span>
            <span className="composer-primary-actions">{send}</span>
          </div>
        </form>
        <StudioPhoneLine />
      </>
    );
  }

  return (
    <>
      {picker}
      {ways && !railTaken && <StudioWayPicker choice={ways} place="composer" />}
      {notice && <StudioNoticeLine notice={notice} />}
      <div ref={card} className="studio-composer" {...cardDrop}>
        {!railTaken && attached}
        {attachMenu}
        <div className="studio-composer-bar">
          {attach}
          <StudioPromptTextarea {...field} />
          {send}
        </div>
      </div>
      {/* Like the chat composer's footer, a slim line under the card: the board and each option on the
      left, every one opening its own menu, the model and its price on the right. With the session panel
      open it holds them all, and the line stays empty. */}
      <div className="studio-composer-controls">
        {!railTaken && (
          <>
            <StudioBoardPicker boards={boards} openId={boardId} onSelect={onSelectBoard} />
            {optionChips}
            <span className="studio-composer-controls-gap" aria-hidden="true" />
            {modelMenu}
            <StudioPriceTag price={price} over={priceOver} />
          </>
        )}
      </div>
    </>
  );
}
