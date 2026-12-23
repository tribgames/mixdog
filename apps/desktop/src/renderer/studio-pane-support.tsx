import type { Dispatch, SetStateAction } from 'react';
import { t } from './i18n';
import type { StudioOptionRow, StudioSliderRow } from './studio-route-menu-model';
import { runStudioThumbnailTask } from './studio-thumbnail-task';
import { type posterFromVideo, thumbFromImage } from './studio-media-decode';
import {
  studioDurationRangeFor,
  studioDurationsFor,
  studioPickWay,
  studioResolutionsFor,
  studioSentOptions,
  studioVideoWay,
  studioWayReworks,
} from './studio-request-options';
import {
  callCapability,
  mediaCountLabel,
  type modelControls,
  pillLabel,
  type MediaAsset,
  type MediaAssetRead,
  type MediaKind,
  type StudioApi,
  type StudioOptions,
} from './studio-support';

// Thumbnails are round-trip bound, not byte bound: a strictly sequential loop
// paid one full relay round trip per tile.
const THUMB_CONCURRENCY = 4;
export const EAGER_THUMB_COUNT = 12;
export const STUDIO_NARROW_PANE = 760;
// Gallery density steps: columns per row. The slider presents these in reverse
// so moving right follows the familiar smaller → larger thumbnail direction.
export const TILE_SIZES = [3, 4, 5, 6] as const;
export const TILE_SIZE_KEY = 'mixdog.studio-tile-size';
export const RATIO_CACHE_KEY = 'mixdog.studio-tile-ratios';
export const DISMISSED_JOBS_KEY = 'mixdog.studio-dismissed-jobs';
let videoPosterFallbackTail: Promise<void> = Promise.resolve();

export function scheduleVideoPosterFallback<T>(task: () => Promise<T>): Promise<T> {
  const result = videoPosterFallbackTail.then(task, task);
  videoPosterFallbackTail = result.then(
    () => undefined,
    () => undefined
  );
  return result;
}

function thumbnailPayload(dataUrl: string): { mime: string; base64: string } | null {
  const match = /^data:([^;,]+);base64,(.+)$/.exec(dataUrl);
  return match ? { mime: match[1], base64: match[2] } : null;
}

/** One asset's original bytes and their media type. */
export interface MediaBytes {
  bytes: ArrayBuffer;
  mime: string;
}

export function base64Bytes(base64: string): ArrayBuffer {
  const binary = atob(base64);
  const bytes = new Uint8Array(binary.length);
  for (let index = 0; index < binary.length; index += 1) bytes[index] = binary.charCodeAt(index);
  return bytes.buffer;
}

/** Media types whose files carry another extension than their subtype. */
const MIME_EXTENSIONS: Record<string, string> = {
  'audio/mpeg': 'mp3',
  'audio/x-wav': 'wav',
  'audio/wave': 'wav',
  'audio/mp4': 'm4a',
  'audio/x-m4a': 'm4a',
};
const KIND_EXTENSIONS: Record<MediaKind, string> = { image: 'png', video: 'mp4', audio: 'mp3' };

/** The extension a file of `mime` carries, else its kind's usual one. */
export function studioMediaExtension(mime: string, kind: MediaKind): string {
  const type = mime.split(';')[0].trim().toLowerCase();
  return MIME_EXTENSIONS[type] || type.split('/')[1]?.replace(/[^a-z0-9.+-]/gi, '') || KIND_EXTENSIONS[kind];
}

/** A file's media type, without its parameters, when it names one: `application/octet-stream` says no more than no
 *  type at all. */
export function namedFileType(type: string): string {
  const named = type.split(';')[0].trim().toLowerCase();
  return named === 'application/octet-stream' ? '' : named;
}

/** A named file for the device share sheet or the reference reader. */
export function mediaFile(asset: MediaAsset, media: MediaBytes): File {
  return new File([media.bytes], `mixdog-${asset.id}.${studioMediaExtension(media.mime, asset.kind)}`, {
    type: media.mime,
  });
}

/** The name a picture is opened and saved under. */
export function studioReferenceName(reference: { mime: string }, index: number): string {
  const extension = reference.mime.split('/')[1]?.replace(/[^a-z0-9.+-]/gi, '') || 'png';
  return `reference-${index + 1}.${extension}`;
}

