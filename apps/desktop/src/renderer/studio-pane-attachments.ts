import { useCallback, useEffect, useMemo, useRef, useState, type Dispatch, type SetStateAction } from 'react';

import { t } from './i18n';
import {
  EMPTY_STUDIO_ATTACHMENTS,
  studioAllAttachments,
  studioFitAttachments,
  studioKeptCount,
  studioMergeAttachments,
  studioShownAttachments,
  studioShowsClip,
  studioShowsPicture,
  studioSlotClearKept,
  studioSlotMove,
  studioSlotRemove,
  type StudioAttachments,
  type StudioSavedSlots,
  type StudioSlotContext,
  type StudioSlotTarget,
} from './studio-attachments';
import { studioMissingText } from './studio-composer-notice';
import type { StudioReferenceStore } from './studio-draft-cache';
import type { StudioReference } from './studio-media-types';
import { type StudioRecentItem, useStudioDraftReferences } from './studio-pane-references';
import { studioWayLabel } from './studio-pane-support';
import type { StudioKeptItem, StudioWayChoice } from './studio-reference-ways';
import {
  studioPickWay,
  studioVideoWay,
  studioVideoWays,
  studioWayReworks,
  studioWayRoom,
} from './studio-request-options';
import type { MediaControls, MediaKind, MediaLane, StudioClip, StudioOptions } from './studio-support';
import { useComposerNotice } from './use-composer-notice';
import { useUnsentInput } from './use-unsent-input';

