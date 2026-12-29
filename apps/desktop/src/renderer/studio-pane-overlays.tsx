import { type MutableRefObject, useEffect, useRef } from 'react';
import { type StudioAreaDraft, StudioAreaEditor } from './studio-area-editor';
import { StudioDetailViewer } from './studio-media-components';
import type { StudioActionState } from './studio-pane-asset-routes';
import { clearStudioCopyPromptTimer } from './studio-pane-media-actions';
import { studioPreviewFor, type StudioPreview } from './studio-pane-preview';
import { laneSpec, type MediaAsset, type MediaLane, type StudioEdit, type StudioEditEngine } from './studio-support';

export function StudioPaneOverlays({
  active,
  areaDraft,
  assetUrl,
  connectorLane,
  copiedAssetId,
  copyPrompt,
  dreaminaCreditLimit,
  editAsset,
  editCreditLimit,
  editEngine,
  editEngines,
  editImage,
  focused,
  localTransport,
  makeVideo,
  makeVideoState,
  markUrlBroken,
  mediaForeground,
  mediaKept,
  modelLabelOf,
  nextAsset,
  openAsset,
  openAssetFolder,
  painting,
  paintingPreview,
  paintingUrl,
  preview,
  previousAsset,
  promptOpen,
  referenceActionState,
  regenerate,
  remove,
  reusePrompt,
  saveAsset,
  selected,
  selectedLane,
  setEditEnginePick,
  setPainting,
  setSelected,
  takeAsReference,
  thumbs,
  togglePrompt,
  visibleAssets,
  voiceLabelOf,
}: {
  active: boolean;
  areaDraft: MutableRefObject<StudioAreaDraft | null>;
  assetUrl: (assetId: string, variant: string) => string;
  connectorLane: MediaLane | null;
  copiedAssetId: string;
  copyPrompt: (asset: MediaAsset) => Promise<void>;
  dreaminaCreditLimit: number | null;
  editAsset: (asset: MediaAsset, model: string, editOptions: Record<string, string>) => Promise<void>;
  editCreditLimit: number | null;
  editEngine: StudioEditEngine | null;
  editEngines: readonly StudioEditEngine[];
  editImage: (asset: MediaAsset, edit: Omit<StudioEdit, 'assetId'>) => Promise<void>;
  focused: boolean;
  localTransport: boolean;
  makeVideo: (asset: MediaAsset) => Promise<void>;
  makeVideoState: (asset: MediaAsset) => StudioActionState;
  markUrlBroken: (assetId: string, variant: string) => void;
  mediaForeground: boolean;
  mediaKept: boolean;
  modelLabelOf: (asset: MediaAsset) => string;
  nextAsset: MediaAsset | null;
  openAsset: (asset: MediaAsset) => Promise<void>;
  openAssetFolder: (asset: MediaAsset) => Promise<void>;
  painting: MediaAsset | null;
  paintingPreview: { url: string; failed: boolean };
  paintingUrl: string;
  preview: StudioPreview;
  previousAsset: MediaAsset | null;
  promptOpen: boolean;
  referenceActionState: (asset: MediaAsset) => StudioActionState;
  regenerate: (asset: MediaAsset) => Promise<void>;
  remove: (asset: MediaAsset) => void;
  reusePrompt: (asset: MediaAsset) => Promise<void>;
  saveAsset: (asset: MediaAsset) => Promise<void>;
  selected: MediaAsset | null;
  selectedLane: MediaLane | null;
  setEditEnginePick: (key: string) => void;
  setPainting: (asset: MediaAsset | null) => void;
  setSelected: (asset: MediaAsset | null) => void;
  takeAsReference: (asset: MediaAsset) => Promise<void>;
  thumbs: Record<string, string>;
  togglePrompt: () => void;
  visibleAssets: readonly MediaAsset[];
  voiceLabelOf: (asset: MediaAsset) => string;
}) {
  const copyPromptRef = useRef(copyPrompt);
  copyPromptRef.current = copyPrompt;
  useEffect(() => () => clearStudioCopyPromptTimer(copyPromptRef.current), []);

  return (
    <>
      {selected && (
        <StudioDetailViewer
          asset={selected}
          assets={visibleAssets}
          assetUrl={assetUrl}
          makeVideo={makeVideoState(selected)}
          referenceAction={referenceActionState(selected)}
          copied={copiedAssetId === selected.id}
          edits={
            connectorLane
              ? {
                  creditLimit: dreaminaCreditLimit,
                  // Every Dreamina video model lists the same reworks: what the installed CLI runs.
                  reworks: laneSpec(connectorLane, 'video')?.models[0]?.controls?.reworks ?? [],
                }
              : null
          }
          imageEdits={editEngine ? { engines: editEngines, engine: editEngine, creditLimit: editCreditLimit } : null}
          filmThumb={(asset) => thumbs[asset.id] || assetUrl(asset.id, 'thumb')}
          localTransport={localTransport}
          mediaForeground={mediaForeground}
          mediaKept={mediaKept}
          modelLabel={modelLabelOf(selected)}
          onEdit={(asset, model, editOptions) => void editAsset(asset, model, editOptions)}
          onEditImage={(asset, edit) => void editImage(asset, edit)}
          onPaint={setPainting}
          onPickEditEngine={setEditEnginePick}
          onMakeVideo={(asset) => void makeVideo(asset)}
          onSelectAsset={setSelected}
          previewUrl={studioPreviewFor(preview, selected.id).url}
          promptOpen={promptOpen}
          providerLabel={selectedLane?.label || selected.lane}
          thumbUrl={thumbs[selected.id] || ''}
          voiceLabel={voiceLabelOf(selected)}
          onClose={() => setSelected(null)}
          onCopyPrompt={(asset) => void copyPrompt(asset)}
          onNext={nextAsset ? () => setSelected(nextAsset) : undefined}
          onOpenAsset={(asset) => void openAsset(asset)}
          onOpenFolder={(asset) => void openAssetFolder(asset)}
          onPrevious={previousAsset ? () => setSelected(previousAsset) : undefined}
          onRegenerate={(asset) => void regenerate(asset)}
          onRemove={(asset) => {
            // The viewer moves on to the next work, or the one before at the end, instead of closing.
            const neighbour = nextAsset ?? previousAsset;
            remove(asset);
            if (neighbour) setSelected(neighbour);
          }}
          onReusePrompt={(asset) => void reusePrompt(asset)}
          onSave={(asset) => void saveAsset(asset)}
          onTogglePrompt={togglePrompt}
          onUrlBroken={markUrlBroken}
          onUseAsReference={(asset) => void takeAsReference(asset)}
        />
      )}
      {painting && editEngine && (
        <StudioAreaEditor
          key={painting.id}
          ownsPage={active && focused}
          draft={areaDraft}
          url={paintingUrl}
          pending={!paintingUrl && !paintingPreview.failed}
          engine={editEngine}
          creditLimit={editCreditLimit}
          onCancel={() => setPainting(null)}
          onSubmit={(edit) => void editImage(painting, edit)}
        />
      )}
    </>
  );
}