export function startStudioThumbnailHydration({
  api,
  assetUrl,
  captureVideoPoster,
  failedThumbsRef,
  loadedThumbsRef,
  localTransport,
  setDurations,
  setFailedThumbs,
  setThumbs,
  thumbFallbacks,
  thumbsRef,
  visibleAssets,
}: {
  api: StudioApi | undefined;
  assetUrl: (assetId: string, variant: string) => string;
  captureVideoPoster: typeof posterFromVideo;
  failedThumbsRef: { current: Record<string, boolean> };
  loadedThumbsRef: { current: Record<string, boolean> };
  localTransport: boolean;
  setDurations: Dispatch<SetStateAction<Record<string, number>>>;
  setFailedThumbs: (next: Record<string, boolean>) => void;
  setThumbs: (next: Record<string, string>) => void;
  thumbFallbacks: Record<string, true>;
  thumbsRef: { current: Record<string, string> };
  visibleAssets: MediaAsset[];
}): () => void {
  let stopped = false;
  const controller = new AbortController();
  // The active mode owns this queue: a global first-24 cutoff would strand
  // older clips whenever newer images occupied those slots.
  // A sound has no still to hydrate.
  const queue = visibleAssets.filter(
    (asset, assetIndex) =>
      asset.kind !== 'audio' &&
      !loadedThumbsRef.current[asset.id] &&
      !thumbsRef.current[asset.id] &&
      !failedThumbsRef.current[asset.id] &&
      (thumbFallbacks[asset.id] ||
        !assetUrl(asset.id, 'thumb') ||
        // Hidden/unfocused Electron windows throttle short timers, so waiting
        // for onStall recreated a multi-second spinner. Hydrate only the eager
        // local image window immediately; one worker bounds original decoding.
        (localTransport && asset.kind === 'image' && assetIndex < EAGER_THUMB_COUNT))
  );
  const rememberDuration = (id: string, seconds: number) => {
    if (!seconds) return;
    setDurations((current) => (current[id] ? current : { ...current, [id]: seconds }));
  };
  const rememberThumb = (asset: MediaAsset, url: string, durationSeconds = 0): void => {
    // The direct request can win while fallback is decoding. In that case
    // keep the already-painted image instead of swapping sources and briefly
    // showing a second loader.
    if (!url || stopped || loadedThumbsRef.current[asset.id]) return;
    thumbsRef.current = { ...thumbsRef.current, [asset.id]: url };
    setThumbs(thumbsRef.current);
    const payload = thumbnailPayload(url);
    if (!payload || !localTransport) return;
    void callCapability(api, 'cacheMediaThumbnail', [
      asset.id,
      {
        ...payload,
        durationSeconds,
      },
    ]).catch(() => undefined);
  };
  const hydrate = async (asset: MediaAsset, signal: AbortSignal): Promise<void> => {
    if (localTransport && asset.kind === 'image') {
      const result = (await callCapability(api, 'readMediaAsset', [
        asset.id,
        {
          variant: 'thumb',
          allowOriginal: true,
          generate: false,
        },
      ])) as MediaAssetRead | null;
      if (signal.aborted) return;
      if (!result?.base64) throw new Error('thumbnail data unavailable');
      const mime = result.mime || asset.mime || 'image/png';
      const thumbnail =
        result.variant === 'thumb'
          ? `data:${mime};base64,${result.base64}`
          : await thumbFromImage(new Blob([base64Bytes(result.base64)], { type: mime }));
      if (signal.aborted) return;
      if (!thumbnail) throw new Error('thumbnail decode failed');
      rememberThumb(asset, thumbnail);
      return;
    }
    const result = (await callCapability(api, 'readMediaAsset', [
      asset.id,
      {
        variant: 'thumb',
        allowOriginal: false,
      },
    ])) as MediaAssetRead | null;
    if (signal.aborted) return;
    // Runtime metadata only carries a duration for some lanes; the poster
    // probe is authoritative for the tile badge.
    let durationSeconds = Number(result?.durationSeconds) || 0;
    const returnedMime = String(result?.mime || '');
    const hasStillThumb = Boolean(
      result?.base64 &&
        !result.downgraded &&
        (asset.kind !== 'video' ||
          (!returnedMime.startsWith('video/') && (result.variant === 'thumb' || !result.variant)))
    );
    if (hasStillThumb && result?.base64) {
      const raw = `data:${returnedMime || 'image/png'};base64,${result.base64}`;
      rememberDuration(asset.id, durationSeconds);
      rememberThumb(asset, raw, durationSeconds);
      return;
    }
    if (asset.kind === 'video' && localTransport) {
      // Stream the original clip over the media protocol instead of pulling it
      // through one RPC reply, which breaks the core socket on large clips.
      const streamUrl = assetUrl(asset.id, 'original');
      if (!streamUrl) throw new Error('thumbnail data unavailable');
      // One decoder at a time: retaining a live <video> per tile previously
      // exhausted Windows GPU resources and blacked the renderer window.
      const poster = await scheduleVideoPosterFallback(() => {
        if (signal.aborted) throw new Error('thumbnail hydration cancelled');
        return captureVideoPoster(streamUrl, undefined, signal);
      });
      if (signal.aborted) return;
      if (!poster.url) throw new Error('thumbnail decode failed');
      durationSeconds = poster.duration || durationSeconds;
      rememberDuration(asset.id, durationSeconds);
      rememberThumb(asset, poster.url, durationSeconds);
      return;
    }
    throw new Error('thumbnail data unavailable');
  };
  void (async () => {
    const worker = async (): Promise<void> => {
      while (!stopped) {
        const asset = queue.shift();
        if (!asset) return;
        try {
          await runStudioThumbnailTask((signal) => hydrate(asset, signal), controller.signal);
        } catch {
          if (stopped) return;
          // A failed attempt is terminal for this pane, not an endless spinner
          // or an implicit retry whenever another asset updates the gallery.
          failedThumbsRef.current = { ...failedThumbsRef.current, [asset.id]: true };
          setFailedThumbs(failedThumbsRef.current);
        }
      }
    };
    await Promise.all(Array.from({ length: localTransport ? 1 : THUMB_CONCURRENCY }, () => worker()));
  })();
  return () => {
    stopped = true;
    controller.abort();
  };
}

