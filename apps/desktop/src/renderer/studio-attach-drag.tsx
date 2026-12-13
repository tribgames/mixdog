// Dragging toward the Studio's slots: a slot's own item, a recent file, a gallery work or a file from outside.
// One hub per pane knows what is dragged, whether the model takes it, which slot is under the pointer and what
// letting go there does; the composer, the session panel and the gallery reach it through context.
import { ArrowLeftRight, AudioLines, Ban, Film, ImageIcon, Minus, Plus, RefreshCw } from 'lucide-react';
import {
  createContext,
  type DragEvent,
  type ReactNode,
  type RefObject,
  useCallback,
  useContext,
  useEffect,
  useMemo,
  useRef,
  useState,
} from 'react';
import { createPortal } from 'react-dom';
import type { AttachmentOpenFile } from './attachment-context-menu';
import { dataTransferHasDroppableFiles, MIXDOG_ABSOLUTE_PATHS_MIME, MIXDOG_PROJECT_PATHS_MIME } from './file-drag';
import { t } from './i18n';
import { MarkdownOpenFileContext } from './MarkdownLink';
import type { ScmContextMenuItem } from './ScmContextMenu';
import {
  type StudioAttachments,
  type StudioSlotItem,
  type StudioSlotTarget,
  studioSlotOccupant,
} from './studio-attachments';
import type { StudioReference } from './studio-media-types';
import { namedFileType, studioMediaExtension } from './studio-pane-support';
import type { MediaAsset, StudioClip, StudioInput } from './studio-support';

/** What is dragged toward the slots. */
export type StudioDragSource =
  | { from: 'slot'; target: StudioSlotTarget; item: StudioSlotItem<StudioReference>; look?: string }
  | { from: 'recent'; item: StudioSlotItem<StudioReference>; look?: string }
  | { from: 'asset'; asset: MediaAsset; look?: string }
  /** Files from outside: the kinds their types name, whether any names another kind of file, and whether any
   *  is known only once dropped (a type that names nothing, or a path the app's file tree names). */
  | { from: 'files'; inputs: StudioInput[]; other: boolean; unknown: boolean };

type OwnDragSource = Exclude<StudioDragSource, { from: 'files' }>;

/** Whether the model takes what is dragged: in the way in use, after switching to another way, or not at all.
 *  `full`: the way in use takes it only in place of a held one, and why it cannot join beside them. */
export type StudioDropFit =
  | { fit: 'here'; full?: string }
  | { fit: 'switch'; way: string; label: string }
  | { fit: 'refuse'; reason: string };

/** What letting go does where the pointer is. */
export type StudioDropAction = 'put' | 'replace' | 'swap' | 'reorder' | 'add' | 'remove' | 'refuse';

/** Whether dropping outside a filled slot is refused: no way takes it, or the active way has no room left. */
export function studioDropRefusedAnywhere(fit: StudioDropFit | null): boolean {
  return fit?.fit === 'refuse' || (fit?.fit === 'here' && Boolean(fit.full));
}

/** The kinds of input a drag carries. */
export function studioDragInputs(source: StudioDragSource): StudioInput[] {
  if (source.from === 'files') return source.inputs;
  return [source.from === 'asset' ? source.asset.kind : source.item.kind];
}

export function sameSlotTarget(a: StudioSlotTarget, b: StudioSlotTarget): boolean {
  if (a.kind !== b.kind) return false;
  if (a.kind === 'frame' && b.kind === 'frame') {
    if (a.role !== b.role) return false;
    return a.role !== 'keyframe' || b.role !== 'keyframe' || a.index === b.index;
  }
  return 'index' in a && 'index' in b && a.index === b.index;
}

/** What letting `source` go on a slot does: `target` null is the slot that adds to the next open one. */
export function studioSlotAction(
  source: StudioDragSource | { from: 'slot'; target: StudioSlotTarget },
  target: StudioSlotTarget | null,
  filled: boolean,
  fit: StudioDropFit | null
): StudioDropAction | null {
  if (source.from === 'slot') {
    const from = source.target;
    if (!target || from.kind !== target.kind || sameSlotTarget(from, target)) return null;
    if (target.kind !== 'frame') return 'reorder';
    return filled ? 'swap' : 'put';
  }
  if (fit?.fit !== 'here' || (fit.full && !filled)) return null;
  if (!target) return 'put';
  const input: StudioInput = target.kind === 'frame' ? 'image' : target.kind;
  // Files known only once dropped can be aimed at any slot; the drop decides what joins.
  const unknown = source.from === 'files' && source.unknown;
  if (!unknown && !studioDragInputs(source).includes(input)) return null;
  return filled ? 'replace' : 'put';
}

