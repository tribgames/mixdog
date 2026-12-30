import {
  DESKTOP_READ_CAPABILITIES,
  type DesktopApi,
  type DesktopCapability,
  type DesktopReadCapability,
} from '../shared/contract';
import { readGlobalCapabilities } from './global-capability-reads';
import { localizeWaitReason } from './error-notice-copy';
import { t, uiFormatLocale } from './i18n';
import { formatCompactElapsed } from './text-format';
import { isRemoteHostRenderer } from './remote-ui-projection';
import { clockText } from './time-format-preference';

export type MediaKind = 'image' | 'video' | 'audio';
export const MEDIA_KINDS: MediaKind[] = ['image', 'video', 'audio'];

export function mediaKindLabel(kind: MediaKind): string {
  if (kind === 'audio') return t('Audio');
  return kind === 'video' ? t('Video') : t('Image');
}

/** What an account has left to spend, which it reports as a number or as its own text. */
export function creditsLeftText(balance: number | string): string {
  return Number.isFinite(Number(balance)) ? Number(balance).toLocaleString() : String(balance);
}

/** How many results of a kind one run returns, in words. */
export function mediaCountLabel(kind: MediaKind, count: number): string {
  if (kind === 'audio') return t('{{count}} clips', { count });
  return kind === 'video' ? t('{{count}} videos', { count }) : t('{{count}} images', { count });
}
export type StudioApi = Partial<
  Pick<
    DesktopApi,
    | 'invokeCapability'
    | 'readCapabilities'
    | 'mediaUrl'
    | 'openAttachmentImage'
    | 'openMediaAsset'
    | 'openMediaFolder'
    | 'sections'
    | 'separate'
  >
>;
export type RecordValue = Record<string, unknown>;

interface MediaModel {
  id: string;
  label: string;
  description?: string;
  requestModel?: string;
  /** The brand the lane lists the model under, where it lists several: a gateway's maker, a model line. */
  brand?: string;
  /** Effective controls for this model (lane defaults + model overrides). */
  controls?: MediaControls;
  /** The edits an image model makes of a finished picture. */
  edits?: MediaModelEdits;
}

/** A setting's accepted range, as the installed Dreamina CLI states it. */
export interface MediaSettingRange {
  min: number;
  max: number;
  default?: number;
}

/** What an image model can do to a finished picture, as the runtime judges it from the model's controls. */
export interface MediaModelEdits {
  cutout?: Record<string, never>;
  /** Dreamina's also lists its plain upscale beside the smart one (`modes`), a detail strength and upscale models. */
  upscale?: { resolutions: string[]; modes?: string[]; detail?: MediaSettingRange; models?: string[] };
  area?: Record<string, never>;
  retouch?: Record<string, never>;
  expand?: { ratios: string[] };
}

export type StudioEditId = keyof MediaModelEdits;

/** One edit of a studio picture: the edit, the picture by its id, and what the edit takes. */
export interface StudioEdit {
  id: StudioEditId;
  assetId: string;
  /** The size an upscale reaches. */
  resolution?: string;
  /** A Dreamina upscale's kind (`normal` keeps the size), detail strength, or the upscale model it names instead. */
  mode?: string;
  detail?: number;
  upscaleModel?: string;
  /** The aspect ratio a widened frame takes. */
  ratio?: string;
  /** What changes, in words. */
  instruction?: string;
  /** The painted area as a PNG data URL: its opaque pixels are the area. */
  mask?: string;
}

export interface MediaReferenceLimits {
  resolution?: string[];
  durationRange?: [number, number];
}

