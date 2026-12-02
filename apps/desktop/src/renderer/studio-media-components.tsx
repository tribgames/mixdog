import {
  AudioLines,
  Brush,
  ChevronLeft,
  ChevronRight,
  Clapperboard,
  Copy,
  Download,
  Eraser,
  Expand,
  ExternalLink,
  Film,
  FolderOpen,
  Gauge,
  Image as ImageIcon,
  ImagePlus,
  ImageUpscale,
  Layers,
  type LucideIcon,
  Paperclip,
  PencilLine,
  Play,
  RotateCcw,
  Trash2,
  X,
  Zap,
} from 'lucide-react';
import {
  type PointerEvent as ReactPointerEvent,
  type ReactNode,
  useEffect,
  useLayoutEffect,
  useRef,
  useState,
} from 'react';

import { OpenSelect } from './OpenSelect';
import { ProgressSpinner } from './ProgressSpinner';
import { isSshConnectionWindow } from './desktop-connection';
import { t, uiFormatLocale } from './i18n';
import { timeFormatOptions } from './time-format-preference';
import { studioValueLabel } from './studio-pane-support';
import type { StudioActionState } from './studio-pane-asset-routes';
import { byShape, RatioShape } from './studio-option-select';
import { StudioZoomImage } from './studio-zoom-image';
import {
  assetLabel,
  formatBytes,
  mediaJobCount,
  mediaKindLabel,
  pillLabel,
  STUDIO_EDIT_DEPTH,
  STUDIO_EDIT_INTERPOLATE,
  STUDIO_EDIT_PROMOTE,
  STUDIO_EDIT_UPSCALE,
  studioEditEngineKey,
  type MediaAsset,
  type MediaKind,
  type StudioEdit,
  type StudioEditEngine,
  type StudioOptions,
} from './studio-support';

const THUMB_STALL_MS = 120;

export function StudioThumbnail({
  src,
  kind,
  eager,
  pending = false,
  onLoad,
  onError,
  onStall,
}: {
  src: string;
  kind: MediaKind;
  eager: boolean;
  pending?: boolean;
  onLoad: () => void;
  onError?: () => void;
  onStall?: () => void;
}) {
  const [loadedSource, setLoadedSource] = useState('');
  const [failedSource, setFailedSource] = useState('');
  const settledRef = useRef(false);
  const onStallRef = useRef(onStall);
  onStallRef.current = onStall;
  useEffect(() => {
    settledRef.current = false;
    if (!src || !onStallRef.current) return undefined;
    const timer = window.setTimeout(() => {
      if (!settledRef.current) onStallRef.current?.();
    }, THUMB_STALL_MS);
    return () => window.clearTimeout(timer);
  }, [src]);
  const ready = Boolean(src && loadedSource === src);
  const failed = Boolean(src && failedSource === src);
  if (!src && pending) {
    return (
      <span className="studio-thumbnail-loading" aria-hidden="true">
        <ProgressSpinner size={18} className="studio-spinner" />
      </span>
    );
  }
  if (!src || failed) {
    let glyph = <ImageIcon size={24} aria-hidden="true" />;
    if (kind === 'video') glyph = <Play size={24} aria-hidden="true" />;
    if (kind === 'audio') glyph = <AudioLines size={24} aria-hidden="true" />;
    return <span className="studio-tile-glyph">{glyph}</span>;
  }
  return (
    <>
      {!ready && (
        <span className="studio-thumbnail-loading" aria-hidden="true">
          <ProgressSpinner size={18} className="studio-spinner" />
        </span>
      )}
      <img
        src={src}
        alt=""
        className="studio-thumbnail-image"
        data-ready={ready ? 'true' : 'false'}
        loading={eager ? 'eager' : 'lazy'}
        fetchPriority={eager ? 'high' : 'auto'}
        onError={() => {
          settledRef.current = true;
          setFailedSource(src);
          onError?.();
        }}
        onLoad={() => {
          settledRef.current = true;
          setFailedSource((current) => (current === src ? '' : current));
          setLoadedSource(src);
          onLoad();
        }}
      />
    </>
  );
}