export function useStudioPaneAttachments({
  active,
  activeModel,
  arrived = null,
  assetUrl,
  controls,
  kind,
  lane,
  options,
  referenceStore,
  setOptions,
  thumbs,
}: {
  active: boolean;
  activeModel: string;
  /** What another window's pane held; it stands for the stored draft. */
  arrived?: StudioAttachments<StudioReference> | null;
  assetUrl: (assetId: string, variant: string) => string;
  controls: MediaControls;
  kind: MediaKind;
  lane: MediaLane | null;
  options: StudioOptions;
  referenceStore?: StudioReferenceStore;
  setOptions: Dispatch<SetStateAction<StudioOptions>>;
  thumbs: Record<string, string>;
}) {
  // Pictures, videos and audio clips shared across kinds, models and ways.
  const [attachments, setAttachments] = useState<StudioAttachments<StudioReference>>(
    () => arrived ?? EMPTY_STUDIO_ATTACHMENTS
  );
  const fileInput = useRef<HTMLInputElement>(null);

  // A video is made one way at a time; switching kind, model or way keeps every attachment and only
  // re-partitions what fits into the active slots versus what stays kept out of sight.
  const way = studioVideoWay(controls, kind, options);
  const room = studioWayRoom(controls, kind, way);
  const rework = studioWayReworks(controls, way);
  const slotContext: StudioSlotContext = { room, way, rework };
  const slotContextRef = useRef(slotContext);
  slotContextRef.current = slotContext;
  const roomKey = `${kind}|${lane?.id || ''}|${activeModel}|${way}|${rework ? 1 : 0}|${room.image}|${room.video}|${room.audio}|${room.total ?? ''}`;
  const [fittedKey, setFittedKey] = useState(roomKey);
  let currentAttachments = attachments;
  if (fittedKey !== roomKey) {
    currentAttachments = studioFitAttachments(attachments, slotContext);
    setFittedKey(roomKey);
    setAttachments(currentAttachments);
  }
  const applyStateRef = useRef({ attachments: currentAttachments, controls, kind, options });
  applyStateRef.current = { attachments: currentAttachments, controls, kind, options };
  const allHeld = useMemo(() => studioAllAttachments(currentAttachments), [currentAttachments]);
  // The stored draft leaves out what is too large for it.
  useUnsentInput(() => allHeld.references.length > 0 || allHeld.clips.length > 0);
  const shown = useMemo(() => studioShownAttachments(currentAttachments), [currentAttachments]);
  const keptCount = studioKeptCount(currentAttachments);
  const missing = studioMissingText(controls, way, {
    references: currentAttachments.pictures,
    clips: shown.clips,
  });
  // A studio video shows the gallery's still of it.
  const withPoster = useCallback(
    (clip: StudioClip): StudioClip => {
      if (clip.kind !== 'video' || clip.poster || !clip.assetId) return clip;
      const poster = thumbs[clip.assetId] || assetUrl(clip.assetId, 'thumb');
      return poster ? { ...clip, poster } : clip;
    },
    [assetUrl, thumbs]
  );
  const displayClips = useMemo(() => shown.clips.map(withPoster), [shown.clips, withPoster]);
  const hydrateAttachments = useCallback(
    (cachedRefs: StudioReference[], cachedClips: StudioClip[], saved: StudioSavedSlots) => {
      setAttachments((current) =>
        studioMergeAttachments(current, cachedRefs, cachedClips, slotContextRef.current, saved)
      );
    },
    []
  );
  const { showNotice } = useComposerNotice();
  const announceUnsaved = useCallback(
    () => showNotice(t("Large files aren't kept after a restart."), 'info'),
    [showNotice]
  );
  const recentFiles = useStudioDraftReferences(
    active,
    referenceStore,
    allHeld.references,
    allHeld.clips,
    {
      frameLayout: currentAttachments.frameLayout,
      sourceEmptied: currentAttachments.sourceEmptied,
      arranged: currentAttachments.arranged,
    },
    hydrateAttachments,
    announceUnsaved,
    arrived !== null
  );
  // Recent offers what the slots do not show now (a kept item comes back from it), shown as the slots show it.
  const recent = useMemo(
    () =>
      recentFiles.recent.flatMap((entry): StudioRecentItem[] => {
        if (entry.kind === 'image') return studioShowsPicture(currentAttachments, entry.item) ? [] : [entry];
        if (studioShowsClip(currentAttachments, entry.item)) return [];
        return [entry.kind === 'video' ? { kind: 'video', item: withPoster(entry.item) } : entry];
      }),
    [currentAttachments, recentFiles.recent, withPoster]
  );
  const ways = studioVideoWays(controls, kind);
  const wayChoice: StudioWayChoice | null = ways.length
    ? {
        ways: ways.map((id) => ({ id, label: studioWayLabel(controls, id) })),
        way,
        rework,
        minReferences: controls.minReferences ?? 0,
        required: (controls.minReferences ?? 0) > 0,
        onPick: (next) => setOptions((current) => studioPickWay(current, controls, next)),
      }
    : null;
  const keptItems: StudioKeptItem[] = [
    ...currentAttachments.keptPictures.map((picture) => ({ input: 'image' as const, look: picture.url })),
    ...[...currentAttachments.keptVideos, ...currentAttachments.keptAudios]
      .map(withPoster)
      .map((clip) => ({ input: clip.kind, look: clip.poster, seconds: clip.seconds })),
  ].map((item) => {
    // The way that sends it: one taking more of its kind than the way in use, which holds it back.
    const shownInWay = room[item.input];
    const sends = ways.find((entry) => entry !== way && studioWayRoom(controls, kind, entry)[item.input] > shownInWay);
    return sends ? { ...item, way: studioWayLabel(controls, sends) } : item;
  });

  const pendingAttachTargetRef = useRef<StudioSlotTarget | null>(null);
  const clearAttachCancelRef = useRef<(() => void) | null>(null);
  const clearPendingAttach = useCallback(() => {
    pendingAttachTargetRef.current = null;
    clearAttachCancelRef.current?.();
    clearAttachCancelRef.current = null;
  }, []);
  const openAttach = useCallback(
    (target?: StudioSlotTarget) => {
      clearPendingAttach();
      pendingAttachTargetRef.current = target ?? null;
      const input = fileInput.current;
      if (!input) return;
      const onCancel = () => clearPendingAttach();
      input.addEventListener('cancel', onCancel, { once: true });
      clearAttachCancelRef.current = () => input.removeEventListener('cancel', onCancel);
      input.click();
    },
    [clearPendingAttach]
  );
  const takePendingAttachTarget = useCallback((): StudioSlotTarget | null => {
    const target = pendingAttachTargetRef.current;
    clearPendingAttach();
    return target;
  }, [clearPendingAttach]);
  useEffect(() => clearPendingAttach, [clearPendingAttach]);
  const handleSlotMove = useCallback(
    (from: StudioSlotTarget, to: StudioSlotTarget, position: 'before' | 'after' = 'before') => {
      setAttachments((current) => studioSlotMove(current, slotContextRef.current, from, to, position).state);
    },
    []
  );
  const handleSlotRemove = useCallback((target: StudioSlotTarget) => {
    setAttachments((current) => studioSlotRemove(current, slotContextRef.current, target).state);
  }, []);
  const handleClearKept = useCallback(() => {
    setAttachments((current) => studioSlotClearKept(current));
  }, []);

  return {
    applyStateRef,
    currentAttachments,
    displayClips,
    fileInput,
    handleClearKept,
    handleSlotMove,
    handleSlotRemove,
    keptCount,
    keptItems,
    missing,
    openAttach,
    recent,
    recentFiles,
    room,
    setAttachments,
    showNotice,
    shown,
    slotContextRef,
    takePendingAttachTarget,
    way,
    wayChoice,
  };
}