/** Where `item` sits in `state` now: `target` while it still holds it, else the slot of its kind that does
 *  (null: no slot holds it any more). */
export function studioSlotHolding(
  state: StudioAttachments<StudioReference>,
  target: StudioSlotTarget,
  item: StudioSlotItem<StudioReference>
): StudioSlotTarget | null {
  const key = item.kind === 'image' ? item.item.base64 : item.item.assetId || item.item.base64 || '';
  if (!key) return null;
  let places: StudioSlotTarget[];
  if (target.kind === 'frame') {
    places = [
      { kind: 'frame', role: 'first' },
      { kind: 'frame', role: 'last' },
      ...state.pictures.map((_, index): StudioSlotTarget => ({ kind: 'frame', role: 'keyframe', index })),
    ];
  } else {
    const list = target.kind === 'image' ? state.pictures : target.kind === 'video' ? state.videos : state.audios;
    places = list.map((_, index): StudioSlotTarget => ({ kind: target.kind, index }));
  }
  return [target, ...places].find((place) => studioSlotOccupant(state, place) === key) ?? null;
}

/** The drag data of a recent file or a gallery work dragged toward the slots. */
const STUDIO_ITEM_TYPE = 'application/x-mixdog-studio-item';

/** Whether a drag carries an item a Studio pane started; files from outside never do. */
function carriesStudioItem(transfer: DataTransfer | null): boolean {
  return Array.from(transfer?.types ?? []).includes(STUDIO_ITEM_TYPE);
}

function mimeInput(type: string): StudioInput | null {
  if (type.startsWith('image/')) return 'image';
  if (type.startsWith('video/')) return 'video';
  return type.startsWith('audio/') ? 'audio' : null;
}

/** Outside files as their types name them while they are dragged (names and bytes come only on the drop). */
function draggedFiles(transfer: DataTransfer): StudioDragSource {
  const inputs = new Set<StudioInput>();
  let other = false;
  const types = Array.from(transfer.types ?? []);
  let unknown = types.includes(MIXDOG_PROJECT_PATHS_MIME) || types.includes(MIXDOG_ABSOLUTE_PATHS_MIME);
  let files = 0;
  for (const item of Array.from(transfer.items ?? [])) {
    if (item.kind !== 'file') continue;
    files += 1;
    const type = namedFileType(item.type);
    const input = mimeInput(type);
    if (input) inputs.add(input);
    else if (type) other = true;
    else unknown = true;
  }
  if (!files && types.includes('Files')) unknown = true;
  return { from: 'files', inputs: [...inputs], other, unknown };
}

/** A file name the drop target can write: no path, drive or reserved characters. */
function outFileName(name: string): string {
  return (
    Array.from(name, (char) => (char < ' ' || '\\/:*?"<>|'.includes(char) ? '_' : char))
      .join('')
      .trim() || 'file'
  );
}

/** Chromium's drag-out payload (`DownloadURL`: `mime:name:url`) for what the Studio itself holds: a picture's or a
 *  picked clip's bytes as a data URL, or a work's original as the Studio's media lane serves it (`originalUrl`, ''
 *  where the lane is not this computer's). Dropped in a file manager or another app, it lands there as a file;
 *  inside the app the drag stays the Studio's own. */
export function studioDragOut(source: OwnDragSource, originalUrl: (assetId: string) => string): string {
  const out = (mime: string, name: string, url: string) => (url ? `${mime}:${outFileName(name)}:${url}` : '');
  if (source.from === 'asset') {
    const { asset } = source;
    return out(asset.mime, `mixdog-${asset.id}.${studioMediaExtension(asset.mime, asset.kind)}`, originalUrl(asset.id));
  }
  const entry = source.item;
  if (entry.kind === 'image') {
    const { mime, url } = entry.item;
    return out(mime, `reference.${studioMediaExtension(mime, 'image')}`, url.startsWith('data:') ? url : '');
  }
  const clip = entry.item;
  if (clip.assetId) {
    return out(
      clip.mime,
      `mixdog-${clip.assetId}.${studioMediaExtension(clip.mime, clip.kind)}`,
      originalUrl(clip.assetId)
    );
  }
  const name = /\.[a-z0-9]+$/i.test(clip.name)
    ? clip.name
    : `${clip.name || clip.kind}.${studioMediaExtension(clip.mime, clip.kind)}`;
  return out(clip.mime, name, clip.base64 ? `data:${clip.mime};base64,${clip.base64}` : '');
}