/** A touch drag pages the detail once it is this long and mostly horizontal. */
const SWIPE_DISTANCE = 48;

/** Touch swipes on the detail stage page to the neighbouring asset. `swiped`
 *  is set when a swipe paged, so the tap that follows it can be ignored. */
function useSwipePaging(onNext?: () => void, onPrevious?: () => void) {
  const swipeStart = useRef<{ id: number; x: number; y: number } | null>(null);
  const swiped = useRef(false);
  const startSwipe = (event: ReactPointerEvent<HTMLDivElement>) => {
    swiped.current = false;
    // Native player controls own their drags; the stage buttons keep plain taps.
    const target = event.target as Element;
    swipeStart.current =
      event.pointerType === 'touch' && !target.closest('video, audio, .studio-detail-nav, .studio-detail-stage-close')
        ? { id: event.pointerId, x: event.clientX, y: event.clientY }
        : null;
  };
  const endSwipe = (event: ReactPointerEvent<HTMLDivElement>) => {
    const start = swipeStart.current;
    swipeStart.current = null;
    if (!start || start.id !== event.pointerId) return;
    const dx = event.clientX - start.x;
    if (Math.abs(dx) < SWIPE_DISTANCE || Math.abs(dx) < Math.abs(event.clientY - start.y) * 1.5) return;
    const page = dx < 0 ? onNext : onPrevious;
    if (!page) return;
    swiped.current = true;
    page();
  };
  const cancelSwipe = () => {
    swipeStart.current = null;
  };
  return { swiped, startSwipe, endSwipe, cancelSwipe };
}

/** A background the request chose; Auto, the model's own choice, is no row. */
function backgroundLabel(background: string): string {
  if (background === 'transparent') return t('Transparent');
  return background === 'opaque' ? t('Opaque') : '';
}

/** The request as it was made, in the catalog's words; unset rows are blank. */
function assetDetails(
  asset: MediaAsset,
  providerLabel: string,
  modelLabel: string,
  voiceLabel: string
): Array<[string, string]> {
  const options = asset.options || {};
  const worded = (id: keyof StudioOptions) =>
    options[id] ? studioValueLabel(id, String(options[id]), asset.kind) : '';
  const duration = asset.durationSeconds || (asset.kind === 'video' ? Number(options.duration) || 0 : 0);
  return [
    [t('Provider'), providerLabel],
    [t('Model'), modelLabel],
    [t('Video task'), worded('videoOperation')],
    [t('Aspect'), options.aspectRatio ? pillLabel(options.aspectRatio) : ''],
    [t('Resolution'), options.resolution ? pillLabel(options.resolution) : ''],
    [t('Size'), options.size ? pillLabel(options.size) : ''],
    [t('Quality'), options.quality ? pillLabel(options.quality) : ''],
    [t('Image background'), backgroundLabel(String(options.background || ''))],
    [t('Thinking level'), options.thinking && options.thinking !== 'auto' ? pillLabel(options.thinking) : ''],
    [t('Format'), worded('format')],
    [t('Frames'), options.frames ? String(options.frames) : ''],
    [t('Google Search'), worded('search')],
    [t('Voice'), voiceLabel],
    [t('Duration'), duration ? `${duration}s` : ''],
    [t('Audio'), options.audio ? (options.audio === 'off' ? t('Off') : t('On')) : ''],
    [t('Credits used'), asset.credits ? asset.credits.toLocaleString() : ''],
    [t('File size'), formatBytes(asset.bytes)],
    [
      t('Created'),
      new Date(asset.createdAt).toLocaleString(uiFormatLocale(), {
        dateStyle: 'medium',
        timeStyle: 'short',
        ...timeFormatOptions(),
      }),
    ],
  ];
}