export interface MediaControls {
  aspectRatio?: string[];
  resolution?: string[];
  size?: string[];
  quality?: string[];
  background?: string[];
  /** Thinking levels a Gemini image model offers; Auto leaves it to the model. */
  thinking?: string[];
  /** Whether a video keeps the sound generated with it. */
  audio?: string[];
  durationRange?: [number, number];
  durations?: number[];
  /** Discrete clip lengths accepted at a specific resolution (e.g. Veo at 1080p takes 8 s only). */
  durationsByResolution?: Record<string, number[]>;
  /** Clip length range when pinning a first and a last frame (e.g. Gemini Omni: 3–10 s). */
  firstLastFrameDurationRange?: [number, number];
  /** Tighter resolution or length limits when a video uses references, multiple frames or voices. */
  referenceLimits?: MediaReferenceLimits;
  /** How many reference images this model accepts. */
  maxReferences?: number;
  /** The fewest pictures a run takes: the model starts from a picture. */
  minReferences?: number;
  /** How many results one generation may return at once. */
  maxCount?: number;
  /** How a video reads its pictures: as frames it pins, or as references it follows. */
  referenceModes?: string[];
  /** The most frames a video pins: a first, keyframes between and a last. */
  maxFrames?: number;
  /** The file formats an image engine writes; a GIF holds `frameRange` frames. */
  format?: string[];
  frameRange?: [number, number];
  /** Google Search grounding: off, the web, or the web and its pictures. */
  search?: string[];
  /** The voices speech reads in, or a video lends its people (up to `maxVoices`). */
  voices?: StudioVoice[];
  maxVoices?: number;
  /** The speech reads only in one of `voices`: there is no Auto. */
  voiceRequired?: boolean;
  /** Video and audio clips a generation can follow. */
  maxVideoReferences?: number;
  maxAudioReferences?: number;
  /** How many references of all types a reference way takes together, when fewer than its types add up to. */
  maxTotalReferences?: number;
  /** What the model can do to one video it is given, and how many seconds an extension adds. */
  videoOperations?: string[];
  extendRange?: [number, number];
  /** A transparent picture is the model's picture cut out once made, at the price of a cutout (Dreamina). */
  backgroundByCutout?: boolean;
  /** Dreamina's reworks of a finished work of this kind, with what each option accepts on the installed CLI. */
  reworks?: StudioRework[];
}

/** One Dreamina rework as its lane lists it: the model naming it and the values each of its options accepts. */
export interface StudioRework {
  model: string;
  resolution?: string[];
  fps?: string[];
  mode?: string[];
  detail?: MediaSettingRange;
  upscaleModel?: string[];
}

export interface StudioVoice {
  id: string;
  label: string;
}

/** A video or an audio clip a run follows or reworks: a studio work sent by its id, or a picked file. */
export interface StudioClip {
  kind: 'video' | 'audio';
  mime: string;
  name: string;
  assetId?: string;
  base64?: string;
  /** What its slot shows: a video's first frame and the clip's length in seconds. */
  poster?: string;
  seconds?: number;
}

/** A file a run takes: a picture, or a video or an audio clip. */
export type StudioInput = 'image' | StudioClip['kind'];

/** How many of each input a run takes, and how many in all when that is fewer than they add up to. */
export type StudioRoom = Record<StudioInput, number> & { total?: number };

interface MediaKindSpec {
  models: MediaModel[];
  defaultModel: string;
  controls: MediaControls;
}

export interface MediaLane {
  id: string;
  label: string;
  authType: string;
  authProvider: string;
  authenticated: boolean;
  /** Plain-language cause when `authenticated` is false for a reason other than sign-in. */
  unavailableReason?: string;
  catalogError?: string;
  catalogErrorCode?: string;
  catalogWarning?: string;
  /** The catalog is still loading (slower than the listing budget). */
  catalogPending?: boolean;
  /** What the lane generates once signed in (`kinds` is its live catalog). */
  supportedKinds?: MediaKind[];
  kinds: MediaKind[];
  image: MediaKindSpec | null;
  video: MediaKindSpec | null;
  audio?: MediaKindSpec | null;
}

// How long one lane listing waits for a provider catalog before reporting it
// as still loading (a gateway catalog such as NanoGPT's can take most of a
// minute), and how soon a still-loading catalog is asked again.
const MEDIA_CATALOG_BUDGET_MS = 6_000;
export const MEDIA_CATALOG_POLL_MS = 1_000;

/** Lane listing bounded by the catalog budget: slower lanes come back
 *  `catalogPending`, and asking again joins their in-flight request. */
export async function listMediaLanes(api: StudioApi | undefined): Promise<MediaLane[]> {
  const rows = await callCapability(api, 'listMediaLanes', [{ budgetMs: MEDIA_CATALOG_BUDGET_MS }]);
  return Array.isArray(rows) ? (rows as MediaLane[]) : [];
}