let blankImage: HTMLImageElement | null = null;

/** The drag's own picture stays out of sight: the ghost below follows the pointer and says what letting go does. */
function hideDragImage(transfer: DataTransfer): void {
  if (!blankImage) {
    blankImage = document.createElement('img');
    blankImage.src = 'data:image/gif;base64,R0lGODlhAQABAIAAAAAAAP///yH5BAEAAAAALAAAAAABAAEAAAIBRAA7';
  }
  transfer.setDragImage(blankImage, 0, 0);
}

export interface StudioDragHub {
  source: StudioDragSource | null;
  fit: StudioDropFit | null;
  /** The slot under the pointer (null: no one slot) and what letting go there does. */
  over: { target: StudioSlotTarget | null; action: StudioDropAction } | null;
  /** What this drag event carries: the drag started here, a copy of one another pane started, or files from
   *  outside. */
  sense(event: DragEvent<HTMLElement>): StudioDragSource | null;
  /** Whether the model takes `source` now (`fit` follows a render behind the event that sensed it). */
  fitFor(source: StudioDragSource): StudioDropFit | null;
  /** Starts dragging an item of the Studio's own. */
  begin(event: DragEvent<HTMLElement>, source: OwnDragSource): void;
  /** Marks this drag event's spot and what letting go there does. */
  mark(target: StudioSlotTarget | null, action: StudioDropAction | null): void;
  /** Lets go of a recent file, a work or files on `target` (null: the next open slot). */
  drop(event: DragEvent<HTMLElement>, target: StudioSlotTarget | null): void;
  /** Handlers for a place where a recent file or a work joins the next open slot (the composer). */
  anywhere: {
    onDragOver(event: DragEvent<HTMLElement>): void;
    onDrop(event: DragEvent<HTMLElement>): void;
  };
}

const StudioDragContext = createContext<StudioDragHub | null>(null);

/** The menu of a clip attached from the gallery, which a slot holds by its work's id alone. */
export const StudioWorkMenuContext = createContext<((clip: StudioClip) => ScmContextMenuItem[]) | null>(null);

/** The pane's drag hub, its works' menu and the app's editor a picked attachment opens in, for the slots under
 *  it. */
export function StudioSlotsProvider({
  hub,
  workMenu,
  openFile,
  children,
}: {
  hub: StudioDragHub;
  workMenu: (clip: StudioClip) => ScmContextMenuItem[];
  openFile?: AttachmentOpenFile;
  children: ReactNode;
}) {
  return (
    <MarkdownOpenFileContext.Provider value={openFile ?? null}>
      <StudioDragContext.Provider value={hub}>
        <StudioWorkMenuContext.Provider value={workMenu}>{children}</StudioWorkMenuContext.Provider>
      </StudioDragContext.Provider>
    </MarkdownOpenFileContext.Provider>
  );
}

export function useStudioDrag(): StudioDragHub | null {
  return useContext(StudioDragContext);
}

function sameOver(a: StudioDragHub['over'], b: StudioDragHub['over']): boolean {
  if (!a || !b) return a === b;
  if (a.action !== b.action) return false;
  if (!a.target || !b.target) return a.target === b.target;
  return sameSlotTarget(a.target, b.target);
}

/** The item a pane's hub is dragging: another pane's hub reads it as a copy to attach, and relays to the owner what
 *  letting go there does, which the owner's ghost says and which keeps the owner from taking the item out. */
let started: {
  source: OwnDragSource;
  mark: StudioDragHub['mark'];
  relay(action: StudioDropAction | null): void;
} | null = null;

