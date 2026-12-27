// The ways a video model makes its clip, and the slots the way in use fills: the frames it pins, the
// references it follows, or the one video it reworks. The composer and the session panel share them.
import { ArrowLeftRight, Plus, RefreshCw, X } from 'lucide-react';
import {
  type DragEvent,
  type KeyboardEvent,
  type ReactNode,
  useContext,
  useEffect,
  useLayoutEffect,
  useRef,
  useState,
} from 'react';
import { createPortal } from 'react-dom';
import type { AttachmentMenuSource } from './attachment-menu';
import { useAttachmentContextMenu } from './attachment-context-menu';
import { t } from './i18n';
import { MarkdownOpenFileContext } from './MarkdownLink';
import { contextMenuRowProps, ScmContextMenu, type ScmContextMenuState } from './ScmContextMenu';
import type { StudioSlotItem, StudioSlotTarget } from './studio-attachments';
import { studioFrameSlots } from './studio-frame-slots';
import type { StudioReference } from './studio-media-types';
import { studioMediaExtension, studioReferenceName } from './studio-pane-support';
import {
  type StudioDropAction,
  sameSlotTarget,
  StudioWorkMenuContext,
  studioSlotAction,
  useStudioDrag,
} from './studio-attach-drag';
import { StudioInputIcon, StudioPicture } from './studio-input-icon';
import { studioRoomSize } from './studio-request-options';
import { type StudioClip, type StudioInput, type StudioRoom, studioClock } from './studio-support';
import { Tabs } from './ui/segments';

type SlotDrop = {
  source: StudioSlotTarget;
  target: StudioSlotTarget;
  position: 'before' | 'after';
};

/** A filled slot: where it is, what it holds and the picture that shows it. */
export interface StudioSlotEntry {
  target: StudioSlotTarget;
  item: StudioSlotItem<StudioReference>;
  look?: string;
}

function slotKey(target: StudioSlotTarget): string {
  if (target.kind !== 'frame') return `${target.kind}:${target.index}`;
  return target.role === 'keyframe' ? `frame:keyframe:${target.index}` : `frame:${target.role}`;
}

/** A slot's item as the attachment menu reads it: a picture, or a picked clip's bytes as a file, named with the
 *  extension its preview is chosen by. */
function studioSlotMenuSource(entry: StudioSlotEntry, name: string): AttachmentMenuSource {
  if (entry.item.kind === 'image') return { kind: 'image', name, dataUrl: entry.item.item.url };
  const clip = entry.item.item;
  const base = clip.name || name;
  return {
    kind: 'office',
    name: /\.[a-z0-9]+$/i.test(base) ? base : `${base}.${studioMediaExtension(clip.mime, clip.kind)}`,
    dataUrl: clip.base64 ? `data:${clip.mime};base64,${clip.base64}` : undefined,
  };
}

/** Addressed slot targets for `count` items of `kind`, in order. */
export function studioSlotTargets(kind: StudioInput, count: number): StudioSlotTarget[] {
  return Array.from({ length: count }, (_, index): StudioSlotTarget => ({ kind, index }));
}

/** Which side of the hovered slot the dragged one lands on. */
function dropPosition(event: DragEvent<HTMLElement>): SlotDrop['position'] {
  const bounds = event.currentTarget.getBoundingClientRect();
  return event.clientX < bounds.left + bounds.width / 2 ? 'before' : 'after';
}

type SlotMove = (from: StudioSlotTarget, to: StudioSlotTarget, position: 'before' | 'after') => void;

/** The slots as drop targets, shared by the way's slots and the reference chips: a slot's item moves among its
 *  siblings (by drag, or Alt+Arrow along `order`), and with the pane's drag hub a recent file, a work or a file
 *  fills or replaces the slot under the pointer. `justEnded` is true for the tick after a drag, so the click that
 *  ends it does not also open the image. */