/** Why a signed-in lane that supports `kind` has no models to offer yet
 *  (loading or failed), or '' when it has them or does not apply. */
export function laneCatalogStatus(lane: MediaLane, kind: MediaKind): string {
  if (!lane.authenticated || lane.kinds.includes(kind) || !lane.supportedKinds?.includes(kind)) return '';
  if (lane.catalogPending) return t('Loading models…');
  return lane.catalogError ? t("Couldn't load models") : '';
}

export interface MediaJob {
  id: string;
  /** `queued`: waiting for a free slot of its provider, which runs a few generations at once. */
  status: 'queued' | 'running' | 'done' | 'failed' | 'canceled';
  kind: MediaKind;
  lane: string;
  model: string;
  options?: Partial<StudioOptions>;
  progress: number;
  assetId: string | null;
  /** Every result of the generation, the first being `assetId`. */
  assetIds?: string[];
  error: string | null;
  /** Structured failure code from the media runtime (e.g. `MEDIA_CREDIT_LIMIT`). */
  errorCode?: string | null;
  /** Why a queued run waits for its provider, and until when (ISO time, null while unknown). */
  waitReason?: string;
  waitUntil?: string | null;
  /** `error` is the app's own sentence, not the runtime's failure text. */
  errorWorded?: boolean;
  /** Non-fatal caveat attached to a kept result (e.g. a doubtful expand border). */
  warning?: string;
  /** Resumed or recovered by the core after a restart. */
  recovered?: boolean;
  /** Epoch ms the run began, null while queued; drives the elapsed-time rail. */
  startedAt?: number | null;
}

export interface MediaAsset {
  id: string;
  kind: MediaKind;
  lane: string;
  model: string;
  prompt: string;
  options?: Partial<StudioOptions>;
  mime: string;
  bytes: number;
  createdAt: number;
  durationSeconds?: number;
  /** The Studio board holding this result, absent when none. */
  boardId?: string;
  /** The generation that made it: results of one generation share it. */
  jobId?: string;
  /** Its place among the results of a generation that returned several. */
  outputIndex?: number;
  /** Its share of the credits its generation spent. */
  credits?: number;
  revisedPrompt?: string;
  /** The lyrics and structure a song came with. */
  lyrics?: string;
  /** The Google Search suggestions a grounded picture must be shown with (HTML Google renders). */
  searchSuggestions?: string;
  /** A Dreamina draft kept on its canvas, and the resolutions it can be rendered at in full. */
  dreaminaDraft?: { projectId: string; nodeId: string; resolutions: string[] };
  /** The edit that made this picture from another, all of it but a painted area. */
  edit?: Omit<StudioEdit, 'mask'>;
  /** Non-fatal caveat attached to a kept result (e.g. a doubtful expand border). */
  warning?: string;
  /** How many reference pictures the generation took; absent on assets created before this field. */
  referenceCount?: number;
  /** How many reference/rework clips the generation took; absent on assets created before this field. */
  clipCount?: number;
}

export interface StudioOptions {
  aspectRatio: string;
  resolution: string;
  size: string;
  quality: string;
  background: string;
  thinking: string;
  audio: string;
  duration: number;
  /** Results one generation returns. */
  count: number;
  referenceMode: string;
  /** The file format an image engine writes ('' = its first), and a GIF's frames. */
  format: string;
  frames: number;
  search: string;
  /** The voice speech reads in, or the one a video's people speak in ('' = the model's own). */
  voice: string;
  /** Edit or extend the one video attached instead of making a new one ('' = a new one). */
  videoOperation: string;
}

/** `variant` is what the host produced, not what was asked: without sharp/ffmpeg it reports `available: false` or returns the original marked `downgraded`. */
export interface MediaAssetRead {
  base64?: string;
  mime?: string;
  variant?: string;
  available?: boolean;
  downgraded?: boolean;
  durationSeconds?: number;
}

/** True when media bytes ride local IPC (desktop), false behind the LAN
 *  bridge / relay. Only a local host may afford shrinking a full-size asset
 *  in the renderer; over the wire that IS the cost being removed. */