/** The pane's drag hub and the ghost that follows the pointer while one of its own items is dragged. */
export function useStudioDragHub({
  active,
  within,
  fitOf,
  onPlace,
  onAsset,
  onFiles,
  onRemove,
  originalUrl = () => '',
}: {
  active: boolean;
  /** Whether `node` is part of this pane: its root or its session panel. */
  within(node: Node): boolean;
  fitOf(source: StudioDragSource): StudioDropFit | null;
  onPlace(item: StudioSlotItem<StudioReference>, target: StudioSlotTarget | null): void;
  onAsset(asset: MediaAsset, target: StudioSlotTarget | null): void;
  onFiles(transfer: DataTransfer, target: StudioSlotTarget | null): void;
  /** An item dragged out of the slots and let go. */
  onRemove(target: StudioSlotTarget, item: StudioSlotItem<StudioReference>): void;
  /** A work's original on the Studio's media lane, for dragging it out of the app; '' offers none. */
  originalUrl?: (assetId: string) => string;
}): { hub: StudioDragHub; ghost: ReactNode } {
  const [source, setSource] = useState<StudioDragSource | null>(null);
  /** The drag started in this pane, which alone shows its ghost. */
  const [own, setOwn] = useState(false);
  const [over, setOver] = useState<StudioDragHub['over']>(null);
  /** The pointer is over this pane: an own drag goes on elsewhere, and what this pane says of it stays here. */
  const [here, setHere] = useState(false);
  /** What another pane says letting go there does with this pane's own item. */
  const [relayed, setRelayed] = useState<StudioDropAction | null>(null);
  const sourceRef = useRef(source);
  const ownRef = useRef(own);
  const marked = useRef(false);
  /** Another pane spoke for this drag event; `overElsewhere`: it did for the last one, so letting go is its own. */
  const relayedNow = useRef<{ action: StudioDropAction | null } | null>(null);
  const overElsewhere = useRef(false);
  const ghostRef = useRef<HTMLDivElement>(null);
  const handlers = useRef({ within, fitOf, onPlace, onAsset, onFiles, onRemove, originalUrl });
  handlers.current = { within, fitOf, onPlace, onAsset, onFiles, onRemove, originalUrl };
  const settle = useCallback((next: StudioDragSource | null, owned = false) => {
    sourceRef.current = next;
    ownRef.current = owned;
    setSource(next);
    setOwn(owned);
    if (!next) {
      setOver(null);
      setRelayed(null);
      overElsewhere.current = false;
    }
  }, []);
  const mark = useCallback((target: StudioSlotTarget | null, action: StudioDropAction | null) => {
    marked.current = true;
    const next = action ? { target, action } : null;
    setOver((current) => (sameOver(current, next) ? current : next));
    if (started && started.mark !== mark && sourceRef.current && !ownRef.current) started.relay(action);
  }, []);
  const relay = useCallback((action: StudioDropAction | null) => {
    relayedNow.current = { action };
  }, []);
  const sense = useCallback(
    (event: { dataTransfer: DataTransfer | null }) => {
      if (sourceRef.current) return sourceRef.current;
      if (started && started.mark !== mark && carriesStudioItem(event.dataTransfer)) {
        const theirs = started.source;
        // A slot's item from another pane joins this one as a copy; its own pane keeps it.
        const copy: StudioDragSource =
          theirs.from === 'slot' ? { from: 'recent', item: theirs.item, look: theirs.look } : theirs;
        settle(copy);
        return copy;
      }
      if (!event.dataTransfer || !dataTransferHasDroppableFiles(event.dataTransfer)) return null;
      const files = draggedFiles(event.dataTransfer);
      settle(files);
      return files;
    },
    [mark, settle]
  );
  const fitFor = useCallback(
    (next: StudioDragSource) => (next.from === 'slot' ? null : handlers.current.fitOf(next)),
    []
  );
  const fit = useMemo(
    () => (source && source.from !== 'slot' && (!own || here) ? fitOf(source) : null),
    [fitOf, here, own, source]
  );
  const place = useCallback((point: { clientX: number; clientY: number }) => {
    const ghost = ghostRef.current;
    if (!ghost || (point.clientX === 0 && point.clientY === 0)) return;
    ghost.style.transform = `translate(${point.clientX - 10}px, ${point.clientY - 8}px)`;
    ghost.style.visibility = 'visible';
  }, []);

  useEffect(() => {
    if (!active) return undefined;
    const inPane = (target: EventTarget | null) => target instanceof window.Node && handlers.current.within(target);
    // Before any place has its say: a drag this pane did not start is its own only while the pointer is over the
    // pane, so what is dragged over another pane, or on its way to one, leaves this one as it is. Over this pane
    // another pane's item is this pane's to answer for: nothing takes it here unless a place says so.
    const onDragOverFirst = (event: globalThis.DragEvent) => {
      const inside = inPane(event.target);
      if (ownRef.current) {
        setHere(inside);
        return;
      }
      if (!inside) {
        if (sourceRef.current) settle(null);
        return;
      }
      const current = sense(event);
      if (current && current.from !== 'files' && started) started.relay('refuse');
    };
    // After the slots and the composer had their say: a slot's item over no place that takes it leaves the slots.
    const onDragOver = (event: globalThis.DragEvent) => {
      const current = sourceRef.current;
      const spotted = marked.current;
      const elsewhere = relayedNow.current;
      marked.current = false;
      relayedNow.current = null;
      if (!current) return;
      overElsewhere.current = Boolean(elsewhere);
      setRelayed(elsewhere ? elsewhere.action : null);
      // Over another pane what it says stands: nothing is taken out of this one.
      if (current.from === 'slot' && !event.defaultPrevented && !elsewhere) {
        event.preventDefault();
        if (event.dataTransfer) event.dataTransfer.dropEffect = 'move';
        mark(null, 'remove');
        marked.current = false;
      } else if (!spotted) {
        setOver(null);
      }
      place(event);
    };
    const onDrop = (event: globalThis.DragEvent) => {
      const current = sourceRef.current;
      if (current?.from === 'slot' && !event.defaultPrevented && !overElsewhere.current) {
        event.preventDefault();
        handlers.current.onRemove(current.target, current.item);
      }
      settle(null);
    };
    // Each element entered is left again: files or another pane's item dragged out of the window leave every one
    // of them, and may end out there unseen.
    let depth = 0;
    const onDragEnter = () => {
      depth += 1;
    };
    const onDragLeave = () => {
      depth = Math.max(0, depth - 1);
      if (!depth && sourceRef.current && !ownRef.current) settle(null);
    };
    const onDragEnd = () => {
      if (started?.mark === mark) started = null;
      settle(null);
    };
    // Files let go anywhere, a place that stops the drop included, end this drag: the next one is sensed anew.
    // The Studio's own drop reads them again from the event.
    const onDropped = () => {
      depth = 0;
      if (sourceRef.current?.from === 'files') settle(null);
      // What is let go may leave its place before its dragend, which then never arrives: once this drop is
      // handled, the item no longer stands for a drag this pane started.
      const ended = started;
      if (ended?.mark === mark) {
        window.setTimeout(() => {
          if (started === ended) started = null;
        }, 0);
      }
    };
    window.addEventListener('dragover', onDragOverFirst, true);
    window.addEventListener('dragover', onDragOver);
    window.addEventListener('drop', onDrop);
    window.addEventListener('drop', onDropped, true);
    window.addEventListener('dragenter', onDragEnter, true);
    window.addEventListener('dragleave', onDragLeave, true);
    window.addEventListener('dragend', onDragEnd, true);
    return () => {
      window.removeEventListener('dragover', onDragOverFirst, true);
      window.removeEventListener('dragover', onDragOver);
      window.removeEventListener('drop', onDrop);
      window.removeEventListener('drop', onDropped, true);
      window.removeEventListener('dragenter', onDragEnter, true);
      window.removeEventListener('dragleave', onDragLeave, true);
      window.removeEventListener('dragend', onDragEnd, true);
      if (started?.mark === mark) started = null;
    };
  }, [active, mark, place, sense, settle]);

  const hub = useMemo<StudioDragHub>(() => {
    const takesAnywhere = (event: DragEvent<HTMLElement>) => {
      const current = sense(event);
      return current && current.from !== 'slot' && current.from !== 'files' && !event.defaultPrevented ? current : null;
    };
    // Only a slot that already holds one of its kind takes an item the way has no room left for.
    const refusedAnywhere = (current: StudioDragSource) => studioDropRefusedAnywhere(fitFor(current));
    const drop = (event: DragEvent<HTMLElement>, target: StudioSlotTarget | null) => {
      const current = sense(event);
      if (!current) return;
      event.preventDefault();
      event.stopPropagation();
      // What no way of the model takes stays out.
      if (fitFor(current)?.fit !== 'refuse') {
        if (current.from === 'recent') handlers.current.onPlace(current.item, target);
        else if (current.from === 'asset') handlers.current.onAsset(current.asset, target);
        else if (current.from === 'files') handlers.current.onFiles(event.dataTransfer, target);
      }
      settle(null);
    };
    return {
      source,
      fit,
      over,
      sense,
      fitFor,
      mark,
      drop,
      begin(event, next) {
        const out = studioDragOut(next, handlers.current.originalUrl);
        // A slot's item moves among the slots; another pane or a file manager takes a copy.
        event.dataTransfer.effectAllowed = next.from === 'slot' ? 'copyMove' : 'copy';
        if (out) event.dataTransfer.setData('DownloadURL', out);
        event.dataTransfer.setData(STUDIO_ITEM_TYPE, next.from);
        hideDragImage(event.dataTransfer);
        started = { source: next, mark, relay };
        settle(next, true);
        setHere(true);
        place(event);
      },
      anywhere: {
        onDragOver(event) {
          const current = takesAnywhere(event);
          if (!current) return;
          if (refusedAnywhere(current)) {
            mark(null, 'refuse');
            return;
          }
          event.preventDefault();
          event.dataTransfer.dropEffect = 'copy';
          mark(null, 'add');
        },
        onDrop(event) {
          const current = takesAnywhere(event);
          if (current && !refusedAnywhere(current)) drop(event, null);
        },
      },
    };
  }, [fit, fitFor, mark, over, place, relay, sense, settle, source]);

  const ghost =
    source && own && source.from !== 'files'
      ? createPortal(
          <StudioDragGhost ghostRef={ghostRef} source={source} action={relayed ?? over?.action ?? null} />,
          document.body
        )
      : null;
  return { hub, ghost };
}