export function useStudioSlotDrops(onMove: SlotMove) {
  const hub = useStudioDrag();
  const dragged = useRef<StudioSlotTarget | null>(null);
  const justEnded = useRef(false);
  const [slotDrop, setSlotDrop] = useState<SlotDrop | null>(null);
  const strip = useRef<HTMLDivElement>(null);
  const focusNext = useRef<StudioSlotTarget | null>(null);
  const { menuProps, menuElement: fileMenu } = useAttachmentContextMenu(useContext(MarkdownOpenFileContext), false);
  const workItems = useContext(StudioWorkMenuContext);
  const [workMenu, setWorkMenu] = useState<ScmContextMenuState | null>(null);
  const menuElement = (
    <>
      {fileMenu}
      <ScmContextMenu state={workMenu} onClose={() => setWorkMenu(null)} />
    </>
  );
  /** A slot's attachment menu: a work's own items for a clip held by id, else the file menu of what it holds. */
  const slotMenu = (entry: StudioSlotEntry, name: string) => {
    const clip = entry.item.kind === 'image' ? null : entry.item.item;
    if (!clip?.assetId || clip.base64 || !workItems) return menuProps(studioSlotMenuSource(entry, name));
    return contextMenuRowProps((point) => setWorkMenu({ label: name, items: workItems(clip), ...point }));
  };
  // A slot dragged out and let go leaves the strip before its dragend, which then never arrives: its drag ends when
  // the hub lets go of it.
  const holding = Boolean(hub?.source);
  useEffect(() => {
    if (holding || !dragged.current) return;
    dragged.current = null;
    setSlotDrop(null);
  }, [holding]);
  // A slot moved by keyboard keeps the focus in its new place.
  useLayoutEffect(() => {
    const target = focusNext.current;
    if (!target) return;
    focusNext.current = null;
    strip.current?.querySelector<HTMLElement>(`[data-slot="${slotKey(target)}"]`)?.focus();
  });
  const finish = () => {
    dragged.current = null;
    setSlotDrop(null);
    window.setTimeout(() => {
      justEnded.current = false;
    }, 0);
  };
  const sourceAt = (event: DragEvent<HTMLElement>) => {
    const local = dragged.current;
    return hub?.sense(event) ?? (local ? { from: 'slot' as const, target: local } : null);
  };
  const keyMove = (event: KeyboardEvent<HTMLElement>, target: StudioSlotTarget, order: StudioSlotTarget[]) => {
    if (!event.altKey || (event.key !== 'ArrowLeft' && event.key !== 'ArrowRight')) return false;
    event.preventDefault();
    const at = order.findIndex((entry) => sameSlotTarget(entry, target));
    const to = at >= 0 ? order[at + (event.key === 'ArrowLeft' ? -1 : 1)] : undefined;
    if (to) {
      focusNext.current = to;
      onMove(target, to, event.key === 'ArrowLeft' ? 'before' : 'after');
    }
    return true;
  };
  const over = hub?.over;
  const refused = Boolean(hub?.source && hub.source.from !== 'slot' && hub.fit && hub.fit.fit !== 'here');
  return {
    menuElement,
    isDragging: (target: StudioSlotTarget) => Boolean(slotDrop && sameSlotTarget(slotDrop.source, target)),
    dropSide: (target: StudioSlotTarget) => {
      if (target.kind === 'frame' || !slotDrop || sameSlotTarget(slotDrop.source, target)) return undefined;
      // The hub says where letting go reorders now; the sibling last passed over may lie behind the pointer.
      const at = hub ? (over?.action === 'reorder' ? over.target : null) : slotDrop.target;
      return at && sameSlotTarget(at, target) ? slotDrop.position : undefined;
    },
    /** What letting go on `target` does while the pointer is on it (null: the slot that adds). */
    cue: (target: StudioSlotTarget | null): StudioDropAction | undefined => {
      if (!over || !['put', 'replace', 'swap'].includes(over.action)) return undefined;
      if (!target || !over.target) return !target && !over.target ? over.action : undefined;
      return sameSlotTarget(over.target, target) ? over.action : undefined;
    },
    justEnded: () => justEnded.current,
    /** The slots' box: inside it a slot's item is not dragged out; a recent file or a work joins the next slot. */
    strip: {
      ref: strip,
      'data-refused': refused ? '' : undefined,
      onDragOver: (event: DragEvent<HTMLElement>) => {
        if (event.defaultPrevented || !hub) return;
        if (hub.sense(event)?.from !== 'slot') {
          hub.anywhere.onDragOver(event);
          return;
        }
        event.preventDefault();
        event.dataTransfer.dropEffect = 'move';
        hub.mark(null, null);
      },
      onDrop: (event: DragEvent<HTMLElement>) => {
        if (event.defaultPrevented || !hub) return;
        if (hub.sense(event)?.from === 'slot') event.preventDefault();
        else hub.anywhere.onDrop(event);
      },
    },
    /** A filled slot's drag handle: it moves among its siblings, or leaves the slots. */
    drag: (entry: StudioSlotEntry) => ({
      draggable: true,
      'data-drag-handle': '',
      onDragStart: (event: DragEvent<HTMLElement>) => {
        if ((event.target as HTMLElement).closest('.studio-ref-remove')) {
          event.preventDefault();
          return;
        }
        dragged.current = entry.target;
        justEnded.current = false;
        setSlotDrop({ source: entry.target, target: entry.target, position: 'before' });
        event.dataTransfer.effectAllowed = 'move';
        hub?.begin(event, { from: 'slot', ...entry });
      },
      onDragEnd: () => {
        justEnded.current = true;
        finish();
      },
    }),
    /** A slot as a drop target (`target` null: the slot that adds to the next open one). */
    drop: (target: StudioSlotTarget | null, filled: boolean) => ({
      onDragOver: (event: DragEvent<HTMLElement>) => {
        const source = sourceAt(event);
        if (!source) return;
        const fit = hub && source.from !== 'slot' ? hub.fitFor(source) : null;
        const action = studioSlotAction(source, target, filled, fit);
        if (!action) return;
        event.preventDefault();
        event.dataTransfer.dropEffect = source.from === 'slot' ? 'move' : 'copy';
        if (source.from === 'slot' && target) {
          setSlotDrop({ source: source.target, target, position: dropPosition(event) });
        }
        hub?.mark(target, action);
      },
      onDrop: (event: DragEvent<HTMLElement>) => {
        const source = hub?.sense(event);
        // A slot of this pane dragged here moves; another pane's slot, a work or a file joins through the hub.
        const moved = dragged.current ?? (source?.from === 'slot' ? source.target : null);
        if (moved) {
          event.preventDefault();
          if (target && moved.kind === target.kind && !sameSlotTarget(moved, target)) {
            onMove(moved, target, dropPosition(event));
          }
          justEnded.current = true;
          finish();
          return;
        }
        if (!hub || !source || !studioSlotAction(source, target, filled, hub.fitFor(source))) return;
        hub.drop(event, target);
      },
    }),
    /** A filled slot's open control: its attachment menu, and Alt+Arrow to move it along `order`. */
    box: (entry: StudioSlotEntry, order: StudioSlotTarget[], name: string) => {
      const menu = slotMenu(entry, name);
      return {
        'data-slot': slotKey(entry.target),
        'aria-keyshortcuts': order.length > 1 ? 'Alt+ArrowLeft Alt+ArrowRight' : undefined,
        onContextMenu: menu.onContextMenu,
        onKeyDown: (event: KeyboardEvent<HTMLElement>) => {
          if (!keyMove(event, entry.target, order)) menu.onKeyDown(event);
        },
      };
    },
  };
}