export function mediaTransportIsLocal(): boolean {
  return !isRemoteHostRenderer();
}

/** Direct byte-lane URL for an asset/rendition, or '' when this host has none. */
export function mediaUrl(api: StudioApi | undefined, assetId: string, variant: string): string {
  try {
    return api?.mediaUrl?.(assetId, variant) || '';
  } catch {
    return '';
  }
}

export function mediaVariantKey(assetId: string, variant: string): string {
  return `${assetId}:${variant}`;
}

export async function probeMediaLane(api: StudioApi | undefined): Promise<boolean> {
  if (mediaTransportIsLocal()) return true;
  const url = mediaUrl(api, 'healthz', 'original');
  if (!url) return false;
  try {
    const response = await fetch(url, { cache: 'no-store' });
    return response.ok;
  } catch {
    return false;
  }
}

export const DEFAULT_STUDIO_OPTIONS: StudioOptions = {
  aspectRatio: 'auto',
  resolution: '',
  size: 'auto',
  quality: 'auto',
  background: 'auto',
  thinking: 'auto',
  audio: 'on',
  duration: 5,
  count: 1,
  referenceMode: '',
  format: '',
  frames: 9,
  search: 'off',
  voice: '',
  videoOperation: '',
};

/** Dreamina's reworks of a finished image or video, run as models of its lane with the work as the one source. */
export const STUDIO_EDIT_UPSCALE = 'edit:upscale';
export const STUDIO_EDIT_CUTOUT = 'edit:cutout';
export const STUDIO_EDIT_INTERPOLATE = 'edit:interpolate';
export const STUDIO_EDIT_DEPTH = 'edit:depth';
export const STUDIO_EDIT_PROMOTE = 'edit:promote';

/** A rework's name by the model id it ran under; null for any other model. */
export function studioReworkLabel(model: string): string | null {
  if (model === STUDIO_EDIT_UPSCALE) return t('Upscale');
  if (model === STUDIO_EDIT_CUTOUT) return t('Remove background');
  if (model === STUDIO_EDIT_INTERPOLATE) return t('Smooth motion');
  if (model === STUDIO_EDIT_DEPTH) return t('Depth video');
  if (model === STUDIO_EDIT_PROMOTE) return t('Full render');
  return null;
}

/** How many results a run asked for. */
export function mediaJobCount(job: Pick<MediaJob, 'options'>): number {
  return Math.max(1, Math.round(Number(job.options?.count)) || 1);
}

/** A run that has not settled: waiting for its slot or generating. */
export function mediaJobInFlight(job: Pick<MediaJob, 'status'>): boolean {
  return job.status === 'queued' || job.status === 'running';
}

/** Keep the generation slot until its indexed asset can replace it in place. */
export function shouldKeepMediaJobSlot(job: MediaJob | null, assets: MediaAsset[], kind: MediaKind): boolean {
  if (!job || job.kind !== kind) return false;
  if (mediaJobInFlight(job) || job.status === 'failed') return true;
  return job.status === 'done' && (!job.assetId || !assets.some((asset) => asset.id === job.assetId));
}

/** Controls for the selected model, falling back to the lane defaults. */
export function modelControls(spec: MediaKindSpec | null, model: string): MediaControls {
  if (!spec) return {};
  return spec.models.find((entry) => entry.id === model)?.controls || spec.controls || {};
}

export function laneSpec(lane: MediaLane | null, kind: MediaKind): MediaKindSpec | null {
  if (!lane) return null;
  if (kind === 'audio') return lane.audio ?? null;
  return kind === 'video' ? lane.video : lane.image;
}

/** A signed-in image model that edits finished pictures, with the edits it makes. */
export interface StudioEditEngine {
  lane: string;
  laneLabel: string;
  /** Its runs spend the account's connector credits (Dreamina). */
  connector: boolean;
  model: string;
  label: string;
  edits: MediaModelEdits;
}

export function studioEditEngineKey(engine: Pick<StudioEditEngine, 'lane' | 'model'>): string {
  return `${engine.lane}/${engine.model}`;
}

