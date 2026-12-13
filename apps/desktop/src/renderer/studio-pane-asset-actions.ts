import { type Dispatch, type RefObject, type SetStateAction, useCallback, useEffect, useRef, useState } from 'react';
import { TOAST_LIFETIME_MS } from './desktop-toast-state';
import { dismissDesktopToast, showDesktopToast } from './desktop-toasts';
import { rawNotice, type ScreenNotice } from './ErrorNotice';
import { t } from './i18n';
import {
  type StudioAttachments,
  type StudioSlotContext,
  type StudioSlotTarget,
  studioAllAttachments,
  studioAttachmentsFrom,
  studioShowsPicture,
  studioSlotContext,
  studioSlotOccupant,
} from './studio-attachments';
import {
  readStudioAssetMask,
  readStudioAssetReferences,
  type StudioKindRoute,
  type StudioReferenceStore,
} from './studio-draft-cache';
import { mediaJobHostFor, outputAssetIdsOf, removeHostResults, studioResultInputs } from './studio-media-job-host';
import {
  type QueuedMediaRequest,
  studioReferenceChip,
  type StudioMediaJob,
  type StudioReference,
} from './studio-media-types';
import {
  cloneStudioDraft,
  resolveStudioReuseRoute,
  restoreStudioDraft,
  studioAssetExpectedInputs,
  type StudioDraftSnapshot,
  studioMarkPictureAsset,
  type StudioReuseRoute,
} from './studio-pane-asset-routes';
import { type createStudioGenerationActions, readStudioReference } from './studio-pane-generation';
import type { createStudioMediaActions } from './studio-pane-media-actions';
import { mediaFile } from './studio-pane-support';
import { studioModelRoom, studioPickWay, studioRestoredOptions, studioVideoWay } from './studio-request-options';
import {
  callCapability,
  DEFAULT_STUDIO_OPTIONS,
  laneSpec,
  type MediaAsset,
  type MediaKind,
  type MediaLane,
  modelControls,
  type StudioApi,
  type StudioClip,
  type StudioOptions,
  studioEditLabel,
  studioReworkLabel,
} from './studio-support';

type GenerationActions = ReturnType<typeof createStudioGenerationActions>;

function switchedRouteNotice(route: StudioReuseRoute | null): string | null {
  if (!route?.available || !route.switched) return null;
  return route.signedOut
    ? t('{{provider}} is signed out; switched to {{model}}.', {
        provider: route.originalLaneLabel,
        model: route.modelLabel,
      })
    : t('Original model unavailable — switched to {{model}}.', { model: route.modelLabel });
}

function missingInputsNotice(missingRefs: boolean, missingClips: boolean, forRegenerate: boolean): string {
  if (forRegenerate) {
    if (missingRefs && missingClips) {
      return t("Original images and clips aren't on this device.");
    }
    if (missingRefs) {
      return t("Original reference images aren't on this device.");
    }
    return t("Original reference clips aren't on this device.");
  }
  if (missingRefs && missingClips) {
    return t("Original images and clips aren't saved here. Attach them again.");
  }
  if (missingRefs) {
    return t("Original reference images aren't saved here. Attach them again.");
  }
  return t("Original reference clips aren't saved here. Attach them again.");
}

/** Deletes a work from the media store and forgets the references it was made with. */
export async function deleteStudioAsset(
  api: StudioApi,
  asset: MediaAsset,
  referenceStore?: StudioReferenceStore
): Promise<void> {
  await callCapability(api, 'deleteMediaAsset', [asset.id]);
  await removeHostResults(mediaJobHostFor(api), [asset.id], referenceStore);
}

/** A deleted work leaves the gallery at once and the store only when its Undo toast has gone: until then
 *  Undo brings it back. Leaving the Studio deletes whatever is still waiting and takes its Undo away. */