/** A held attachment the way in use does not send, as the kept chip lists it. */
export interface StudioKeptItem {
  input: StudioInput;
  look?: string;
  seconds?: number;
  /** The way of this model that sends it, when it is not the one in use. */
  way?: string;
}

function keptLabel(item: StudioKeptItem): string {
  if (item.input === 'image') return t('Image');
  const kind = item.input === 'video' ? t('Video') : t('Audio');
  return item.seconds ? `${kind} ${studioClock(item.seconds)}` : kind;
}

function KeptThumb({ item }: { item: StudioKeptItem }) {
  return <StudioPicture src={item.look} input={item.input} />;
}

/** Held-but-not-shown attachments beside the slots: a chip of their count opening what each is, where it is sent,
 *  and a control to clear them. */
export function StudioKeptIndicator({
  count,
  items = [],
  onClear,
}: {
  count: number;
  items?: StudioKeptItem[];
  onClear?: () => void;
}) {
  const [open, setOpen] = useState(false);
  const chip = useRef<HTMLButtonElement>(null);
  const panel = useRef<HTMLDivElement>(null);
  const [place, setPlace] = useState<{ left: number; top?: number; bottom?: number } | null>(null);
  useLayoutEffect(() => {
    const anchor = chip.current?.getBoundingClientRect();
    if (!open || !anchor) {
      setPlace(null);
      return;
    }
    const width = panel.current?.offsetWidth || 260;
    const left = Math.max(8, Math.min(anchor.left, window.innerWidth - width - 8));
    // Over the chip when there is room above it (the composer at the foot), else under it (the session panel).
    setPlace(
      anchor.top > 220 ? { left, bottom: window.innerHeight - anchor.top + 6 } : { left, top: anchor.bottom + 6 }
    );
  }, [open]);
  useEffect(() => {
    if (!open) return undefined;
    const pointer = (event: PointerEvent) => {
      const target = event.target as Node;
      if (!panel.current?.contains(target) && !chip.current?.contains(target)) setOpen(false);
    };
    const key = (event: globalThis.KeyboardEvent) => {
      if (event.key !== 'Escape') return;
      event.preventDefault();
      event.stopPropagation();
      setOpen(false);
      chip.current?.focus();
    };
    document.addEventListener('pointerdown', pointer, true);
    document.addEventListener('keydown', key, true);
    return () => {
      document.removeEventListener('pointerdown', pointer, true);
      document.removeEventListener('keydown', key, true);
    };
  }, [open]);
  if (count <= 0) return null;
  return (
    <>
      <button
        ref={chip}
        type="button"
        className="studio-kept"
        aria-haspopup="dialog"
        aria-expanded={open}
        aria-label={t('{{count}} kept attachments', { count })}
        onClick={() => setOpen((value) => !value)}
      >
        {items.length > 0 && (
          <span className="studio-kept-stack" aria-hidden="true">
            {items.slice(0, 3).map((item, at) => (
              // biome-ignore lint/suspicious/noArrayIndexKey: a fixed stack of up to three marks in held order
              <span key={at}>
                <KeptThumb item={item} />
              </span>
            ))}
          </span>
        )}
        {t('Kept {{count}}', { count })}
      </button>
      {open &&
        createPortal(
          <div
            ref={panel}
            className="studio-kept-pop"
            role="dialog"
            aria-label={t('Kept attachments')}
            style={place ?? { visibility: 'hidden' }}
          >
            <p className="studio-kept-pop-title">{t('Not used in this mode')}</p>
            {items.map((item, at) => (
              // biome-ignore lint/suspicious/noArrayIndexKey: the rows list the held items in their held order
              <div key={at} className="studio-kept-row">
                <span className="studio-kept-thumb">
                  <KeptThumb item={item} />
                </span>
                <span className="studio-kept-name">{keptLabel(item)}</span>
                {item.way && <span className="studio-kept-way">{item.way}</span>}
              </div>
            ))}
            {onClear && (
              <>
                <hr className="studio-kept-sep" />
                <button
                  type="button"
                  className="studio-kept-clear"
                  onClick={() => {
                    setOpen(false);
                    onClear();
                  }}
                >
                  <X size={16} aria-hidden="true" />
                  {t('Clear kept')}
                </button>
              </>
            )}
          </div>,
          document.body
        )}
    </>
  );
}

