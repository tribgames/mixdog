import {
  type Dispatch,
  type DragEvent,
  type MutableRefObject,
  type RefObject,
  type SetStateAction,
  useCallback,
  useEffect,
  useRef,
} from 'react';

import type { ScmContextMenuItem } from './ScmContextMenu';
import type { StudioModelEntry } from './studio-route-menu-model';
import { t } from './i18n';
import {
  type StudioDragSource,
  type StudioDropFit,
  studioDragInputs,
  studioSlotHolding,
  useStudioDragHub,
} from './studio-attach-drag';
import {
  studioSlotRemove,
  type StudioAttachments,
  type StudioSlotContext,
  type StudioSlotItem,
  type StudioSlotTarget,
} from './studio-attachments';
import type { StudioReference } from './studio-media-types';
import type { StudioActionState } from './studio-pane-asset-routes';
import type { StudioRecentItem } from './studio-pane-references';
import { studioWayLabel } from './studio-pane-support';
import { studioWayFor, studioWayRoom } from './studio-request-options';
import {
  callCapability,
  type MediaAsset,
  type MediaControls,
  type MediaKind,
  type MediaLane,
  type StudioApi,
  type StudioClip,
  type StudioInput,
  type StudioOptions,
} from './studio-support';
import { studioStandsAlone } from './studio-windows';

/** Where the works' originals are on disk, asked for as one is pressed: a drag can carry only what is known as it
 *  starts. A Studio in a window of its own hands a work to a conversation this way, which is in another window. */
function useStudioOriginalPaths(api: StudioApi, active: boolean): (assetId: string) => string {
  const paths = useRef(new Map<string, string>());
  useEffect(() => {
    if (!active || !studioStandsAlone()) return undefined;
    const pressed = ({ target }: PointerEvent) => {
      const tile = target instanceof Element ? target.closest<HTMLElement>('.studio-tile[data-studio-asset-id]') : null;
      const id = tile?.dataset.studioAssetId;
      if (!id || paths.current.has(id)) return;
      void callCapability(api, 'resolveMediaFile', [id, { variant: 'original' }]).then(
        (answer) => {
          const file = answer as { available?: unknown; path?: unknown } | null;
          if (file?.available === true && typeof file.path === 'string') paths.current.set(id, file.path);
        },
        () => undefined
      );
    };
    window.addEventListener('pointerdown', pressed, true);
    return () => window.removeEventListener('pointerdown', pressed, true);
  }, [active, api]);
  return useCallback((assetId) => paths.current.get(assetId) ?? '', []);
}