export function useStudioDeferredDeletes(
  commit: (asset: MediaAsset) => Promise<void>,
  dismissToast: (id: string) => void = dismissDesktopToast
) {
  const [hiddenIds, setHiddenIds] = useState<ReadonlySet<string>>(() => new Set());
  const waiting = useRef(new Map<string, { asset: MediaAsset; timer: number; toast?: string }>());
  const dismissRef = useRef(dismissToast);
  dismissRef.current = dismissToast;
  const commitRef = useRef(commit);
  commitRef.current = commit;
  const reveal = useCallback((id: string) => {
    setHiddenIds((current) => {
      const next = new Set(current);
      next.delete(id);
      return next;
    });
  }, []);
  useEffect(() => {
    const pending = waiting.current;
    return () => {
      for (const { asset, timer, toast } of pending.values()) {
        window.clearTimeout(timer);
        if (toast) dismissRef.current(toast);
        void commitRef.current(asset);
      }
      pending.clear();
    };
  }, []);
  /** Hides `asset` until its delete goes through; `toast` is its Undo toast, closed if the Studio leaves first. */
  const hide = useCallback(
    (asset: MediaAsset, toast?: string) => {
      const timer = window.setTimeout(() => {
        waiting.current.delete(asset.id);
        // Shown again only once the store has answered: gone for good, or still there after a failure.
        void commitRef.current(asset).finally(() => reveal(asset.id));
      }, TOAST_LIFETIME_MS);
      waiting.current.set(asset.id, { asset, timer, toast });
      setHiddenIds((current) => new Set(current).add(asset.id));
    },
    [reveal]
  );
  const undo = useCallback(
    (asset: MediaAsset) => {
      const entry = waiting.current.get(asset.id);
      if (!entry) return;
      window.clearTimeout(entry.timer);
      waiting.current.delete(asset.id);
      reveal(asset.id);
    },
    [reveal]
  );
  return { hiddenIds, hide, undo };
}

/** What Regenerate and Reuse need of a result: the request of its run while this pane lists it, else the inputs its
 *  host keeps on the result for every pane (the clips the asset store cannot give back; its pictures and mask are on
 *  the result in the reference store). */
export function useStudioCompletedJobRequests(jobs: readonly StudioMediaJob[], api: StudioApi | undefined) {
  const jobsRef = useRef(jobs);
  jobsRef.current = jobs;
  return useCallback(
    (asset: Pick<MediaAsset, 'id' | 'jobId'>): QueuedMediaRequest | null => {
      for (const job of jobsRef.current) {
        if (job.request && (job.id === asset.jobId || outputAssetIdsOf(job).includes(asset.id))) return job.request;
      }
      return api ? studioResultInputs(mediaJobHostFor(api), asset) : null;
    },
    [api]
  );
}

/** A gallery asset's detail actions: remove it, reuse its recipe in the
 *  composer, add it as a reference, start a video from it, or queue its saved request again. */