function StudioDetailStage({
  asset,
  displayUrl,
  posterUrl,
  mediaSrc,
  localTransport,
  mediaForeground,
  onClose,
  onNext,
  onPrevious,
  onUrlBroken,
  onZoomedChange,
}: {
  asset: MediaAsset;
  displayUrl: string;
  posterUrl: string | undefined;
  /** The clip a video or a sound plays, absent while the window is in the background. */
  mediaSrc: string | undefined;
  localTransport: boolean;
  mediaForeground: boolean;
  onClose: () => void;
  onNext?: () => void;
  onPrevious?: () => void;
  onUrlBroken: (assetId: string, variant: string) => void;
  onZoomedChange: (zoomed: boolean) => void;
}) {
  const videoKey = mediaForeground ? 'foreground' : 'suspended';
  const videoPreload = mediaForeground && localTransport ? 'metadata' : 'none';
  const { swiped, startSwipe, endSwipe, cancelSwipe } = useSwipePaging(onNext, onPrevious);
  let media: ReactNode;
  if (asset.kind === 'video') {
    media = (
      // biome-ignore lint/a11y/useMediaCaption: generated clips have no caption track
      <video
        key={videoKey}
        src={mediaSrc}
        poster={posterUrl}
        controls={mediaForeground}
        autoPlay={mediaForeground && localTransport}
        playsInline
        preload={videoPreload}
        onError={() => onUrlBroken(asset.id, 'original')}
      />
    );
  } else if (asset.kind === 'audio') {
    // A sound waits for the user to play it.
    media = (
      <div className="studio-detail-audio">
        <AudioLines size={56} aria-hidden="true" />
        {/* biome-ignore lint/a11y/useMediaCaption: generated sound has no caption track */}
        <audio
          key={videoKey}
          src={mediaSrc}
          controls={mediaForeground}
          preload={videoPreload}
          onError={() => onUrlBroken(asset.id, 'original')}
        />
      </div>
    );
  }
  return (
    <div
      className="studio-detail-stage"
      data-media={asset.kind}
      onPointerDown={startSwipe}
      onPointerUp={endSwipe}
      onPointerCancel={cancelSwipe}
    >
      {media ?? (
        <StudioZoomImage
          key={asset.id}
          src={displayUrl}
          swiped={swiped}
          cancelSwipe={cancelSwipe}
          onError={() => onUrlBroken(asset.id, 'display')}
          onZoomedChange={onZoomedChange}
        />
      )}
      {onPrevious ? (
        <button
          type="button"
          className="studio-detail-nav"
          data-direction="previous"
          aria-label={t('Previous')}
          onClick={onPrevious}
        >
          <ChevronLeft size={18} aria-hidden="true" />
        </button>
      ) : null}
      {onNext ? (
        <button
          type="button"
          className="studio-detail-nav"
          data-direction="next"
          aria-label={t('Next')}
          onClick={onNext}
        >
          <ChevronRight size={18} aria-hidden="true" />
        </button>
      ) : null}
      <button type="button" className="studio-detail-stage-close" aria-label={t('Close preview')} onClick={onClose}>
        <X size={16} aria-hidden="true" />
      </button>
    </div>
  );
}

