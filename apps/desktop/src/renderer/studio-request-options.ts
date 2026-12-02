import type {
  MediaControls,
  MediaKind,
  RecordValue,
  StudioClip,
  StudioInput,
  StudioOptions,
  StudioRoom,
} from './studio-support';

/** The ways a video model makes its clip: how it reads its pictures, then what it does to one video. */
export function studioVideoWays(controls: MediaControls, kind: MediaKind): string[] {
  return kind === 'video' ? [...(controls.referenceModes ?? []), ...(controls.videoOperations ?? [])] : [];
}

/** Whether `way` reworks one video (an edit or an extension) instead of reading pictures. */
export function studioWayReworks(controls: MediaControls, way: string): boolean {
  return Boolean(way && controls.videoOperations?.includes(way));
}

/** The way in use: the rework or the reference mode picked, else the model's first way. */
export function studioVideoWay(
  controls: MediaControls,
  kind: MediaKind,
  options: Pick<StudioOptions, 'referenceMode' | 'videoOperation'>
): string {
  const ways = studioVideoWays(controls, kind);
  if (ways.includes(options.videoOperation)) return options.videoOperation;
  return ways.includes(options.referenceMode) ? options.referenceMode : ways[0] || '';
}

/** What a run takes in `way`: frames are pictures only, a rework its one video, and any other way the
 *  model's references. Image and audio runs have no ways and take the model's references. */
export function studioWayRoom(controls: MediaControls, kind: MediaKind, way: string): StudioRoom {
  const references = {
    image: controls.maxReferences ?? (kind === 'video' ? 7 : 5),
    video: controls.maxVideoReferences ?? 0,
    audio: controls.maxAudioReferences ?? 0,
  };
  if (kind !== 'video') return references;
  if (way === 'first_last_frame') return { image: controls.maxFrames ?? 1, video: 0, audio: 0 };
  if (studioWayReworks(controls, way)) return { image: 0, video: 1, audio: 0 };
  if (!way) return { image: 0, video: 0, audio: 0 };
  return controls.maxTotalReferences ? { ...references, total: controls.maxTotalReferences } : references;
}

/** The most of each input any way of the model takes: what the composer keeps across ways. */
export function studioModelRoom(controls: MediaControls, kind: MediaKind): StudioRoom {
  if (kind !== 'video') return studioWayRoom(controls, kind, '');
  const rooms = studioVideoWays(controls, kind).map((way) => studioWayRoom(controls, kind, way));
  const most = (input: StudioInput) => Math.max(0, ...rooms.map((room) => room[input]));
  return { image: most('image'), video: most('video'), audio: most('audio') };
}

/** How many inputs `room` takes in all. */
export function studioRoomSize(room: StudioRoom): number {
  return Math.min(room.image + room.video + room.audio, room.total ?? Number.POSITIVE_INFINITY);
}

/** The way new `inputs` join: the way in use when it takes all of them, else the first way that does; failing
 *  that, the way in use or else the first way that takes any of them; null when none does. */
export function studioWayFor(
  controls: MediaControls,
  kind: MediaKind,
  options: Pick<StudioOptions, 'referenceMode' | 'videoOperation'>,
  inputs: readonly StudioInput[]
): string | null {
  const takes = (way: string, input: StudioInput) => studioWayRoom(controls, kind, way)[input] > 0;
  const current = studioVideoWay(controls, kind, options);
  const ways = [current, ...studioVideoWays(controls, kind).filter((way) => way !== current)];
  return (
    ways.find((way) => inputs.every((input) => takes(way, input))) ??
    ways.find((way) => inputs.some((input) => takes(way, input))) ??
    null
  );
}

/** The options with `way` in use: a rework as the video task, a reference mode with none. */
export function studioPickWay(options: StudioOptions, controls: MediaControls, way: string): StudioOptions {
  if (studioWayReworks(controls, way)) return { ...options, videoOperation: way };
  return { ...options, referenceMode: way, videoOperation: '' };
}

/** The options a saved run restores over `current`: its own way, not one left from the run before. */
export function studioRestoredOptions(current: StudioOptions, recorded: Partial<StudioOptions> = {}): StudioOptions {
  return { ...current, referenceMode: '', videoOperation: '', ...recorded };
}

/** The clips as the runtime reads them (`mediaReferences`). */
export function mediaReferencesOf(clips: readonly StudioClip[]): RecordValue[] {
  return clips.map((clip) =>
    clip.assetId ? { assetId: clip.assetId } : { base64: clip.base64 || '', mime: clip.mime, name: clip.name }
  );
}