/** Every signed-in image model that makes at least one edit, in catalog order. */
export function studioEditEngines(lanes: readonly MediaLane[]): StudioEditEngine[] {
  return lanes.flatMap((lane) => {
    const spec = lane.authenticated ? laneSpec(lane, 'image') : null;
    return (spec?.models ?? []).flatMap((model) =>
      model.edits && Object.keys(model.edits).length
        ? [
            {
              lane: lane.id,
              laneLabel: lane.label,
              connector: lane.authType === 'connector',
              model: model.id,
              label: model.label,
              edits: model.edits,
            },
          ]
        : []
    );
  });
}

/** An edit's name, as the detail panel and a result's model row show it. */
export function studioEditLabel(id: StudioEditId): string {
  switch (id) {
    case 'cutout':
      return t('Remove background');
    case 'upscale':
      return t('Upscale');
    case 'area':
      return t('Edit area');
    case 'retouch':
      return t('Edit with a prompt');
    case 'expand':
      return t('Expand image');
  }
}

/** The engine an edit runs on: the one picked for edits before, else the model in use, else the first. */
export function studioEditEngine(
  engines: readonly StudioEditEngine[],
  picked: string,
  inUse: Pick<StudioEditEngine, 'lane' | 'model'>
): StudioEditEngine | null {
  const keyed = (key: string) => engines.find((engine) => studioEditEngineKey(engine) === key);
  return keyed(picked) ?? keyed(studioEditEngineKey(inUse)) ?? engines[0] ?? null;
}

/** Resolve a model that belongs to the active media contract before paint. */
export function resolveStudioModel(spec: MediaKindSpec | null, model: string): string {
  if (!spec) return '';
  if (spec.models.some((entry) => entry.id === model)) return model;
  if (spec.models.some((entry) => entry.id === spec.defaultModel)) return spec.defaultModel;
  return spec.models[0]?.id || '';
}

/** Lane vocabulary as it reads: auto in the user's words, 1k → 1K, xhigh → XHigh, 480p → 480p. */
export function pillLabel(value: string): string {
  if (value === 'auto') return t('Auto');
  if (value === 'xhigh') return 'XHigh';
  if (/^\d+k$/i.test(value)) return value.toUpperCase();
  if (/^[a-z]/.test(value)) return value.charAt(0).toUpperCase() + value.slice(1);
  return value;
}

export function formatBytes(bytes: number): string {
  if (!Number.isFinite(bytes) || bytes <= 0) return '';
  if (bytes < 1024 * 1024) return `${Math.round(bytes / 1024)} KB`;
  return `${(bytes / (1024 * 1024)).toFixed(1)} MB`;
}

export function assetLabel(asset: MediaAsset): string {
  const parts = [asset.model, formatBytes(asset.bytes)];
  if (asset.durationSeconds) parts.push(`${asset.durationSeconds}s`);
  return parts.filter(Boolean).join(' · ');
}

const STUDIO_READ_CAPABILITIES = new Set<DesktopCapability>(DESKTOP_READ_CAPABILITIES);

/** Studio requests are global. Read-only calls need the value, not the
 * accompanying control snapshot; commands retain their original transport. */
export async function callCapability(
  api: StudioApi | undefined,
  capability: DesktopCapability,
  args: unknown[] = []
): Promise<unknown> {
  if (STUDIO_READ_CAPABILITIES.has(capability)) {
    return (
      await readGlobalCapabilities(api, [
        {
          capability: capability as DesktopReadCapability,
          args,
        },
      ])
    )[0];
  }
  if (!api?.invokeCapability) return undefined;
  const result = await api.invokeCapability({ capability, args });
  return result?.value;
}

/** A queued run's state, and why its provider takes no more for now ('' while it only waits for a slot). */
export function studioQueueText(job: Pick<MediaJob, 'waitReason' | 'waitUntil'>): { state: string; reason: string } {
  const until = job.waitReason && job.waitUntil ? new Date(job.waitUntil) : null;
  return {
    state: until ? t('Paused until {{time}}', { time: clockText(until, uiFormatLocale()) }) : t('Queued'),
    reason: job.waitReason ? localizeWaitReason(job.waitReason) : '',
  };
}

/** A length as a clock reads it: 72 seconds is 1:12. */
export function studioClock(seconds: number): string {
  return formatCompactElapsed(Math.round(seconds) * 1_000);
}