const BADGES: Partial<Record<StudioDropAction, { icon: ReactNode; danger?: boolean }>> = {
  put: { icon: <Plus aria-hidden="true" /> },
  add: { icon: <Plus aria-hidden="true" /> },
  replace: { icon: <RefreshCw aria-hidden="true" /> },
  swap: { icon: <ArrowLeftRight aria-hidden="true" /> },
  remove: { icon: <Minus aria-hidden="true" />, danger: true },
  refuse: { icon: <Ban aria-hidden="true" />, danger: true },
};

export function StudioInputIcon({ input, size = 16 }: { input: StudioInput; size?: number }) {
  if (input === 'video') return <Film size={size} aria-hidden="true" />;
  if (input === 'audio') return <AudioLines size={size} aria-hidden="true" />;
  return <ImageIcon size={size} aria-hidden="true" />;
}

export function StudioDragGhost({
  ghostRef,
  source,
  action,
}: {
  ghostRef: RefObject<HTMLDivElement | null>;
  source: OwnDragSource;
  action: StudioDropAction | null;
}) {
  const badge = action ? BADGES[action] : undefined;
  return (
    <div
      ref={ghostRef}
      className="studio-drag-ghost"
      data-small={source.from === 'slot' ? '' : undefined}
      aria-hidden="true"
    >
      {source.look ? (
        <img src={source.look} alt="" draggable={false} />
      ) : (
        <StudioInputIcon input={studioDragInputs(source)[0]} />
      )}
      {badge && (
        <span className="studio-drag-badge" data-tone={badge.danger ? 'danger' : undefined}>
          {badge.icon}
        </span>
      )}
      {action === 'remove' && <span className="studio-drag-say">{t('Drop to remove')}</span>}
    </div>
  );
}

/** While a file is dragged that the way in use does not take: the way letting go switches to, or why it stays out. */
export function StudioDropNote() {
  const hub = useStudioDrag();
  const fit = hub?.fit;
  if (!hub?.source || !fit || (fit.fit === 'here' && !fit.full)) return null;
  const input = studioDragInputs(hub.source)[0];
  return (
    <p className="studio-drop-note" data-tone={fit.fit === 'switch' ? 'info' : 'danger'} role="status">
      {fit.fit === 'switch' ? (
        <>
          {input ? <StudioInputIcon input={input} size={12} /> : null}
          {t('Drop to switch to {{way}}', { way: fit.label })}
        </>
      ) : (
        <>
          <Ban size={12} aria-hidden="true" />
          {fit.fit === 'here' ? fit.full : fit.reason}
        </>
      )}
    </p>
  );
}