type StudioLimitInput = Pick<StudioOptions, 'referenceMode' | 'videoOperation'> & Partial<Pick<StudioOptions, 'voice'>>;
type StudioDurationInput = Pick<StudioOptions, 'duration' | 'referenceMode' | 'videoOperation'> &
  Partial<Pick<StudioOptions, 'resolution' | 'voice'>>;

/** `value` when `listed` has it, else the first listed one. */
function listedValue(listed: readonly string[], value: string): string {
  return listed.includes(value) ? value : listed[0];
}

function studioSentVoice(controls: MediaControls, voice: string | undefined): string {
  const voices = controls.voices ?? [];
  let chosen = voice && voices.some((entry) => entry.id === voice) ? voice : '';
  if (!chosen && controls.voiceRequired) chosen = voices[0]?.id ?? '';
  return chosen;
}

function tighterRange(
  base: readonly [number, number] | undefined,
  limit: readonly [number, number] | undefined
): [number, number] | undefined {
  if (!limit) return base ? [base[0], base[1]] : undefined;
  if (!base) return [limit[0], limit[1]];
  const min = Math.max(base[0], limit[0]);
  const max = Math.min(base[1], limit[1]);
  return min <= max ? [min, max] : [limit[0], limit[1]];
}

function usesReferenceLimits(
  controls: MediaControls,
  kind: MediaKind,
  options: StudioLimitInput,
  referenceCount?: number
): boolean {
  if (kind !== 'video' || !controls.referenceLimits) return false;
  const way = studioVideoWay(controls, kind, options);
  if (studioWayReworks(controls, way)) return false;
  if (controls.maxVoices && studioSentVoice(controls, options.voice)) return true;
  if (way === 'references') return referenceCount === undefined || referenceCount > 0;
  if (way === 'first_last_frame' && (controls.maxFrames ?? 1) > 1) {
    return referenceCount === undefined || referenceCount > 1;
  }
  return false;
}

function usesFirstLastFrameDurationRange(
  controls: MediaControls,
  kind: MediaKind,
  options: Pick<StudioOptions, 'referenceMode' | 'videoOperation'>,
  referenceCount?: number
): boolean {
  if (kind !== 'video' || !controls.firstLastFrameDurationRange) return false;
  const way = studioVideoWay(controls, kind, options);
  if (studioWayReworks(controls, way) || way !== 'first_last_frame') return false;
  return referenceCount === undefined || referenceCount >= 2;
}

/** The resolutions `controls` accepts for this run, narrowed by `referenceLimits` when active. */
export function studioResolutionsFor(
  controls: MediaControls,
  kind: MediaKind,
  options: StudioLimitInput,
  referenceCount?: number
): string[] | undefined {
  const base = controls.resolution;
  if (!usesReferenceLimits(controls, kind, options, referenceCount)) return base;
  const limit = controls.referenceLimits?.resolution;
  if (!limit?.length) return base;
  if (!base?.length) return limit;
  const filtered = base.filter((value) => limit.includes(value));
  return filtered.length ? filtered : limit;
}

/** Discrete clip lengths `controls` accepts for this run, narrowed by `durationsByResolution` when active. */
export function studioDurationsFor(
  controls: MediaControls,
  kind: MediaKind,
  options: StudioLimitInput & Partial<Pick<StudioOptions, 'resolution'>>,
  referenceCount?: number
): number[] | undefined {
  const way = studioVideoWay(controls, kind, options);
  const operation = studioWayReworks(controls, way) ? way : '';
  if (operation || kind === 'image') return undefined;
  const resolutions = studioResolutionsFor(controls, kind, options, referenceCount);
  const resolution = resolutions?.length
    ? listedValue(resolutions, options.resolution ?? '')
    : (options.resolution ?? '');
  const byResolution = resolution ? controls.durationsByResolution?.[resolution] : undefined;
  if (byResolution?.length) return byResolution;
  return controls.durations?.length ? controls.durations : undefined;
}

/** The continuous clip length range `controls` accepts for this run, or undefined when none applies. */
export function studioDurationRangeFor(
  controls: MediaControls,
  kind: MediaKind,
  options: StudioLimitInput,
  referenceCount?: number
): [number, number] | undefined {
  if (kind === 'image') return undefined;
  const way = studioVideoWay(controls, kind, options);
  const operation = studioWayReworks(controls, way) ? way : '';
  if (operation === 'extend') return controls.extendRange;
  if (operation) return undefined;
  let range: [number, number] | undefined = controls.durationRange
    ? [controls.durationRange[0], controls.durationRange[1]]
    : undefined;
  if (usesFirstLastFrameDurationRange(controls, kind, options, referenceCount)) {
    range = tighterRange(range, controls.firstLastFrameDurationRange);
  }
  if (usesReferenceLimits(controls, kind, options, referenceCount)) {
    range = tighterRange(range, controls.referenceLimits?.durationRange);
  }
  return range;
}

