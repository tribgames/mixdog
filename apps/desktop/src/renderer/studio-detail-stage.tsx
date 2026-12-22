import { AudioLines, ChevronLeft, ChevronRight, X } from 'lucide-react';
import { type PointerEvent as ReactPointerEvent, type ReactNode, useEffect, useRef, useState } from 'react';

import { t } from './i18n';
import { useMediaResume } from './media-resume';
import { StudioInputIcon } from './studio-input-icon';
import { assetLabel, type MediaAsset } from './studio-support';
import { StudioZoomImage } from './studio-zoom-image';
import { horizontalSwipe } from './touch-gestures';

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
    const direction = horizontalSwipe(event.clientX - start.x, event.clientY - start.y);
    if (direction === 0) return;
    const page = direction < 0 ? onNext : onPrevious;
    if (!page) return;
    swiped.current = true;
    page();
  };
  const cancelSwipe = () => {
    swipeStart.current = null;
  };
  return { swiped, startSwipe, endSwipe, cancelSwipe };
}

export function StudioDetailStage({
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
  const activeMediaSrc = mediaSrc || undefined;
  const activePosterUrl = posterUrl || undefined;
  const { swiped, startSwipe, endSwipe, cancelSwipe } = useSwipePaging(onNext, onPrevious);
  // A playing clip goes on where it was when its element is made again (the app's return) or its URL is (a reconnect).
  const resume = useMediaResume(`studio\0${asset.id}`, {
    onError: activeMediaSrc ? () => onUrlBroken(asset.id, 'original') : undefined,
  });
  let media: ReactNode;
  if (asset.kind === 'video') {
    media = (
      // biome-ignore lint/a11y/useMediaCaption: generated clips have no caption track
      <video
        key={videoKey}
        ref={resume}
        src={activeMediaSrc}
        poster={activePosterUrl}
        controls={mediaForeground}
        autoPlay={mediaForeground && localTransport}
        playsInline
        preload={videoPreload}
      />
    );
  } else if (asset.kind === 'audio') {
    // A sound waits for the user to play it.
    media = (
      <div className="studio-detail-audio">
        <AudioLines size={56} aria-hidden="true" />
        {/* biome-ignore lint/a11y/useMediaCaption: generated sound has no caption track */}
        <audio key={videoKey} ref={resume} src={activeMediaSrc} controls={mediaForeground} preload={videoPreload} />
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

/** A work's picture in the strip, or the icon of its kind while there is none to show. */
function FilmPicture({ asset, src }: { asset: MediaAsset; src: string }) {
  const [failed, setFailed] = useState('');
  // The gallery withdraws a source that failed; the same address handed back is a new try.
  if (!src && failed) setFailed('');
  if (!src || src === failed) return <StudioInputIcon input={asset.kind} />;
  return <img src={src} alt="" loading="lazy" draggable={false} onError={() => setFailed(src)} />;
}

/** Every loaded work as a strip under the stage, the open one marked and the results of one run framed
 *  together. */
export function StudioDetailFilm({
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
  const thumb = (entry: MediaAsset) => (
    <button
      key={entry.id}
      type="button"
      className="studio-detail-film-thumb"
      aria-label={assetLabel(entry)}
      aria-current={entry.id === asset.id ? 'true' : undefined}
      onClick={() => onSelect(entry)}
    >
      {/* A sound has no picture to show. */}
      <FilmPicture asset={entry} src={entry.kind === 'audio' ? '' : thumbUrl(entry)} />
    </button>
  );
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