/** The mark a slot under a recent file, a work or a file shows: what letting go replaces or swaps. */
export function SlotCue({ action }: { action: StudioDropAction | undefined }) {
  if (action !== 'replace' && action !== 'swap') return null;
  return (
    <span className="studio-slot-over" aria-hidden="true">
      {action === 'replace' ? <RefreshCw size={16} /> : <ArrowLeftRight size={16} />}
      {action === 'replace' ? t('Replace') : t('Swap')}
    </span>
  );
}

/** Keys by content, so a reorder or a removal moves each item instead of repainting another into it; a
 *  repeated item counts its earlier copies. */
export function contentKeys(contents: readonly string[]): string[] {
  const seen = new Map<string, number>();
  return contents.map((content) => {
    const copies = seen.get(content) ?? 0;
    seen.set(content, copies + 1);
    return copies ? `${content}#${copies}` : content;
  });
}

/** The ways the model makes a video, the one in use and how to pick another. */
export interface StudioWayChoice {
  ways: { id: string; label: string }[];
  way: string;
  /** The way changes one video instead of reading pictures. */
  rework: boolean;
  /** The fewest pictures the model takes (`controls.minReferences ?? 0`). */
  minReferences?: number;
  /** The model starts from a picture: its first frame must be set. */
  required: boolean;
  onPick(way: string): void;
}