function StudioDetailPrompt({
  asset,
  copied,
  promptOpen,
  onCopyPrompt,
  onReusePrompt,
  onTogglePrompt,
}: {
  asset: MediaAsset;
  copied: boolean;
  promptOpen: boolean;
  onCopyPrompt: (asset: MediaAsset) => void;
  onReusePrompt: (asset: MediaAsset) => void;
  onTogglePrompt: () => void;
}) {
  const [promptClamped, setPromptClamped] = useState(false);
  const promptNode = useRef<HTMLParagraphElement>(null);

  // Show all appears only when the line clamp actually cut the prompt.
  const prompt = asset.prompt;
  useLayoutEffect(() => {
    const node = promptNode.current;
    if (!node || promptOpen || !prompt) {
      if (!prompt) setPromptClamped(false);
      return undefined;
    }
    const measure = () => setPromptClamped(node.scrollHeight > node.clientHeight + 1);
    measure();
    if (typeof ResizeObserver !== 'function') return undefined;
    const observer = new ResizeObserver(measure);
    observer.observe(node);
    return () => observer.disconnect();
  }, [prompt, promptOpen]);

  return (
    <section className="studio-detail-block studio-detail-block--prompt">
      <div className="studio-detail-block-head">
        <span>{t('PROMPT')}</span>
        <span className="studio-detail-block-tools">
          {promptOpen || promptClamped ? (
            <button type="button" aria-expanded={promptOpen} onClick={onTogglePrompt}>
              {promptOpen ? t('Show less') : t('Show all')}
            </button>
          ) : null}
          <button
            type="button"
            aria-label={copied ? t('Copied') : t('Copy')}
            title={copied ? t('Copied') : t('Copy')}
            onClick={() => onCopyPrompt(asset)}
          >
            <Copy size={12} aria-hidden="true" />
            <span className="studio-detail-tool-label">{copied ? t('Copied') : t('Copy')}</span>
          </button>
          <button
            type="button"
            aria-label={t('Reuse prompt')}
            title={t('Reuse prompt')}
            onClick={() => onReusePrompt(asset)}
          >
            <PencilLine size={12} aria-hidden="true" />
            <span className="studio-detail-tool-label">{t('Reuse prompt')}</span>
          </button>
        </span>
      </div>
      {/* biome-ignore lint/a11y/useKeyWithClickEvents: pointer shortcut that expands the prompt; the full text remains readable without it */}
      <p
        ref={promptNode}
        className="studio-detail-prompt"
        data-open={promptOpen ? 'true' : undefined}
        onClick={onTogglePrompt}
      >
        {asset.prompt}
      </p>
    </section>
  );
}

/** Regenerate first, its credits beside it when the work spent any, then the work's own actions: as a
 *  reference, into a video, download, its folder, delete. */
