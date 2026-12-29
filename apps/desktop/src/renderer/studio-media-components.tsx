import { AlertTriangle, X } from 'lucide-react';
import { useEffect, useLayoutEffect, useRef, useState } from 'react';

import { t } from './i18n';
import { StudioDetailEdits, StudioDetailImageEdits } from './studio-detail-edits';
import { assetDetails, StudioDetailActions, StudioDetailPrompt, StudioSearchSuggestions } from './studio-detail-info';
import { StudioDetailFilm, StudioDetailStage } from './studio-detail-stage';
import type { StudioActionState } from './studio-pane-asset-routes';
import {
  mediaKindLabel,
  type MediaAsset,
  type StudioEdit,
  type StudioEditEngine,
  type StudioRework,
} from './studio-support';

const VIEWER_FOCUSABLE =
  'button:not(:disabled), input:not(:disabled), textarea:not(:disabled), select:not(:disabled), a[href], ' +
  'video[controls], audio[controls], [tabindex]:not([tabindex="-1"])';

export function StudioDetailViewer({
  asset,
  assets,
  assetUrl,
  makeVideo,
  referenceAction,
  copied,
  edits,
  imageEdits,
  filmThumb,
  localTransport,
  mediaForeground,
  mediaKept = mediaForeground,
  modelLabel,
  previewUrl,
  promptOpen,
  providerLabel,
  thumbUrl,
  voiceLabel,
  onClose,
  onCopyPrompt,
  onEdit,
  onEditImage,
  onPaint,
  onPickEditEngine,
  onMakeVideo,
  onNext,
  onOpenAsset,
  onOpenFolder,
  onPrevious,
  onRegenerate,
  onRemove,
  onReusePrompt,
  onSave,
  onSelectAsset,
  onTogglePrompt,
  onUrlBroken,
  onUseAsReference,
}: {
  asset: MediaAsset;
  /** The loaded works, for the strip under the stage. */
  assets: readonly MediaAsset[];
  assetUrl: (assetId: string, variant: string) => string;
  /** Shared availability, disabled reason, and busy state for "To video". */
  makeVideo: StudioActionState;
  /** Shared availability, disabled reason, and busy state for "As reference". */
  referenceAction: StudioActionState;
  copied: boolean;
  /** Dreamina's reworks of a video, offered when it is connected, as its video models list them; the most one may spend. */
  edits: { creditLimit: number | null; reworks: readonly StudioRework[] } | null;
  /** The models that edit pictures, the one an edit runs on, and the most a run of it may spend. */
  imageEdits: { engines: readonly StudioEditEngine[]; engine: StudioEditEngine; creditLimit: number | null } | null;
  filmThumb: (asset: MediaAsset) => string;
  localTransport: boolean;
  mediaForeground: boolean;
  /** Whether a player has its source (useViewKept). */
  mediaKept?: boolean;
  modelLabel: string;
  previewUrl: string;
  promptOpen: boolean;
  providerLabel: string;
  thumbUrl: string;
  /** The voice the work speaks in, by its name ('' when none was chosen). */
  voiceLabel: string;
  onClose: () => void;
  onCopyPrompt: (asset: MediaAsset) => void;
  onEdit: (asset: MediaAsset, model: string, options: Record<string, string>) => void;
  onEditImage: (asset: MediaAsset, edit: Omit<StudioEdit, 'assetId'>) => void;
  /** Opens the picture in the editor that paints an area and words the change. */
  onPaint: (asset: MediaAsset) => void;
  onPickEditEngine: (key: string) => void;
  onMakeVideo: (asset: MediaAsset) => void;
  /** Absent at the gallery's last asset. */
  onNext?: () => void;
  onOpenAsset: (asset: MediaAsset) => void;
  onOpenFolder: (asset: MediaAsset) => void;
  /** Absent at the gallery's first asset. */
  onPrevious?: () => void;
  onRegenerate: (asset: MediaAsset) => void;
  onRemove: (asset: MediaAsset) => void;
  onReusePrompt: (asset: MediaAsset) => void;
  onSave: (asset: MediaAsset) => void;
  onSelectAsset: (asset: MediaAsset) => void;
  onTogglePrompt: () => void;
  onUrlBroken: (assetId: string, variant: string) => void;
  onUseAsReference: (asset: MediaAsset) => void;
}) {
  // Its place among the results of the run that made it, when that run returned several.
  const run =
    asset.jobId && asset.outputIndex !== undefined
      ? assets.filter((entry) => entry.jobId === asset.jobId && entry.outputIndex !== undefined)
      : [];
  const runPlace = run.length > 1 ? run.findIndex((entry) => entry.id === asset.id) + 1 : 0;
  const displayUrl = assetUrl(asset.id, 'display') || previewUrl || thumbUrl;
  const originalUrl = assetUrl(asset.id, 'original') || previewUrl;
  const posterUrl = assetUrl(asset.id, 'thumb') || thumbUrl || undefined;
  // The web app reaches no OS viewer or folder on the device; Save hands the file to the device.
  const remote = !localTransport;
  // A zoomed picture takes the whole card where the details stack under it.
  const [zoomed, setZoomed] = useState(false);
  const details = assetDetails(asset, providerLabel, modelLabel, voiceLabel);
  const dialog = useRef<HTMLDivElement>(null);
  const shownId = useRef(asset.id);
  shownId.current = asset.id;
  // Focus enters the viewer as it opens and goes back, as it closes, to the tile of the work shown last.
  useEffect(() => {
    const node = dialog.current;
    const pane = node?.closest('.studio-root');
    const before = document.activeElement instanceof HTMLElement ? document.activeElement : null;
    node?.focus({ preventScroll: true });
    return () => {
      const active = document.activeElement;
      if (active && active !== document.body && active !== document.documentElement && active.isConnected) return;
      const tile = [...(pane?.querySelectorAll<HTMLElement>('.studio-tile[data-studio-asset-id]') ?? [])]
        .find((node) => node.dataset.studioAssetId === shownId.current)
        ?.querySelector<HTMLElement>('.studio-tile-open');
      // The tile scrolls into view as it takes focus: paging may have moved far from where the viewer opened.
      if (tile?.isConnected) tile.focus();
      else if (before?.isConnected) before.focus({ preventScroll: true });
    };
  }, []);
  // Paging rebuilds the stage, so focus its picture or a control on it held falls to the page: it goes to the new
  // work instead, keeping Tab inside the viewer.
  const pagedFrom = useRef(asset.id);
  useLayoutEffect(() => {
    if (pagedFrom.current === asset.id) return;
    pagedFrom.current = asset.id;
    const node = dialog.current;
    const active = document.activeElement;
    const dropped = !active || active === document.body || active === document.documentElement || !active.isConnected;
    if (!node || !dropped) return;
    (node.querySelector<HTMLElement>('.studio-detail-media-open') ?? node).focus({ preventScroll: true });
  }, [asset.id]);
  return (
    <div
      ref={dialog}
      className="studio-detail"
      role="dialog"
      aria-modal="true"
      aria-label={t('Generated media detail')}
      tabIndex={-1}
      data-zoomed={zoomed ? 'true' : undefined}
      onClick={onClose}
      onKeyDown={(event) => {
        // A modal viewer: Tab goes round its own controls instead of out to the page under it.
        if (event.key !== 'Tab' || event.defaultPrevented || !dialog.current) return;
        const items = [...dialog.current.querySelectorAll<HTMLElement>(VIEWER_FOCUSABLE)].filter(
          (element) =>
            !element.closest('[hidden]') && (typeof element.checkVisibility !== 'function' || element.checkVisibility())
        );
        const first = items[0];
        const last = items.at(-1);
        const active = document.activeElement;
        if (!first || !last) {
          event.preventDefault();
          return;
        }
        if (event.shiftKey ? active === first || active === dialog.current : active === last) {
          event.preventDefault();
          (event.shiftKey ? last : first).focus();
        }
      }}
    >
      {/* biome-ignore lint/a11y/useKeyWithClickEvents: the click only stops propagation to the backdrop */}
      {/* biome-ignore lint/a11y/noStaticElementInteractions: the click only stops propagation to the backdrop */}
      <div className="studio-detail-card" onClick={(event) => event.stopPropagation()}>
        <div className="studio-detail-view">
          <StudioDetailStage
            asset={asset}
            displayUrl={displayUrl}
            posterUrl={posterUrl}
            mediaSrc={mediaKept ? originalUrl || undefined : undefined}
            localTransport={localTransport}
            mediaForeground={mediaForeground}
            onClose={onClose}
            onNext={onNext}
            onPrevious={onPrevious}
            onUrlBroken={onUrlBroken}
            onZoomedChange={setZoomed}
          />
          {assets.length > 1 ? (
            <StudioDetailFilm asset={asset} assets={assets} thumbUrl={filmThumb} onSelect={onSelectAsset} />
          ) : null}
        </div>
        <aside className="studio-detail-side">
          <header>
            <b>
              {mediaKindLabel(asset.kind)}
              {runPlace ? (
                <span className="studio-detail-run">
                  {t('{{index}} of {{count}}', { index: runPlace, count: run.length })}
                </span>
              ) : null}
            </b>
            <button type="button" className="studio-detail-close" aria-label={t('Close preview')} onClick={onClose}>
              <X size={16} aria-hidden="true" />
            </button>
          </header>
          <div className="studio-detail-body">
            {asset.warning ? (
              <section className="studio-detail-block studio-detail-block--warning" role="note">
                <div className="studio-detail-block-head">
                  <span>
                    <AlertTriangle size={14} aria-hidden="true" />
                    {t('WARNING')}
                  </span>
                </div>
                <p className="studio-detail-warning">{asset.warning}</p>
              </section>
            ) : null}
            <StudioDetailPrompt
              asset={asset}
              copied={copied}
              promptOpen={promptOpen}
              onCopyPrompt={onCopyPrompt}
              onReusePrompt={onReusePrompt}
              onTogglePrompt={onTogglePrompt}
            />
            <section className="studio-detail-block studio-detail-block--metadata">
              <div className="studio-detail-block-head">
                <span>{t('DETAILS')}</span>
              </div>
              <dl>
                {details
                  .filter(([, value]) => value)
                  .map(([label, value]) => (
                    <div key={label} title={`${label}: ${value}`}>
                      <dt>{label}</dt>
                      <dd>{value}</dd>
                    </div>
                  ))}
              </dl>
            </section>
            {asset.lyrics ? (
              <section className="studio-detail-block studio-detail-block--lyrics">
                <div className="studio-detail-block-head">
                  <span>{t('LYRICS')}</span>
                </div>
                <p className="studio-detail-lyrics">{asset.lyrics}</p>
              </section>
            ) : null}
            {asset.searchSuggestions ? (
              <section className="studio-detail-block studio-detail-block--search">
                <div className="studio-detail-block-head">
                  <span>{t('SEARCH SUGGESTIONS')}</span>
                </div>
                <StudioSearchSuggestions html={asset.searchSuggestions} />
              </section>
            ) : null}
            {imageEdits && asset.kind === 'image' ? (
              <StudioDetailImageEdits
                asset={asset}
                engines={imageEdits.engines}
                engine={imageEdits.engine}
                creditLimit={imageEdits.creditLimit}
                onEdit={onEditImage}
                onPaint={onPaint}
                onPickEngine={onPickEditEngine}
              />
            ) : null}
            {edits && asset.kind === 'video' ? (
              <StudioDetailEdits
                asset={asset}
                creditLimit={edits.creditLimit}
                reworks={edits.reworks}
                onEdit={onEdit}
              />
            ) : null}
          </div>
          <StudioDetailActions
            asset={asset}
            makeVideo={makeVideo}
            referenceAction={referenceAction}
            remote={remote}
            onMakeVideo={onMakeVideo}
            onOpenAsset={onOpenAsset}
            onOpenFolder={onOpenFolder}
            onRegenerate={onRegenerate}
            onRemove={onRemove}
            onSave={onSave}
            onUseAsReference={onUseAsReference}
          />
        </aside>
      </div>
    </div>
  );
}