type StudioWayPlace = 'composer' | 'rail';

/** The ways as tabs over the composer (on a phone the app's own), or a grid in the session panel; a single way offers no
 *  choice. While a
 *  file only another way takes is dragged, that way's tab is marked as the one letting go switches to. */
export function StudioWayPicker({ choice, place }: { choice: StudioWayChoice; place: StudioWayPlace | 'phone' }) {
  const hub = useStudioDrag();
  if (choice.ways.length < 2) return null;
  if (place === 'phone') {
    return <Tabs size="sm" label={t('Video mode')} items={choice.ways} value={choice.way} onChange={choice.onPick} />;
  }
  const next = hub?.source && hub.fit?.fit === 'switch' ? hub.fit.way : '';
  return (
    <div className="studio-ways" data-place={place} role="tablist" aria-label={t('Video mode')}>
      {choice.ways.map((entry) => (
        <button
          key={entry.id}
          type="button"
          role="tab"
          aria-selected={entry.id === choice.way}
          data-next={entry.id === next ? '' : undefined}
          onClick={() => choice.onPick(entry.id)}
        >
          {entry.label}
        </button>
      ))}
    </div>
  );
}

/** The slots the way in use fills. Pinned frames hold their place (an empty required slot blocks Generate);
 *  references read by type in the order they were added, and a rework holds its one video. An empty slot
 *  opens the file picker. */