function StudioDetailActions({
  asset,
  referenceAction,
  makeVideo,
  remote,
  onMakeVideo,
  onOpenAsset,
  onOpenFolder,
  onRegenerate,
  onRemove,
  onSave,
  onUseAsReference,
}: {
  asset: MediaAsset;
  referenceAction: StudioActionState;
  /** Whether a lane makes videos from this image or follows this sound, and why when not. */
  makeVideo: StudioActionState;
  remote: boolean;
  onMakeVideo: (asset: MediaAsset) => void;
  onOpenAsset: (asset: MediaAsset) => void;
  onOpenFolder: (asset: MediaAsset) => void;
  onRegenerate: (asset: MediaAsset) => void;
  onRemove: (asset: MediaAsset) => void;
  onSave: (asset: MediaAsset) => void;
  onUseAsReference: (asset: MediaAsset) => void;
}) {
  const runCredits = asset.credits ? Math.round(asset.credits * mediaJobCount(asset)) : 0;
  return (
    <div className="studio-detail-actions">
      <button
        type="button"
        className="studio-detail-primary"
        disabled={!asset.prompt.trim()}
        onClick={() => onRegenerate(asset)}
      >
        <RotateCcw size={14} aria-hidden="true" />
        <span>{t('Regenerate')}</span>
        {runCredits ? (
          <span className="studio-detail-credits">
            <Zap size={12} aria-hidden="true" />
            {runCredits.toLocaleString()}
          </span>
        ) : null}
      </button>
      <button
        type="button"
        disabled={!referenceAction.enabled || Boolean(referenceAction.busy)}
        aria-busy={referenceAction.busy || undefined}
        data-tooltip={!referenceAction.enabled && referenceAction.reason ? referenceAction.reason : undefined}
        onClick={() => onUseAsReference(asset)}
      >
        {referenceAction.busy ? (
          <ProgressSpinner size={16} className="studio-spinner" aria-hidden="true" />
        ) : asset.kind === 'image' ? (
          <ImagePlus size={16} aria-hidden="true" />
        ) : (
          <Paperclip size={16} aria-hidden="true" />
        )}
        <span>{t('As reference')}</span>
      </button>
      {asset.kind !== 'video' ? (
        <button
          type="button"
          disabled={!makeVideo.enabled || Boolean(makeVideo.busy)}
          aria-busy={makeVideo.busy || undefined}
          data-tooltip={!makeVideo.enabled && makeVideo.reason ? makeVideo.reason : undefined}
          onClick={() => onMakeVideo(asset)}
        >
          {makeVideo.busy ? (
            <ProgressSpinner size={16} className="studio-spinner" aria-hidden="true" />
          ) : (
            <Clapperboard size={16} aria-hidden="true" />
          )}
          <span>{t('To video')}</span>
        </button>
      ) : null}
      {/* The file's own actions name themselves on the button too: a short compact bar shows their glyphs alone. */}
      <button
        type="button"
        className="studio-detail-download"
        aria-label={remote ? t('Save') : t('Download')}
        data-tooltip={remote ? undefined : t('Download')}
        onClick={() => onSave(asset)}
      >
        <Download size={16} aria-hidden="true" />
        <span>{remote ? t('Save') : t('Download')}</span>
      </button>
      {remote ? null : (
        <button
          type="button"
          className="studio-detail-open-app"
          aria-label={t('Open in default app')}
          data-tooltip={t('Open in default app')}
          onClick={() => onOpenAsset(asset)}
        >
          <ExternalLink size={16} aria-hidden="true" />
          <span>{t('Open')}</span>
        </button>
      )}
      {remote ? null : (
        <button
          type="button"
          className="studio-detail-folder"
          aria-label={isSshConnectionWindow() ? t('Reveal in Files') : t('Folder')}
          data-tooltip={isSshConnectionWindow() ? t('Reveal in Files') : t('Open folder')}
          onClick={() => onOpenFolder(asset)}
        >
          <FolderOpen size={16} aria-hidden="true" />
          <span>{isSshConnectionWindow() ? t('Reveal in Files') : t('Folder')}</span>
        </button>
      )}
      <button
        type="button"
        className="studio-detail-danger"
        aria-label={t('Delete')}
        data-tooltip={remote ? undefined : t('Delete')}
        onClick={() => onRemove(asset)}
      >
        <Trash2 size={16} aria-hidden="true" />
        <span>{t('Delete')}</span>
      </button>
    </div>
  );
}

/** One rework that runs at a size or a rate: its choices side by side, or one menu where the rail is
 *  narrow. */
function StudioDetailEditChoice({
  icon: Icon,
  label,
  values,
  valueLabel = (value) => value,
  choiceLabel,
  onPick,
}: {
  icon: LucideIcon;
  label: string;
  values: readonly string[];
  valueLabel?: (value: string) => string;
  /** The words a screen reader hears for one choice. */
  choiceLabel: (value: string) => string;
  onPick: (value: string) => void;
}) {
  return (
    <div className="studio-detail-edit">
      <Icon size={15} aria-hidden="true" />
      <span>{label}</span>
      <span className="studio-detail-edit-sizes">
        {values.map((value) => (
          <button key={value} type="button" aria-label={choiceLabel(valueLabel(value))} onClick={() => onPick(value)}>
            {valueLabel(value)}
          </button>
        ))}
      </span>
      <OpenSelect
        className="studio-detail-edit-pick"
        ariaLabel={label}
        leading={<Icon size={15} aria-hidden="true" />}
        displayValue={label}
        value=""
        options={values.map((value) => ({ value, label: valueLabel(value) }))}
        onChange={onPick}
      />
    </div>
  );
}