export function useStudioPaneDrag({
  active,
  activeModel,
  api,
  addDroppedFiles,
  addItems,
  assets,
  assetUrl,
  controls,
  kind,
  lane,
  localTransport,
  modelEntries,
  openAsset,
  openDetail,
  options,
  railHost,
  referenceActionState,
  rememberRecent,
  saveAsset,
  setAttachments,
  slotContextRef,
  studioRootRef,
  takeAsReference,
  thumbs,
  way,
}: {
  active: boolean;
  activeModel: string;
  api: StudioApi;
  addDroppedFiles: (transfer: DataTransfer, target?: StudioSlotTarget | null) => Promise<void>;
  addItems: (entries: StudioSlotItem<StudioReference>[], target?: StudioSlotTarget | null) => unknown;
  assets: readonly MediaAsset[];
  assetUrl: (assetId: string, variant: string) => string;
  controls: MediaControls;
  kind: MediaKind;
  lane: MediaLane | null;
  localTransport: boolean;
  modelEntries: readonly StudioModelEntry[];
  openAsset: (asset: MediaAsset) => Promise<void>;
  openDetail: (asset: MediaAsset) => void;
  options: StudioOptions;
  railHost: HTMLElement | null;
  referenceActionState: (asset: Pick<MediaAsset, 'id' | 'kind'>) => StudioActionState;
  rememberRecent: (items: readonly StudioRecentItem[]) => void;
  saveAsset: (asset: MediaAsset) => Promise<void>;
  setAttachments: Dispatch<SetStateAction<StudioAttachments<StudioReference>>>;
  slotContextRef: MutableRefObject<StudioSlotContext>;
  studioRootRef: RefObject<HTMLDivElement | null>;
  takeAsReference: (asset: MediaAsset, target?: StudioSlotTarget | null) => Promise<void>;
  thumbs: Record<string, string>;
  way: string;
}) {
  // What a dragged or recent file meets: the way in use, the way letting go switches to, or the reason it
  // stays out.
  const modelName =
    modelEntries.find((entry) => entry.lane === lane?.id && entry.model === activeModel)?.label || activeModel;
  const refusalOf = (input: StudioInput) => {
    if (input === 'image') return t("{{model}} doesn't support images", { model: modelName });
    return input === 'video'
      ? t("{{model}} doesn't support videos", { model: modelName })
      : t("{{model}} doesn't support audio", { model: modelName });
  };
  const fitOf = (source: StudioDragSource): StudioDropFit | null => {
    // Files known only once dropped are let in; the drop decides what joins and says what stays out.
    if (source.from === 'files' && source.unknown) return { fit: 'here' };
    const inputs = studioDragInputs(source);
    if (!inputs.length) {
      return source.from === 'files' && source.other
        ? { fit: 'refuse', reason: t("{{model}} doesn't support this file", { model: modelName }) }
        : null;
    }
    const target = studioWayFor(controls, kind, options, inputs);
    if (target === null) return { fit: 'refuse', reason: refusalOf(inputs[0]) };
    const fit: StudioDropFit =
      target === way ? { fit: 'here' } : { fit: 'switch', way: target, label: studioWayLabel(controls, target) };
    // A work Use as reference refuses (already attached, no room), and a recent file or files with no room left for
    // any kind they carry, are refused the same way while dragged; refused only for room, they still replace a held
    // one of their kind in the way in use.
    // Files stand for the kinds the way takes; the rest stay out on the drop.
    const targetRoom = studioWayRoom(controls, kind, target);
    const states =
      source.from === 'asset'
        ? [referenceActionState(source.asset)]
        : inputs.filter((input) => targetRoom[input] > 0).map((input) => referenceActionState({ id: '', kind: input }));
    if (states.some((state) => state.enabled || state.busy)) return fit;
    const [state] = states;
    return state.full && fit.fit === 'here'
      ? { fit: 'here', full: state.reason }
      : { fit: 'refuse', reason: state.reason };
  };
  const recentRefusal = (input: StudioInput) =>
    studioWayFor(controls, kind, options, [input]) === null ? refusalOf(input) : null;

  const originalPath = useStudioOriginalPaths(api, active);
  const { hub: dragHub, ghost: dragGhost } = useStudioDragHub({
    active,
    within: (node) => Boolean(studioRootRef.current?.contains(node) || railHost?.contains(node)),
    fitOf,
    onPlace: (entry, target) => void addItems([entry], target),
    onAsset: (asset, target) => void takeAsReference(asset, target),
    onFiles: (transfer, target) => void addDroppedFiles(transfer, target),
    // Only this computer's media lane serves a work's original to a drop outside the app.
    originalUrl: (assetId) => (localTransport ? assetUrl(assetId, 'original') : ''),
    originalPath,
    // Dragged out of the slots: its slot stays empty and it leads the recent files. Only the item dragged
    // leaves, wherever an add during the drag put it.
    onRemove: (target, item) => {
      setAttachments((current) => {
        const holding = studioSlotHolding(current, target, item);
        return holding ? studioSlotRemove(current, slotContextRef.current, holding).state : current;
      });
      rememberRecent([item]);
    },
  });

  // A clip attached from the gallery: its work opens in the detail view and saves from its original.
  const workMenu = (clip: StudioClip): ScmContextMenuItem[] => {
    const listed = assets.find((entry) => entry.id === clip.assetId);
    const asset: MediaAsset = listed ?? {
      id: clip.assetId ?? '',
      kind: clip.kind,
      lane: '',
      model: '',
      prompt: clip.name,
      mime: clip.mime,
      bytes: 0,
      createdAt: 0,
    };
    return [
      {
        id: 'open',
        label: t('Open'),
        onSelect: () => (listed ? openDetail(asset) : void openAsset(asset)),
      },
      { id: 'save', label: t('Save file as…'), onSelect: () => void saveAsset(asset) },
    ];
  };

  const dragTile = (event: DragEvent<HTMLElement>, asset: MediaAsset) => {
    // A picture's own drag data would read as a file from outside.
    event.dataTransfer.clearData();
    const look = asset.kind === 'audio' ? undefined : thumbs[asset.id] || assetUrl(asset.id, 'thumb');
    dragHub.begin(event, { from: 'asset', asset, look });
  };

  return { dragGhost, dragHub, dragTile, recentRefusal, workMenu };
}