/** A file format as it is written: PNG, JPEG, WebP, GIF. */
function formatLabel(value: string): string {
  return value === 'webp' ? 'WebP' : value.toUpperCase();
}

/** A background or reference-mode value as the user reads it; other lane vocabulary keeps its cased form. */
export function studioValueLabel(id: string, value: string, kind: MediaKind): string {
  if (id === 'background') {
    if (value === 'transparent') return t('Transparent');
    if (value === 'opaque') return t('Opaque');
  }
  if (id === 'referenceMode') {
    if (value === 'm2v') return t('Omni reference');
    return value === 'references' ? t('Reference images') : t('First and last frame');
  }
  if (id === 'audio') return value === 'off' ? t('Off') : t('On');
  if (id === 'format') return formatLabel(value);
  if (id === 'frames') return t('{{count}} frames', { count: Number(value) || 0 });
  if (id === 'search') {
    if (value === 'web') return t('Web');
    return value === 'image' ? t('Web and images') : t('Off');
  }
  if (id === 'videoOperation') {
    if (value === 'edit') return t('Edit video');
    return value === 'extend' ? t('Extend video') : t('New video');
  }
  if (id === 'count') return mediaCountLabel(kind, Number(value) || 1);
  return pillLabel(value);
}

/** A way of making a video as the user reads it: what it does to its video, or how it reads its pictures. */
export function studioWayLabel(controls: ReturnType<typeof modelControls>, way: string): string {
  if (way === 'first_last_frame' && (controls.maxFrames ?? 1) < 2) return t('First frame');
  return studioValueLabel(studioWayReworks(controls, way) ? 'videoOperation' : 'referenceMode', way, 'video');
}

/** A model-chosen voice a select row shows in place of an empty option. */
const STUDIO_AUTO_VOICE = 'auto';

/** The selected model's control contract as composer rows. Raw lane
 *  vocabulary ("auto", "1k") reads as noise next to the model name, so rows
 *  show a cased label while the value stays native. */