/** Dreamina's reworks of a finished video: upscaled, smoothed to a frame rate, turned into a depth video,
 *  or a draft rendered in full. Each is a run of its own that lands in the gallery, bounded by the per-run
 *  credit limit. */
function StudioDetailEdits({
  asset,
  creditLimit,
  onEdit,
}: {
  asset: MediaAsset;
  creditLimit: number | null;
  onEdit: (asset: MediaAsset, model: string, options: Record<string, string>) => void;
}) {
  const run = (model: string, option: string) => (value: string) => onEdit(asset, model, { [option]: value });
  const draftSizes = asset.dreaminaDraft?.resolutions ?? [];
  return (
    <section className="studio-detail-block studio-detail-block--edits">
      <div className="studio-detail-block-head">
        <span>{t('POST-PROCESSING')}</span>
      </div>
      {draftSizes.length ? (
        <StudioDetailEditChoice
          icon={Film}
          label={t('Full render')}
          values={draftSizes}
          valueLabel={pillLabel}
          choiceLabel={(size) => t('Full render at {{size}}', { size })}
          onPick={run(STUDIO_EDIT_PROMOTE, 'resolution')}
        />
      ) : null}
      <StudioDetailEditChoice
        icon={ImageUpscale}
        label={t('Upscale')}
        values={VIDEO_UPSCALE_SIZES}
        choiceLabel={(size) => t('Upscale to {{size}}', { size })}
        onPick={run(STUDIO_EDIT_UPSCALE, 'resolution')}
      />
      <StudioDetailEditChoice
        icon={Gauge}
        label={t('Smooth motion')}
        values={MOTION_RATES}
        valueLabel={(fps) => `${fps} fps`}
        choiceLabel={(rate) => t('Smooth motion at {{rate}}', { rate })}
        onPick={run(STUDIO_EDIT_INTERPOLATE, 'fps')}
      />
      <StudioDetailEditChoice
        icon={Layers}
        label={t('Depth video')}
        values={DEPTH_SIZES}
        choiceLabel={(size) => t('Depth video at {{size}}', { size })}
        onPick={run(STUDIO_EDIT_DEPTH, 'resolution')}
      />
      {creditLimit !== null ? (
        <p className="studio-detail-edit-note">
          {t('On Dreamina, up to {{credits}} credits', { credits: creditLimit })}
        </p>
      ) : null}
    </section>
  );
}

/** The edits of a finished picture, made by the model picked for them: its background cut out, an
 *  upscale, a change in words to an area painted on it or to all of it, or its frame widened. Each is a
 *  run of its own that lands in the gallery. */