export function createStudioAssetActions({
  addFiles,
  deferredDeletes,
  draft,
  getDraft,
  getJobRequest,
  jobs,
  lanes,
  promptRef,
  readOriginalMedia,
  referenceStore,
  rememberPicture,
  selected,
  setAttachments,
  setError,
  setHoverId,
  setJobs,
  setKind,
  setLaneId,
  setModel,
  setOptions,
  setPrompt,
  setRoutes,
  setSelected,
  showToast = showDesktopToast,
  startQueuedRequest,
}: {
  addFiles: GenerationActions['addFiles'];
  deferredDeletes: Pick<ReturnType<typeof useStudioDeferredDeletes>, 'hide' | 'undo'>;
  /** Fallback draft snapshot when `getDraft` is omitted. */
  draft?: StudioDraftSnapshot;
  /** Live draft reader called at replacement time so Undo preserves edits made while downloading or before Reuse. */
  getDraft?: () => StudioDraftSnapshot;
  /** Session lookup for completed job requests (including clips) still held by this pane. */
  getJobRequest?: (asset: Pick<MediaAsset, 'id' | 'jobId'>) => QueuedMediaRequest | null;
  /** Active/recent jobs held by the pane, searched for a matching completed request on Regenerate. */
  jobs?: readonly StudioMediaJob[];
  /** Current lane catalog, used to detect signed-out providers when reusing a recipe. */
  lanes?: readonly MediaLane[];
  promptRef: RefObject<HTMLTextAreaElement | null>;
  readOriginalMedia: ReturnType<typeof createStudioMediaActions>['readOriginalMedia'];
  referenceStore?: StudioReferenceStore;
  /** Records a gallery picture once its bytes are read, so a shown copy of it can be told and shows disabled. */
  rememberPicture?: (asset: MediaAsset, base64: string) => void;
  selected: MediaAsset | null;
  setAttachments: Dispatch<SetStateAction<StudioAttachments<StudioReference>>>;
  setError(error: ScreenNotice): void;
  setHoverId(id: string): void;
  setJobs: Dispatch<SetStateAction<StudioMediaJob[]>>;
  setKind(kind: MediaKind): void;
  setLaneId(laneId: string): void;
  setModel(model: string): void;
  setOptions: Dispatch<SetStateAction<StudioOptions>>;
  setPrompt(prompt: string): void;
  setRoutes?: (routes: Partial<Record<MediaKind, StudioKindRoute>>) => void;
  setSelected(asset: MediaAsset | null): void;
  showToast?: typeof showDesktopToast;
  startQueuedRequest: GenerationActions['startQueuedRequest'];
}) {
  const readDraft = (): StudioDraftSnapshot | undefined => (getDraft ? getDraft() : draft);

  const undoAction = (previous: StudioDraftSnapshot | null) =>
    previous
      ? {
          label: t('Undo'),
          run: () =>
            restoreStudioDraft(previous, {
              setKind,
              setLaneId,
              setModel,
              setRoutes,
              setOptions,
              setPrompt,
              setAttachments,
            }),
        }
      : undefined;

  const remove = (asset: MediaAsset) => {
    setHoverId('');
    if (selected?.id === asset.id) setSelected(null);
    // The run that produced this asset goes with it. A job left behind would
    // re-open its queue slot the moment the asset left the gallery.
    setJobs((current) => current.filter((entry) => entry.assetId !== asset.id));
    let deleted = t('Image deleted');
    if (asset.kind === 'video') deleted = t('Video deleted');
    if (asset.kind === 'audio') deleted = t('Audio deleted');
    const toast = showToast(deleted, 'info', {
      groupKey: `studio-delete:${asset.id}`,
      action: { label: t('Undo'), run: () => deferredDeletes.undo(asset) },
    });
    deferredDeletes.hide(asset, toast);
  };

  /** The references an asset was generated with, as composer chips. */
  const assetReferences = async (asset: MediaAsset): Promise<StudioReference[]> =>
    (await readStudioAssetReferences(asset.id, referenceStore)).map(studioReferenceChip);

  const findSessionRequest = (asset: MediaAsset): QueuedMediaRequest | null =>
    getJobRequest?.(asset) ??
    jobs?.find(
      (entry) =>
        Boolean(entry.request) &&
        (entry.assetId === asset.id ||
          entry.assetIds?.includes(asset.id) ||
          Boolean(asset.jobId && entry.id === asset.jobId))
    )?.request ??
    null;

  /** The pictures and clips a run was made with: this session's request while it is held, else the pictures
   *  cached for the asset; and which recorded inputs are missing. */
  const recipeInputs = async (asset: MediaAsset) => {
    const sessionRequest = findSessionRequest(asset);
    const references = sessionRequest?.references.length
      ? sessionRequest.references.map((ref) => ({ ...ref }))
      : await assetReferences(asset);
    const clips = sessionRequest?.clips?.length ? sessionRequest.clips.map((clip) => ({ ...clip })) : [];
    const expected = studioAssetExpectedInputs(asset);
    return {
      sessionRequest,
      references,
      clips,
      missingRefs: expected.references > references.length,
      missingClips: expected.clips > clips.length,
    };
  };

  /** Fits replaced attachments against the target route's room (deduping and splitting shown vs kept). */
  const fitForRoute = (
    references: readonly StudioReference[],
    clips: readonly StudioClip[],
    targetKind: MediaKind,
    targetLaneId: string,
    targetModel: string,
    targetOptions: StudioOptions
  ): StudioAttachments<StudioReference> => {
    const targetLane = lanes?.find((entry) => entry.id === targetLaneId) ?? null;
    const context: Pick<StudioSlotContext, 'room'> = targetLane
      ? studioSlotContext(modelControls(laneSpec(targetLane, targetKind), targetModel), targetKind, targetOptions)
      : { room: { image: Math.max(1, references.length), video: 0, audio: 0 } };
    return studioAttachmentsFrom(references, clips, context);
  };

  const replaceComposerDraft = ({
    kind,
    laneId,
    model,
    options,
    prompt,
    references,
    clips,
  }: {
    kind: MediaKind;
    laneId: string;
    model: string;
    options: MediaAsset['options'];
    prompt: string;
    references: readonly StudioReference[];
    clips: readonly StudioClip[];
  }): StudioDraftSnapshot | null => {
    const liveDraft = readDraft();
    const previous = liveDraft ? cloneStudioDraft(liveDraft) : null;
    const nextOptions = studioRestoredOptions(liveDraft?.options ?? DEFAULT_STUDIO_OPTIONS, options);
    setKind(kind);
    setLaneId(laneId);
    setModel(model);
    setOptions((current) => studioRestoredOptions(current, options));
    setPrompt(prompt);
    // Drop every held picture and clip from the previous draft and fit the recipe's to the target room.
    setAttachments(fitForRoute(references, clips, kind, laneId, model, nextOptions));
    setSelected(null);
    promptRef.current?.focus({ preventScroll: true });
    return previous;
  };

  // Reuse restores the recipe into the composer — prompt, route, options and
  // references — to edit before the next run instead of repeating it as is.
  const reusePrompt = async (asset: MediaAsset) => {
    if (asset.edit) {
      if (asset.edit.id === 'retouch') {
        const route = lanes?.length
          ? resolveStudioReuseRoute(lanes, { kind: 'image', lane: asset.lane, model: asset.model })
          : null;
        if (route && !route.available) {
          showToast(
            t('Sign in to {{provider}} or another provider to reuse this.', {
              provider: route.originalLaneLabel,
            }),
            'warn',
            { groupKey: `studio-reuse-edit:${asset.id}` }
          );
          return;
        }
        const targetLaneId = route?.available ? route.lane : asset.lane;
        const targetModel = route?.available ? route.model : asset.model;
        if (route?.available && lanes?.length) {
          const targetLane = lanes.find((entry) => entry.id === targetLaneId) ?? null;
          const room = studioModelRoom(modelControls(laneSpec(targetLane, 'image'), targetModel), 'image');
          if (room.image <= 0) {
            showToast(
              t("Can't restore {{edit}}: {{model}} doesn't support reference images.", {
                edit: studioEditLabel('retouch'),
                model: route.modelLabel,
              }),
              'warn',
              { groupKey: `studio-reuse-edit:${asset.id}` }
            );
            return;
          }
        }
        let sourcePicture: StudioReference;
        const sourceAsset: MediaAsset = { ...asset, id: asset.edit.assetId, kind: 'image' };
        try {
          sourcePicture = await readStudioReference(mediaFile(sourceAsset, await readOriginalMedia(sourceAsset)));
        } catch {
          showToast(
            t("Can't restore {{edit}}: original image is missing.", {
              edit: studioEditLabel('retouch'),
            }),
            'warn',
            { groupKey: `studio-reuse-edit:${asset.id}` }
          );
          return;
        }
        if (sourcePicture.base64) rememberPicture?.(sourceAsset, sourcePicture.base64);
        const previous = replaceComposerDraft({
          kind: 'image',
          laneId: targetLaneId,
          model: targetModel,
          options: asset.options,
          prompt: asset.edit.instruction || asset.prompt,
          references: [{ ...sourcePicture, assetId: asset.edit.assetId }],
          clips: [],
        });
        const switched = switchedRouteNotice(route);
        const parts = [
          ...(switched ? [switched] : []),
          t('Loaded the original image and prompt instead. Generating will run a normal image generation.'),
        ];
        showToast(parts.join(' '), 'warn', {
          groupKey: 'studio-draft-replace',
          action: undoAction(previous),
        });
        return;
      }
      showToast(
        t("{{edit}} can't be loaded here. Use Regenerate or edit the original image.", {
          edit: studioEditLabel(asset.edit.id),
        }),
        'warn',
        { groupKey: `studio-reuse-edit:${asset.id}` }
      );
      return;
    }

    if (asset.model.startsWith('edit:')) {
      showToast(
        t("{{edit}} can't be loaded here. Open the original to edit again.", {
          edit: studioReworkLabel(asset.model) ?? t('Edit'),
        }),
        'warn',
        { groupKey: `studio-reuse-edit:${asset.id}` }
      );
      return;
    }

    const route = lanes?.length ? resolveStudioReuseRoute(lanes, asset) : null;
    if (route && !route.available) {
      showToast(
        t('Sign in to {{provider}} or another provider to reuse this.', {
          provider: route.originalLaneLabel,
        }),
        'warn',
        { groupKey: `studio-reuse-route:${asset.id}` }
      );
      return;
    }

    const { references, clips, missingRefs, missingClips } = await recipeInputs(asset);
    const missingInputs = missingRefs || missingClips;
    const previous = replaceComposerDraft({
      kind: asset.kind,
      laneId: route?.available ? route.lane : asset.lane,
      model: route?.available ? route.model : asset.model,
      options: asset.options,
      prompt: asset.prompt,
      references,
      clips,
    });

    const switched = switchedRouteNotice(route);
    const parts = [switched ?? t('Prompt loaded.')];
    if (missingInputs) parts.push(missingInputsNotice(missingRefs, missingClips, false));

    showToast(parts.join(' '), switched || missingInputs ? 'warn' : 'info', {
      groupKey: 'studio-draft-replace',
      action: undoAction(previous),
    });
  };

  // The asset joins the next run's references through the same reader as a
  // picked file, so the model's reference cap applies unchanged; dropped on a
  // slot (`target`), it fills or replaces that slot.
  const addAssetReference = async (asset: MediaAsset, target?: StudioSlotTarget | null) => {
    const aimed = target ? readDraft() : undefined;
    const held = target && aimed ? studioSlotOccupant(aimed.attachments, target) : undefined;
    try {
      const file = mediaFile(asset, await readOriginalMedia(asset));
      const picture = await readStudioReference(file);
      if (picture.base64) rememberPicture?.(asset, picture.base64);
      const liveDraft = readDraft();
      const duplicate = Boolean(liveDraft && picture.base64 && studioShowsPicture(liveDraft.attachments, picture));
      await addFiles([file], false, target, held);
      if (picture.base64) setAttachments((current) => studioMarkPictureAsset(current, picture.base64, asset.id));
      if (duplicate) return;
      setSelected(null);
      promptRef.current?.focus({ preventScroll: true });
    } catch (reason) {
      setError(rawNotice(reason));
    }
  };

  // A picture starts the next video on `target`, a model that takes pictures, as its first frame (or as a
  // reference when the target model has no frame way) in place of the pictures held for the last run.
  const startVideoFrom = async (asset: MediaAsset, target: { lane: string; model: string }) => {
    try {
      const picture = await readStudioReference(mediaFile(asset, await readOriginalMedia(asset)));
      if (picture.base64) rememberPicture?.(asset, picture.base64);
      const liveDraft = readDraft();
      const previous = liveDraft ? cloneStudioDraft(liveDraft) : null;
      const targetLane = lanes?.find((entry) => entry.id === target.lane) ?? null;
      const targetControls = targetLane ? modelControls(laneSpec(targetLane, 'video'), target.model) : null;
      const requestedOptions: StudioOptions = {
        ...(liveDraft?.options ?? DEFAULT_STUDIO_OPTIONS),
        referenceMode: 'first_last_frame',
        videoOperation: '',
      };
      const targetWay = targetControls ? studioVideoWay(targetControls, 'video', requestedOptions) : 'first_last_frame';
      const nextOptions = targetControls
        ? studioPickWay(requestedOptions, targetControls, targetWay)
        : requestedOptions;
      setKind('video');
      setLaneId(target.lane);
      setModel(target.model);
      setOptions((current) =>
        targetControls
          ? studioPickWay(current, targetControls, targetWay)
          : { ...current, referenceMode: 'first_last_frame', videoOperation: '' }
      );
      setAttachments((current) => {
        const { clips } = studioAllAttachments(current);
        return fitForRoute([{ ...picture, assetId: asset.id }], clips, 'video', target.lane, target.model, nextOptions);
      });
      setSelected(null);
      promptRef.current?.focus({ preventScroll: true });
      const notice =
        targetWay === 'first_last_frame'
          ? t('Switched to video with this first frame.')
          : t('Switched to video with this reference.');
      showToast(notice, 'info', {
        groupKey: 'studio-draft-replace',
        action: undoAction(previous),
      });
    } catch (reason) {
      setError(rawNotice(reason));
    }
  };

  // Queues the asset's saved request again; an edited picture is edited again from the same picture.
  const regenerate = async (asset: MediaAsset) => {
    if (!asset.prompt.trim()) return;
    if (asset.edit) {
      const mask = asset.edit.id === 'area' ? await readStudioAssetMask(asset.id, referenceStore) : '';
      if (asset.edit.id === 'area' && !mask) {
        const message = t("Can't repeat this area edit. Open the original image and paint again.");
        setError(message);
        showToast(message, 'warn', { groupKey: `studio-missing-mask:${asset.id}` });
        return;
      }
      const edited = await startQueuedRequest({
        lane: asset.lane,
        kind: 'image',
        model: asset.model,
        prompt: asset.prompt.trim(),
        options: {},
        references: [],
        edit: mask ? { ...asset.edit, mask } : { ...asset.edit },
      });
      if (edited) {
        setKind('image');
        setSelected(null);
      }
      return;
    }
    const sessionRequest = findSessionRequest(asset);
    if (asset.model.startsWith('edit:')) {
      if (sessionRequest) {
        const restarted = await startQueuedRequest({
          ...sessionRequest,
          references: sessionRequest.references.length
            ? sessionRequest.references.map((ref) => ({ ...ref }))
            : await assetReferences(asset),
          ...(sessionRequest.clips?.length ? { clips: sessionRequest.clips.map((clip) => ({ ...clip })) } : {}),
        });
        if (restarted) {
          setKind(asset.kind);
          setSelected(null);
        }
        return;
      }
      showToast(
        t("Can't repeat this edit without the original clip. Open the original instead."),
        'warn',
        { groupKey: `studio-missing-refs:${asset.id}` }
      );
      return;
    }
    const { references, clips, missingRefs, missingClips } = await recipeInputs(asset);
    if (missingRefs || missingClips) {
      showToast(missingInputsNotice(missingRefs, missingClips, true), 'warn', {
        groupKey: `studio-missing-refs:${asset.id}`,
        action: { label: t('Reuse prompt'), run: () => reusePrompt(asset) },
      });
      return;
    }
    const started = await startQueuedRequest({
      lane: asset.lane,
      kind: asset.kind,
      model: asset.model,
      prompt: asset.prompt.trim(),
      options: { ...(sessionRequest?.options ?? asset.options ?? {}) },
      references,
      ...(clips.length ? { clips } : {}),
    });
    if (started) {
      setKind(asset.kind);
      setSelected(null);
    }
  };

  return { addAssetReference, regenerate, remove, reusePrompt, startVideoFrom };
}