export function StudioWaySlots({
  choice,
  room,
  references,
  clips,
  keptCount = 0,
  kept = [],
  onClearKept,
  place,
  onAttach,
  onOpenReference,
  onSlotMove,
  onSlotRemove,
}: {
  choice: StudioWayChoice;
  /** How many of each input the way takes. */
  room: StudioRoom;
  /** The pictures in the way's slots (`null` marks an emptied frame slot holding its place). */
  references: (StudioReference | null)[];
  clips: StudioClip[];
  /** Held attachments the current room does not show. */
  keptCount?: number;
  kept?: StudioKeptItem[];
  onClearKept?: () => void;
  place: StudioWayPlace;
  onAttach(target?: StudioSlotTarget): void;
  onOpenReference(reference: StudioReference, index: number): Promise<void>;
  onSlotMove(from: StudioSlotTarget, to: StudioSlotTarget, position?: 'before' | 'after'): void;
  onSlotRemove(target: StudioSlotTarget): void;
}) {
  const drag = useStudioSlotDrops(onSlotMove);
  const nonNullRefs = references.filter((entry): entry is StudioReference => entry !== null);
  const referenceKeys = new Map<StudioReference, string>();
  const keyStrings = contentKeys(nonNullRefs.map((reference) => reference.url));
  for (const [index, reference] of nonNullRefs.entries()) {
    referenceKeys.set(reference, keyStrings[index]);
  }
  const clipKeys = contentKeys(clips.map((clip) => clip.assetId || clip.name));
  const keptChip =
    keptCount > 0 ? [<StudioKeptIndicator key="kept" count={keptCount} items={kept} onClear={onClearKept} />] : [];
  const slots = (layout: 'one' | 'pair' | 'three' | 'four', children: ReactNode[]) => (
    <div className="studio-slots" data-place={place} data-layout={layout} {...drag.strip}>
      {children}
      {drag.menuElement}
    </div>
  );
  const picture = (
    target: StudioSlotTarget,
    reference: StudioReference,
    openIndex: number,
    label: string,
    frame: boolean,
    order: StudioSlotTarget[]
  ) => {
    const entry: StudioSlotEntry = { target, item: { kind: 'image', item: reference }, look: reference.url };
    const cue = drag.cue(target);
    return (
      <span
        key={referenceKeys.get(reference) ?? reference.url}
        className="studio-slot"
        data-tile={frame ? undefined : ''}
        data-target={cue ? '' : undefined}
        data-reordering={drag.isDragging(target) ? 'true' : undefined}
        data-drop-line="column"
        data-drop-position={drag.dropSide(target)}
        {...drag.drag(entry)}
        {...drag.drop(target, true)}
      >
        <button
          type="button"
          className="studio-slot-box"
          aria-label={`${t('Open image')} · ${label}`}
          {...drag.box(entry, order, studioReferenceName(reference, openIndex))}
          onClick={() => {
            if (!drag.justEnded()) void onOpenReference(reference, openIndex);
          }}
        >
          <StudioPicture src={reference.url} input="image" />
          <SlotCue action={cue} />
        </button>
        <button
          type="button"
          className="studio-ref-remove"
          aria-label={t('Remove reference')}
          onClick={() => onSlotRemove(target)}
        >
          <X size={12} aria-hidden="true" />
        </button>
        <span className="studio-slot-label">{label}</span>
      </span>
    );
  };
  const clip = (
    item: StudioClip,
    target: StudioSlotTarget,
    label: string,
    frame: boolean,
    order: StudioSlotTarget[]
  ) => {
    const entry: StudioSlotEntry = {
      target,
      item: item.kind === 'video' ? { kind: 'video', item } : { kind: 'audio', item },
      look: item.poster,
    };
    const cue = drag.cue(target);
    return (
      <span
        key={clipKeys[clips.indexOf(item)]}
        className="studio-slot"
        data-tile={frame ? undefined : ''}
        data-target={cue ? '' : undefined}
        title={item.name}
        data-reordering={drag.isDragging(target) ? 'true' : undefined}
        data-drop-line="column"
        data-drop-position={drag.dropSide(target)}
        {...drag.drag(entry)}
        {...drag.drop(target, true)}
      >
        <button type="button" className="studio-slot-box" aria-label={label} {...drag.box(entry, order, label)}>
          {item.poster && <img className="studio-slot-poster" src={item.poster} alt="" draggable={false} />}
          <StudioInputIcon input={item.kind} />
          {item.seconds ? <span className="studio-slot-time">{studioClock(item.seconds)}</span> : null}
          <SlotCue action={cue} />
        </button>
        <button
          type="button"
          className="studio-ref-remove"
          aria-label={t('Remove clip')}
          onClick={() => onSlotRemove(target)}
        >
          <X size={12} aria-hidden="true" />
        </button>
        <span className="studio-slot-label">{label}</span>
      </span>
    );
  };
  const empty = (key: string, label: string, frame: boolean, target?: StudioSlotTarget, disabled = false) => (
    <button
      key={key}
      type="button"
      className="studio-slot"
      data-empty=""
      data-tile={frame ? undefined : ''}
      data-target={drag.cue(target ?? null) ? '' : undefined}
      data-slot={target ? slotKey(target) : undefined}
      disabled={disabled}
      onClick={() => onAttach(target)}
      {...drag.drop(target ?? null, false)}
    >
      <span className="studio-slot-box">
        <Plus size={16} aria-hidden="true" />
      </span>
      <span className="studio-slot-label">{label}</span>
    </button>
  );

  if (choice.rework) {
    const source = clips.find((entry) => entry.kind === 'video');
    const target: StudioSlotTarget = { kind: 'video', index: 0 };
    return slots('one', [
      source
        ? clip(source, target, t('Source video'), true, [target])
        : empty('source', `${t('Source video')} · ${t('Required')}`, true, target),
      ...keptChip,
    ]);
  }
  if (choice.way === 'first_last_frame') {
    const frames = studioFrameSlots(
      references,
      { minReferences: choice.minReferences ?? (choice.required ? 1 : 0) },
      room
    );
    const firstTarget: StudioSlotTarget = { kind: 'frame', role: 'first' };
    const lastTarget: StudioSlotTarget = { kind: 'frame', role: 'last' };
    const keyframeTargets = frames.keyframes.map(
      (_, index): StudioSlotTarget => ({ kind: 'frame', role: 'keyframe', index })
    );
    const order = room.image <= 1 ? [firstTarget] : [firstTarget, ...keyframeTargets, lastTarget];
    const first = frames.first
      ? picture(firstTarget, frames.first, 0, t('First frame'), true, order)
      : empty(
          'first',
          frames.firstRequired ? `${t('First frame')} · ${t('Required')}` : t('First frame'),
          true,
          firstTarget
        );
    if (room.image <= 1) return slots('one', [first, ...keptChip]);
    const lastOpenIndex = frames.keyframes.length + 1;
    const last = frames.last
      ? picture(lastTarget, frames.last, lastOpenIndex, t('Last frame'), true, order)
      : empty(
          'last',
          frames.lastRequired ? `${t('Last frame')} · ${t('Required')}` : t('Last frame'),
          true,
          lastTarget,
          !frames.first && frames.keyframes.length === 0
        );
    if (room.image === 2) {
      const swap = (
        <button
          key="swap"
          type="button"
          className="studio-slot-swap"
          aria-label={t('Swap first and last')}
          data-tooltip={t('Swap first and last')}
          disabled={!frames.first && !frames.last}
          onClick={() => onSlotMove(firstTarget, lastTarget)}
        >
          <ArrowLeftRight size={16} aria-hidden="true" />
        </button>
      );
      return slots('pair', [first, swap, last, ...keptChip]);
    }
    if (!frames.last && frames.keyframes.length === 0) return slots('three', [first, last, ...keptChip]);
    const keyframes = frames.keyframes.map((entry, at) => {
      const label = t('Keyframe {{count}}', { count: at + 1 });
      const target = keyframeTargets[at];
      return entry
        ? picture(target, entry, at + 1, label, true, order)
        : empty(
            `keyframe-${at}`,
            frames.requiredKeyframes.includes(at) ? `${label} · ${t('Required')}` : label,
            true,
            target
          );
    });
    const more = frames.canAddKeyframe
      ? [empty('keyframe', t('Keyframe'), true, { kind: 'frame', role: 'keyframe', index: frames.keyframes.length })]
      : [];
    return slots('three', [first, ...keyframes, ...more, last, ...keptChip]);
  }
  const videos = clips.filter((entry) => entry.kind === 'video');
  const audios = clips.filter((entry) => entry.kind === 'audio');
  const held = nonNullRefs.length + videos.length + audios.length;
  const capacity = studioRoomSize(room);
  const free =
    held < capacity && (room.image > nonNullRefs.length || room.video > videos.length || room.audio > audios.length);
  const imageOrder = studioSlotTargets('image', nonNullRefs.length);
  const videoOrder = studioSlotTargets('video', videos.length);
  const audioOrder = studioSlotTargets('audio', audios.length);
  return slots('four', [
    ...nonNullRefs.map((entry, index) =>
      picture(imageOrder[index], entry, index, t('Image {{count}}', { count: index + 1 }), false, imageOrder)
    ),
    ...videos.map((entry, index) =>
      clip(entry, videoOrder[index], t('Video {{count}}', { count: index + 1 }), false, videoOrder)
    ),
    ...audios.map((entry, index) =>
      clip(entry, audioOrder[index], t('Audio {{count}}', { count: index + 1 }), false, audioOrder)
    ),
    ...(free ? [empty('add', place === 'composer' ? `${t('Add')} ${held}/${capacity}` : t('Add'), false)] : []),
    ...keptChip,
  ]);
}