function StudioDetailImageEdits({
  asset,
  engines,
  engine,
  creditLimit,
  onEdit,
  onPaint,
  onPickEngine,
}: {
  asset: MediaAsset;
  engines: readonly StudioEditEngine[];
  engine: StudioEditEngine;
  /** The most one run may spend, when the engine spends connector credits. */
  creditLimit: number | null;
  onEdit: (asset: MediaAsset, edit: Omit<StudioEdit, 'assetId'>) => void;
  onPaint: (asset: MediaAsset) => void;
  onPickEngine: (key: string) => void;
}) {
  const { cutout, upscale, area, retouch, expand } = engine.edits;
  const spend =
    creditLimit !== null ? t('On Dreamina, up to {{credits}} credits', { credits: creditLimit }) : undefined;
  return (
    <section className="studio-detail-block studio-detail-block--edits studio-detail-block--image-edits">
      <div className="studio-detail-block-head">
        <span>{t('EDIT')}</span>
        {engines.length > 1 ? (
          <OpenSelect
            className="studio-detail-edit-engine"
            ariaLabel={t('Edit with')}
            tooltip={spend}
            value={studioEditEngineKey(engine)}
            displayValue={engine.label}
            options={engines.map((entry) => ({
              value: studioEditEngineKey(entry),
              label: entry.label,
              description: entry.laneLabel,
            }))}
            onChange={onPickEngine}
          />
        ) : (
          <span className="studio-detail-edit-engine" data-tooltip={spend}>
            {engine.label}
          </span>
        )}
      </div>
      {spend ? <p className="studio-detail-edit-note">{spend}</p> : null}
      <div className="studio-detail-edit-tools">
        {cutout ? (
          <button type="button" className="studio-detail-edit" onClick={() => onEdit(asset, { id: 'cutout' })}>
            <Eraser size={15} aria-hidden="true" />
            <span>{t('Remove background')}</span>
          </button>
        ) : null}
        {area || retouch ? (
          <button type="button" className="studio-detail-edit" onClick={() => onPaint(asset)}>
            <Brush size={15} aria-hidden="true" />
            <span>{t('Edit an area')}</span>
          </button>
        ) : null}
        {upscale?.resolutions.length ? (
          <OpenSelect
            className="studio-detail-edit-menu"
            ariaLabel={t('Upscale')}
            leading={<ImageUpscale size={15} aria-hidden="true" />}
            displayValue={t('Upscale')}
            value=""
            options={upscale.resolutions.map((resolution) => ({ value: resolution, label: resolution }))}
            onChange={(resolution) => onEdit(asset, { id: 'upscale', resolution })}
          />
        ) : null}
        {expand?.ratios.length ? (
          <OpenSelect
            className="studio-detail-edit-menu"
            ariaLabel={t('Expand image')}
            leading={<Expand size={15} aria-hidden="true" />}
            displayValue={t('Expand image')}
            value=""
            menuMinWidth={232}
            tiles={4}
            options={expand.ratios
              .map((ratio) => ({ value: ratio, label: ratio }))
              .sort(byShape)
              .map((option) => ({ ...option, leading: <RatioShape value={option.value} /> }))}
            onChange={(ratio) => onEdit(asset, { id: 'expand', ratio })}
          />
        ) : null}
      </div>
    </section>
  );
}

let suggestionPurifier: Promise<(html: string) => string> | null = null;

/** DOMPurify of its own: other surfaces add hooks to the shared instance that would strip these links.
 *  A leading `<style>` stays only with FORCE_BODY. */
function cleanSuggestions(html: string): Promise<string> {
  suggestionPurifier ??= import('dompurify').then(({ default: DOMPurify }) => {
    const purifier = DOMPurify(window);
    return (source: string) => purifier.sanitize(source, { FORCE_BODY: true });
  });
  return suggestionPurifier.then((clean) => clean(html));
}

/** The searches Google ran for a grounded result, in the markup Google renders for them and must be shown
 *  as given: sanitized into a shadow root so its styles stay inside, each chip opening that search in the
 *  browser. */
function StudioSearchSuggestions({ html }: { html: string }) {
  const host = useRef<HTMLDivElement>(null);
  useEffect(() => {
    let live = true;
    void cleanSuggestions(html).then((clean) => {
      const node = host.current;
      if (!live || !node) return;
      (node.shadowRoot ?? node.attachShadow({ mode: 'open' })).innerHTML = clean;
    });
    return () => {
      live = false;
    };
  }, [html]);
  return (
    // biome-ignore lint/a11y/useKeyWithClickEvents lint/a11y/noStaticElementInteractions: the chips are links in the shadow root (Enter on one clicks it); this only routes their click to the browser
    <div
      ref={host}
      className="studio-detail-suggestions"
      onClick={(event) => {
        const link = event.nativeEvent.composedPath().find((target) => target instanceof HTMLAnchorElement);
        if (!(link instanceof HTMLAnchorElement)) return;
        event.preventDefault();
        if (link.protocol === 'https:') void window.mixdogDesktop?.openExternal?.(link.href).catch(() => undefined);
      }}
    />
  );
}