export function studioRouteRows({
  controls,
  disabled,
  kind,
  way,
  options,
  setOptions,
  referenceCount,
}: {
  controls: ReturnType<typeof modelControls>;
  disabled: boolean;
  kind: MediaKind;
  /** The way the video is made: a rework sets its length by its video. */
  way: string;
  options: StudioOptions;
  setOptions: Dispatch<SetStateAction<StudioOptions>>;
  /** Optional count of attached reference pictures when known. */
  referenceCount?: number;
}): { routeRows: StudioOptionRow[]; durationSlider: StudioSliderRow | null } {
  const effectiveOptions =
    way && way !== studioVideoWay(controls, kind, options) ? studioPickWay(options, controls, way) : options;
  const operation = studioWayReworks(controls, way) ? way : '';
  const optionRow = (
    id: string,
    label: string,
    values: readonly string[],
    current: string,
    onPick: (value: string) => void
  ): StudioOptionRow => ({
    id,
    label,
    options: values.map((value) => ({ value, label: studioValueLabel(id, value, kind) })),
    value: current,
    valueLabel: studioValueLabel(id, current, kind),
    disabled,
    onPick,
  });
  // Each row shows what the run sends, while `options` keeps remembered values a stand-in model does not list.
  const sent = studioSentOptions(controls, kind, effectiveOptions, referenceCount);
  const resolutions = studioResolutionsFor(controls, kind, effectiveOptions, referenceCount);
  const durations = studioDurationsFor(controls, kind, effectiveOptions, referenceCount);
  const counts = Array.from({ length: controls.maxCount ?? 0 }, (_, index) => String(index + 1));
  const format = sent.format;
  // Frames ride a GIF only where the model lists formats and a frame range, as `requestOptions` sends them.
  const frameRange = controls.format?.length && format === 'gif' ? controls.frameRange : undefined;
  const frameCounts = frameRange
    ? Array.from({ length: Math.max(0, frameRange[1] - frameRange[0] + 1) }, (_, index) =>
        String(frameRange[0] + index)
      )
    : [];
  // Speech reads in the chosen voice; a video lends it to its people. Auto leaves it to the model.
  const voices = kind === 'audio' || controls.maxVoices ? (controls.voices ?? []) : [];
  const voiceRow: StudioOptionRow | null = voices.length
    ? {
        id: 'voice',
        label: t('Voice'),
        options: [
          ...(controls.voiceRequired ? [] : [{ value: STUDIO_AUTO_VOICE, label: t('Auto') }]),
          ...voices.map((voice) => ({ value: voice.id, label: voice.label })),
        ],
        value: sent.voice || STUDIO_AUTO_VOICE,
        valueLabel: voices.find((voice) => voice.id === sent.voice)?.label || t('Auto'),
        disabled,
        onPick: (value) => setOptions((current) => ({ ...current, voice: value === STUDIO_AUTO_VOICE ? '' : value })),
      }
    : null;
  const routeRows: StudioOptionRow[] = [];
  const pushStringOption = (
    id: 'aspectRatio' | 'resolution' | 'size' | 'quality' | 'background' | 'thinking' | 'format' | 'search' | 'audio',
    label: string,
    values: readonly string[] | undefined
  ) => {
    if (!values?.length) return;
    routeRows.push(
      optionRow(id, label, values, sent[id], (value) => setOptions((current) => ({ ...current, [id]: value })))
    );
  };
  pushStringOption('aspectRatio', t('Aspect'), controls.aspectRatio);
  pushStringOption('resolution', t('Resolution'), resolutions);
  pushStringOption('size', t('Size'), controls.size);
  pushStringOption('quality', t('Quality'), controls.quality);
  pushStringOption('background', t('Image background'), controls.background);
  pushStringOption('thinking', t('Thinking level'), controls.thinking);
  pushStringOption('format', t('Format'), controls.format);
  if (frameCounts.length) {
    routeRows.push(
      optionRow('frames', t('Frames'), frameCounts, String(sent.frames), (value) =>
        setOptions((current) => ({ ...current, frames: Number(value) }))
      )
    );
  }
  pushStringOption('search', t('Google Search'), controls.search);
  if (voiceRow) routeRows.push(voiceRow);
  if (kind === 'video') pushStringOption('audio', t('Audio'), controls.audio);
  if (kind !== 'image' && !operation && durations?.length) {
    routeRows.push(
      optionRow(
        'duration',
        t('Duration'),
        durations.map((value) => `${value}s`),
        `${sent.duration}s`,
        (value) =>
          setOptions((current) => ({
            ...current,
            duration: Number.parseInt(value, 10) || current.duration,
          }))
      )
    );
  }
  if (counts.length > 1) {
    routeRows.push(
      optionRow('count', t('Count'), counts, String(sent.count), (value) =>
        setOptions((current) => ({ ...current, count: Number(value) }))
      )
    );
  }
  // An extension adds its own seconds; an edit keeps the clip's length.
  const range = studioDurationRangeFor(controls, kind, effectiveOptions, referenceCount);
  const durationSlider: StudioSliderRow | null =
    kind !== 'image' && range && (operation === 'extend' || !durations?.length)
      ? {
          label: operation === 'extend' ? t('Extend by') : t('Duration'),
          min: range[0] ?? 1,
          max: range[1] ?? 15,
          value: Math.min(range[1] ?? 15, Math.max(range[0] ?? 1, sent.duration)),
          disabled,
          onChange: (next) => setOptions((current) => ({ ...current, duration: next })),
        }
      : null;
  return { routeRows, durationSlider };
}
