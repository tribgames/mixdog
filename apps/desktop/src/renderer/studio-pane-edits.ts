import { useMemo, useState, type Dispatch, type SetStateAction } from 'react';

import { rawNotice, type ScreenNotice } from './ErrorNotice';
import type { QueuedMediaRequest } from './studio-media-types';
import { readStudioReference } from './studio-pane-generation';
import { studioPreviewFor, type StudioPreview } from './studio-pane-preview';
import { type MediaBytes, mediaFile } from './studio-pane-support';
import {
  studioEditEngine,
  studioEditEngines,
  studioEditLabel,
  type MediaAsset,
  type MediaKind,
  type MediaLane,
  type StudioEdit,
} from './studio-support';

export function useStudioPaneEdits({
  activeModel,
  assetUrl,
  creditLimit,
  initialEngine = '',
  lane,
  lanes,
  painting,
  preview,
  readOriginalMedia,
  setError,
  setKind,
  setPainting,
  setSelected,
  startQueuedRequest,
}: {
  activeModel: string;
  assetUrl: (assetId: string, variant: string) => string;
  creditLimit: number | null;
  /** The model picked for edits as the pane opens. */
  initialEngine?: string;
  lane: MediaLane | null;
  lanes: readonly MediaLane[];
  painting: MediaAsset | null;
  preview: StudioPreview;
  readOriginalMedia: (asset: MediaAsset) => Promise<MediaBytes>;
  setError: Dispatch<SetStateAction<ScreenNotice>>;
  setKind: (next: MediaKind) => void;
  setPainting: (asset: MediaAsset | null) => void;
  setSelected: Dispatch<SetStateAction<MediaAsset | null>>;
  startQueuedRequest: (request: QueuedMediaRequest) => Promise<boolean>;
}) {
  // Dreamina reworks a finished image or video when it is connected; each rework is a run of its own.
  const connectorLane = lanes.find((entry) => entry.authType === 'connector' && entry.authenticated) ?? null;
  const editAsset = async (asset: MediaAsset, model: string, editOptions: Record<string, string>) => {
    try {
      if (!connectorLane) return;
      // A video is reworked from the studio's own file, sent by its id.
      const sources =
        asset.kind === 'video'
          ? {
              references: [],
              clips: [{ kind: 'video' as const, mime: asset.mime, name: asset.prompt, assetId: asset.id }],
            }
          : { references: [await readStudioReference(mediaFile(asset, await readOriginalMedia(asset)))] };
      setSelected(null);
      setKind(asset.kind);
      await startQueuedRequest({
        lane: connectorLane.id,
        kind: asset.kind,
        model,
        prompt: asset.prompt,
        options: editOptions,
        ...sources,
      });
    } catch (reason) {
      setError(rawNotice(reason));
    }
  };
  // A picture is edited by any signed-in image model that edits: the one picked for edits, else the model
  // in use, else the first.
  const editEngines = useMemo(() => studioEditEngines(lanes), [lanes]);
  const [editEnginePick, setEditEnginePick] = useState(initialEngine);
  const editEngine = studioEditEngine(editEngines, editEnginePick, { lane: lane?.id || '', model: activeModel });
  const editCreditLimit = editEngine?.connector ? creditLimit : null;
  // Only its own picture: while it is still on its way the editor waits, never showing the work paged from.
  const paintingPreview = studioPreviewFor(preview, painting?.id ?? '');
  const paintingUrl = painting ? assetUrl(painting.id, 'display') || paintingPreview.url : '';
  const editImage = async (asset: MediaAsset, edit: Omit<StudioEdit, 'assetId'>) => {
    if (!editEngine) return;
    setPainting(null);
    setSelected(null);
    setKind('image');
    await startQueuedRequest({
      lane: editEngine.lane,
      kind: 'image',
      model: editEngine.model,
      prompt: asset.prompt.trim() || studioEditLabel(edit.id),
      options: {},
      references: [],
      edit: { ...edit, assetId: asset.id },
    });
  };

  return {
    connectorLane,
    editAsset,
    editCreditLimit,
    editEngine,
    editEnginePick,
    editEngines,
    editImage,
    paintingPreview,
    paintingUrl,
    setEditEnginePick,
  };
}