/** Every loaded work as a strip under the stage, the open one marked and the results of one run framed
 *  together. */
function StudioDetailFilm({
  asset,
  assets,
  thumbUrl,
  onSelect,
}: {
  asset: MediaAsset;
  assets: readonly MediaAsset[];
  thumbUrl: (asset: MediaAsset) => string;
  onSelect: (asset: MediaAsset) => void;
}) {
  const strip = useRef<HTMLDivElement>(null);
  // The open work is centred in the strip; only the strip scrolls, never the page around it.
  // biome-ignore lint/correctness/useExhaustiveDependencies: the strip recentres when another work opens
  useEffect(() => {
    const node = strip.current;
    const current = node?.querySelector<HTMLElement>('[aria-current="true"]');
    if (!node || !current) return;
    node.scrollLeft = Math.max(0, current.offsetLeft - (node.clientWidth - current.offsetWidth) / 2);
  }, [asset.id]);
  const runs: MediaAsset[][] = [];
  for (const entry of assets) {
    const last = runs.at(-1);
    const run = entry.jobId && entry.outputIndex !== undefined ? entry.jobId : '';
    if (run && last?.[0]?.jobId === run && last[0].outputIndex !== undefined) last.push(entry);
    else runs.push([entry]);
  }
  const thumb = (entry: MediaAsset) => {
    // A sound has no picture to show.
    const src = entry.kind === 'audio' ? '' : thumbUrl(entry);
    return (
      <button
        key={entry.id}
        type="button"
        className="studio-detail-film-thumb"
        aria-label={assetLabel(entry)}
        aria-current={entry.id === asset.id ? 'true' : undefined}
        onClick={() => onSelect(entry)}
      >
        {src ? <img src={src} alt="" loading="lazy" draggable={false} /> : null}
        {entry.kind === 'audio' ? <AudioLines size={16} aria-hidden="true" /> : null}
      </button>
    );
  };
  return (
    // biome-ignore lint/a11y/useAriaPropsSupportedByRole: label names the strip without adding a role, which would change screen-reader semantics
    <div className="studio-detail-film" ref={strip} aria-label={t('Generated media')}>
      {runs.map((run) =>
        run.length > 1 ? (
          <span key={run[0]?.id} className="studio-detail-film-run">
            {run.map(thumb)}
          </span>
        ) : (
          run.map(thumb)
        )
      )}
    </div>
  );
}

const VIEWER_FOCUSABLE =
  'button:not(:disabled), input:not(:disabled), textarea:not(:disabled), select:not(:disabled), a[href], ' +
  'video[controls], audio[controls], [tabindex]:not([tabindex="-1"])';

const VIDEO_UPSCALE_SIZES = ['2K', '4K'] as const;
const MOTION_RATES = ['30', '60'] as const;
const DEPTH_SIZES = ['480p', '720p'] as const;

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
  /** Dreamina's reworks of a video, offered when it is connected; the most one may spend. */
  edits: { creditLimit: number | null } | null;
  /** The models that edit pictures, the one an edit runs on, and the most a run of it may spend. */
  imageEdits: { engines: readonly StudioEditEngine[]; engine: StudioEditEngine; creditLimit: number | null } | null;
  filmThumb: (asset: MediaAsset) => string;
  localTransport: boolean;
  mediaForeground: boolean;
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
            mediaSrc={mediaForeground ? originalUrl : undefined}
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
                  {t('{{index}} of {{count}} in this run', { index: runPlace, count: run.length })}
                </span>
              ) : null}
            </b>
            <button type="button" className="studio-detail-close" aria-label={t('Close preview')} onClick={onClose}>
              <X size={16} aria-hidden="true" />
            </button>
          </header>
          <div className="studio-detail-body">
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
              <StudioDetailEdits asset={asset} creditLimit={edits.creditLimit} onEdit={onEdit} />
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