/** The clip length `requestOptions` sends for `controls`, or null when this run takes no duration. */
export function studioDurationFor(
  controls: MediaControls,
  kind: MediaKind,
  options: StudioDurationInput,
  referenceCount?: number
): number | null {
  const durations = studioDurationsFor(controls, kind, options, referenceCount);
  if (durations?.length) {
    return durations.includes(options.duration) ? options.duration : durations[0];
  }
  const range = studioDurationRangeFor(controls, kind, options, referenceCount);
  if (range) {
    const [min, max] = range;
    return Math.min(max, Math.max(min, options.duration));
  }
  return null;
}

/** The options as a run of `controls` sends them: each control the model lists at a value it lists (a remembered
 *  value it does not list falls back to its first), the rest as kept. The composer's chips show these, while
 *  `options` keeps the remembered values for the next model that lists them. */
export function studioSentOptions(
  controls: MediaControls,
  kind: MediaKind,
  options: StudioOptions,
  referenceCount?: number
): StudioOptions {
  const listed = (values: readonly string[] | undefined, value: string) =>
    values?.length ? listedValue(values, value) : value;
  const resolutions = studioResolutionsFor(controls, kind, options, referenceCount);
  const voice = studioSentVoice(controls, options.voice);
  const [fewestFrames, mostFrames] = controls.frameRange ?? [0, 0];
  return {
    ...options,
    aspectRatio: listed(controls.aspectRatio, options.aspectRatio),
    resolution: listed(resolutions, options.resolution),
    size: listed(controls.size, options.size),
    quality: listed(controls.quality, options.quality),
    background: listed(controls.background, options.background),
    thinking: listed(controls.thinking, options.thinking),
    audio: listed(controls.audio, options.audio),
    format: listed(controls.format, options.format),
    frames: controls.frameRange
      ? Math.min(mostFrames, Math.max(fewestFrames, Math.round(options.frames) || fewestFrames))
      : options.frames,
    // A search the model does not list is not sent: the run goes without it.
    search: controls.search?.includes(options.search) ? options.search : 'off',
    voice,
    count: controls.maxCount ? Math.min(controls.maxCount, Math.max(1, Math.round(options.count) || 1)) : options.count,
    duration: studioDurationFor(controls, kind, options, referenceCount) ?? options.duration,
  };
}

/** Only send controls the selected MODEL actually declares, with values it lists. A video names its way: the
 *  rework of its one video, or how its pictures are read. */
export function requestOptions(
  controls: MediaControls,
  kind: MediaKind,
  options: StudioOptions,
  referenceCount?: number
): RecordValue {
  const payload: RecordValue = {};
  const way = studioVideoWay(controls, kind, options);
  const operation = studioWayReworks(controls, way) ? way : '';
  if (operation) payload.videoOperation = operation;
  else if (way) payload.referenceMode = way;
  const sent = studioSentOptions(controls, kind, options, referenceCount);
  const resolutions = studioResolutionsFor(controls, kind, options, referenceCount);
  if (controls.aspectRatio?.length) payload.aspectRatio = sent.aspectRatio;
  if (resolutions?.length) payload.resolution = sent.resolution;
  if (controls.size?.length) payload.size = sent.size;
  if (controls.quality?.length) payload.quality = sent.quality;
  if (controls.background?.length) payload.background = sent.background;
  if (controls.thinking?.length) payload.thinking = sent.thinking;
  if (controls.format?.length) {
    payload.format = sent.format;
    if (sent.format === 'gif' && controls.frameRange) payload.frames = sent.frames;
  }
  if (controls.search?.length && sent.search !== 'off') payload.search = sent.search;
  if (sent.voice && kind === 'audio') payload.voice = sent.voice;
  if (sent.voice && kind === 'video' && controls.maxVoices) payload.voices = [sent.voice];
  if (kind === 'video' && controls.audio?.length) payload.audio = sent.audio;
  if (controls.maxCount) payload.count = sent.count;
  const duration = studioDurationFor(controls, kind, options, referenceCount);
  if (duration !== null) payload.duration = duration;
  return payload;
}
