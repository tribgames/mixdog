import { catalogStorageKey } from './catalog-storage-scope';
import { recordOrNull as record } from './record-utils';
import { contentLocalStorage, isRemoteContentSurface } from './remote-conversation-privacy';
import { sameStudioClip, type StudioSavedSlots, type StudioSlotItem } from './studio-attachments';
import type { StudioFrameLayout, StudioPictureLike } from './studio-frame-slots';
import {
  DEFAULT_STUDIO_OPTIONS,
  MEDIA_KINDS,
  type MediaKind,
  type StudioClip,
  type StudioOptions,
} from './studio-support';
import { tellStudioWindows } from './studio-windows';
import { holdsUnsentInput } from './unsent-input';

const DRAFT_METADATA_KEY = 'mixdog.studio-draft.v1';
const ROUTE_PREFERENCE_KEY = 'mixdog.studio-route.v1';
const DATABASE_NAME = 'mixdog-studio-cache';
const DATABASE_VERSION = 1;
const REFERENCE_STORE = 'references';
const DRAFT_REFERENCES_KEY = 'draft:latest';
const DRAFT_CLIPS_KEY = 'draft:clips';
const RECENT_FILES_KEY = 'recent';
const MAX_PROMPT_CHARS = 100_000;
const MAX_CLIP_NAME_CHARS = 1_024;
const RECENT_FILE_COUNT = 7;
export const MAX_STUDIO_DRAFT_BASE64_CHARS = 64 * 1024 * 1024;

export interface StudioKindRoute {
  laneId: string;
  model: string;
}

interface StudioRoutePreference {
  kind: MediaKind;
  routes: Partial<Record<MediaKind, StudioKindRoute>>;
}

interface StudioDraftMetadata {
  kind: MediaKind;
  laneId: string;
  model: string;
  routes?: Partial<Record<MediaKind, StudioKindRoute>>;
  options: StudioOptions;
  prompt: string;
}

interface StudioCachedReference {
  base64: string;
  mime: string;
  /** The gallery work the picture was read from. */
  assetId?: string;
}

export interface StudioReferenceStore {
  read(key: string): Promise<unknown>;
  write(key: string, value: unknown): Promise<void>;
  remove(key: string): Promise<void>;
  /** Turns the stored value into the next one with no other window's write between; `undefined` leaves it. */
  change?(key: string, turn: (value: unknown) => unknown): Promise<void>;
}

function boundedString(value: unknown, fallback: string, maximum: number): string {
  return typeof value === 'string' && value.length <= maximum ? value : fallback;
}

function trimmedBoundedId(value: unknown): string {
  const trimmed = typeof value === 'string' ? value.trim() : '';
  return trimmed.length <= 512 ? trimmed : '';
}

function normalizeStudioKindRoutes(value: unknown): Partial<Record<MediaKind, StudioKindRoute>> {
  const raw = record(value);
  if (!raw) return {};
  const routes: Partial<Record<MediaKind, StudioKindRoute>> = {};
  for (const kind of MEDIA_KINDS) {
    const entry = record(raw[kind]);
    if (!entry) continue;
    const laneId = boundedString(entry.laneId, '', 512).trim();
    const model = boundedString(entry.model, '', 512).trim();
    if (laneId || model) routes[kind] = { laneId, model };
  }
  return routes;
}

function normalizeStudioDraftMetadata(value: unknown): StudioDraftMetadata | null {
  const draft = record(value);
  if (!draft) return null;
  const rawOptions = record(draft.options);
  const duration = Number(rawOptions?.duration);
  const count = Number(rawOptions?.count);
  const frames = Number(rawOptions?.frames);
  const routes = normalizeStudioKindRoutes(draft.routes);
  return {
    kind: MEDIA_KINDS.find((kind) => kind === draft.kind) ?? 'image',
    laneId: boundedString(draft.laneId, '', 512).trim(),
    model: boundedString(draft.model, '', 512).trim(),
    ...(Object.keys(routes).length ? { routes } : {}),
    options: {
      aspectRatio: boundedString(rawOptions?.aspectRatio, DEFAULT_STUDIO_OPTIONS.aspectRatio, 128),
      resolution: boundedString(rawOptions?.resolution, DEFAULT_STUDIO_OPTIONS.resolution, 128),
      size: boundedString(rawOptions?.size, DEFAULT_STUDIO_OPTIONS.size, 128),
      quality: boundedString(rawOptions?.quality, DEFAULT_STUDIO_OPTIONS.quality, 128),
      background: boundedString(rawOptions?.background, DEFAULT_STUDIO_OPTIONS.background, 128),
      thinking: boundedString(rawOptions?.thinking, DEFAULT_STUDIO_OPTIONS.thinking, 128),
      audio: boundedString(rawOptions?.audio, DEFAULT_STUDIO_OPTIONS.audio, 128),
      duration:
        Number.isFinite(duration) && duration > 0 && duration <= 300 ? duration : DEFAULT_STUDIO_OPTIONS.duration,
      count: Number.isInteger(count) && count > 0 ? count : DEFAULT_STUDIO_OPTIONS.count,
      referenceMode: boundedString(rawOptions?.referenceMode, DEFAULT_STUDIO_OPTIONS.referenceMode, 128),
      format: boundedString(rawOptions?.format, DEFAULT_STUDIO_OPTIONS.format, 128),
      frames: Number.isInteger(frames) && frames > 0 ? frames : DEFAULT_STUDIO_OPTIONS.frames,
      search: boundedString(rawOptions?.search, DEFAULT_STUDIO_OPTIONS.search, 128),
      voice: boundedString(rawOptions?.voice, DEFAULT_STUDIO_OPTIONS.voice, 512),
      videoOperation: boundedString(rawOptions?.videoOperation, DEFAULT_STUDIO_OPTIONS.videoOperation, 128),
    },
    prompt: boundedString(draft.prompt, '', MAX_PROMPT_CHARS),
  };
}

export function readStudioDraftMetadata(
  storage: Pick<Storage, 'getItem'> = contentLocalStorage()
): StudioDraftMetadata | null {
  try {
    const raw = storage.getItem(DRAFT_METADATA_KEY);
    return raw ? normalizeStudioDraftMetadata(JSON.parse(raw)) : null;
  } catch {
    return null;
  }
}

export function writeStudioDraftMetadata(
  value: StudioDraftMetadata,
  storage: Pick<Storage, 'setItem'> = contentLocalStorage()
): void {
  try {
    const draft = normalizeStudioDraftMetadata(value);
    if (draft) storage.setItem(DRAFT_METADATA_KEY, JSON.stringify(draft));
  } catch {
    // Draft persistence is a convenience; a full/disabled store must not block Studio.
  }
}

function normalizeStudioRoutePreference(value: unknown): StudioRoutePreference | null {
  const raw = record(value);
  if (!raw) return null;
  const kind = MEDIA_KINDS.find((entry) => entry === raw.kind);
  const routes = normalizeStudioKindRoutes(raw.routes);
  if (!kind && !Object.keys(routes).length) return null;
  return { kind: kind ?? 'image', routes };
}

function routePreferenceStorageKey(): string {
  return catalogStorageKey(ROUTE_PREFERENCE_KEY);
}

function preferenceLocalStorage(): Pick<Storage, 'getItem' | 'setItem'> | null {
  try {
    return typeof window !== 'undefined' ? window.localStorage : null;
  } catch {
    return null;
  }
}

// Route choices (kind and per-kind lane/model) contain no conversation content, so they
// persist in localStorage even on surfaces whose draft prompt cache stays in memory.
export function readStudioRoutePreference(
  storage: Pick<Storage, 'getItem'> | null = preferenceLocalStorage()
): StudioRoutePreference | null {
  try {
    const raw = storage?.getItem(routePreferenceStorageKey());
    return raw ? normalizeStudioRoutePreference(JSON.parse(raw)) : null;
  } catch {
    return null;
  }
}

export function writeStudioRoutePreference(
  value: StudioRoutePreference,
  storage: Pick<Storage, 'setItem'> | null = preferenceLocalStorage()
): void {
  try {
    const preference = normalizeStudioRoutePreference(value);
    if (preference) storage?.setItem(routePreferenceStorageKey(), JSON.stringify(preference));
  } catch {
    // Route persistence is a convenience; a full/disabled store must not block Studio.
  }
}

function normalizeStudioReferences(value: unknown): StudioCachedReference[] {
  const payload = record(value);
  let rows: unknown[] = [];
  if (Array.isArray(value)) rows = value;
  else if (Array.isArray(payload?.references)) rows = payload.references;
  return rows.flatMap((candidate) => {
    const reference = record(candidate);
    const base64 = reference?.base64;
    const mime = reference?.mime;
    if (
      typeof base64 !== 'string' ||
      !base64 ||
      base64.length > MAX_STUDIO_DRAFT_BASE64_CHARS ||
      typeof mime !== 'string' ||
      !/^image\/[-+.a-z0-9]+$/i.test(mime)
    ) {
      return [];
    }
    const assetId = trimmedBoundedId(reference?.assetId);
    return [{ base64, mime, ...(assetId ? { assetId } : {}) }];
  });
}

let databasePromise: Promise<IDBDatabase> | null = null;

function database(): Promise<IDBDatabase> {
  if (databasePromise) return databasePromise;
  databasePromise = new Promise((resolve, reject) => {
    if (typeof indexedDB === 'undefined') {
      reject(new Error('IndexedDB is unavailable.'));
      return;
    }
    const request = indexedDB.open(DATABASE_NAME, DATABASE_VERSION);
    request.onupgradeneeded = () => {
      if (!request.result.objectStoreNames.contains(REFERENCE_STORE)) {
        request.result.createObjectStore(REFERENCE_STORE);
      }
    };
    request.onsuccess = () => {
      request.result.onversionchange = () => {
        request.result.close();
        databasePromise = null;
      };
      resolve(request.result);
    };
    request.onerror = () => {
      databasePromise = null;
      reject(request.error || new Error('Studio cache could not be opened.'));
    };
    request.onblocked = () => {
      databasePromise = null;
      reject(new Error('Studio cache upgrade is blocked.'));
    };
  });
  return databasePromise;
}

async function mutateReferenceStore(mutate: (store: IDBObjectStore) => void): Promise<void> {
  const db = await database();
  await new Promise<void>((resolve, reject) => {
    const transaction = db.transaction(REFERENCE_STORE, 'readwrite');
    transaction.oncomplete = () => resolve();
    transaction.onerror = () => reject(transaction.error);
    transaction.onabort = () => reject(transaction.error);
    mutate(transaction.objectStore(REFERENCE_STORE));
  });
}

const memoryReferences = new Map<string, unknown>();

// A remote surface keeps the draft in memory only, the pane open or closed.
holdsUnsentInput(
  () =>
    isRemoteContentSurface() &&
    (Boolean(readStudioDraftMetadata()?.prompt.trim()) ||
      normalizeStudioReferences(memoryReferences.get(DRAFT_REFERENCES_KEY)).length > 0 ||
      normalizeStudioClips(memoryReferences.get(DRAFT_CLIPS_KEY)).length > 0)
);

// A remote surface keeps each work's pictures and mask in memory only. They only rebuild a Regenerate, so they
// share one draft picture's limit and the oldest go first, except the works open now and the work written last.
const memoryAssetEntries = new Map<string, { value: unknown; size: number }>();
let memoryAssetChars = 0;
let newestAssetId = '';
const heldAssetIds = new Map<string, number>();

function isAssetEntryKey(key: string): boolean {
  return key.startsWith('asset:') || key.startsWith('mask:');
}

function entryAssetId(key: string): string {
  return key.slice(key.indexOf(':') + 1);
}

function heldChars(value: unknown): number {
  if (typeof value === 'string') return value.length;
  if (Array.isArray(value)) return value.reduce((sum: number, entry) => sum + heldChars(entry), 0);
  const fields = record(value);
  return fields ? Object.values(fields).reduce((sum: number, entry) => sum + heldChars(entry), 0) : 0;
}

function dropMemoryAssetEntry(key: string): void {
  const held = memoryAssetEntries.get(key);
  if (!held) return;
  memoryAssetEntries.delete(key);
  memoryAssetChars -= held.size;
}

function trimMemoryAssetEntries(): void {
  for (const key of memoryAssetEntries.keys()) {
    if (memoryAssetChars <= MAX_STUDIO_DRAFT_BASE64_CHARS) break;
    const id = entryAssetId(key);
    if (id !== newestAssetId && !heldAssetIds.has(id)) dropMemoryAssetEntry(key);
  }
}

function holdMemoryAssetEntry(key: string, value: unknown): void {
  dropMemoryAssetEntry(key);
  const size = heldChars(value);
  memoryAssetEntries.set(key, { value, size });
  memoryAssetChars += size;
  newestAssetId = entryAssetId(key);
  trimMemoryAssetEntries();
}

function removeMemoryAssetEntry(key: string): void {
  dropMemoryAssetEntry(key);
  const id = entryAssetId(key);
  if (id === newestAssetId && !memoryAssetEntries.has(`asset:${id}`) && !memoryAssetEntries.has(`mask:${id}`)) {
    newestAssetId = '';
  }
}

/** Keeps work `assetId`'s pictures and mask out of the memory budget's eviction while it is open; answers the release. */
export function holdStudioAssetReferences(assetId: string): () => void {
  const id = entryAssetId(assetKey('asset', assetId));
  if (!id) return () => undefined;
  heldAssetIds.set(id, (heldAssetIds.get(id) ?? 0) + 1);
  let released = false;
  return () => {
    if (released) return;
    released = true;
    const count = (heldAssetIds.get(id) ?? 1) - 1;
    if (count > 0) heldAssetIds.set(id, count);
    else heldAssetIds.delete(id);
    trimMemoryAssetEntries();
  };
}

const memoryReferenceStore: StudioReferenceStore = {
  async read(key) {
    return isAssetEntryKey(key) ? memoryAssetEntries.get(key)?.value : memoryReferences.get(key);
  },
  async write(key, value) {
    if (isAssetEntryKey(key)) holdMemoryAssetEntry(key, value);
    else memoryReferences.set(key, value);
  },
  async remove(key) {
    if (isAssetEntryKey(key)) removeMemoryAssetEntry(key);
    else memoryReferences.delete(key);
  },
};

const indexedDbReferenceStore: StudioReferenceStore = {
  async read(key) {
    if (isRemoteContentSurface()) return memoryReferenceStore.read(key);
    const db = await database();
    return await new Promise((resolve, reject) => {
      const request = db.transaction(REFERENCE_STORE, 'readonly').objectStore(REFERENCE_STORE).get(key);
      request.onsuccess = () => resolve(request.result);
      request.onerror = () => reject(request.error);
    });
  },
  async write(key, value) {
    if (isRemoteContentSurface()) await memoryReferenceStore.write(key, value);
    else await mutateReferenceStore((store) => store.put(value, key));
  },
  async remove(key) {
    if (isRemoteContentSurface()) await memoryReferenceStore.remove(key);
    else await mutateReferenceStore((store) => store.delete(key));
  },
  async change(key, turn) {
    if (isRemoteContentSurface()) {
      await changeStored(memoryReferenceStore, key, turn);
      return;
    }
    await mutateReferenceStore((store) => {
      const held = store.get(key);
      held.onsuccess = () => {
        const next = turn(held.result);
        if (next !== undefined) store.put(next, key);
      };
    });
  },
};

async function changeStored(
  store: StudioReferenceStore,
  key: string,
  turn: (value: unknown) => unknown
): Promise<void> {
  if (store.change) {
    await store.change(key, turn);
    return;
  }
  let held: unknown;
  try {
    held = await store.read(key);
  } catch {
    // An unreadable value starts over.
  }
  const next = turn(held);
  if (next !== undefined) await store.write(key, next);
}

function assetKey(prefix: 'asset' | 'mask', assetId: string): string {
  return `${prefix}:${String(assetId || '')
    .trim()
    .slice(0, 512)}`;
}

function assetReferencesKey(assetId: string): string {
  return assetKey('asset', assetId);
}

async function readReferences(key: string, store: StudioReferenceStore): Promise<StudioCachedReference[]> {
  try {
    return normalizeStudioReferences(await store.read(key));
  } catch {
    return [];
  }
}

async function writeReferences(
  key: string,
  references: StudioCachedReference[],
  store: StudioReferenceStore
): Promise<void> {
  try {
    const normalized = normalizeStudioReferences(references);
    if (!normalized.length && key !== DRAFT_REFERENCES_KEY) {
      await store.remove(key);
      return;
    }
    await store.write(key, { version: 1, references: normalized });
  } catch {
    // Image caching must never turn a successful generation into an error.
  }
}

function normalizeStudioClips(value: unknown): StudioClip[] {
  const payload = record(value);
  let rows: unknown[] = [];
  if (Array.isArray(value)) rows = value;
  else if (Array.isArray(payload?.clips)) rows = payload.clips;
  const unique: StudioClip[] = [];
  for (const candidate of rows) {
    const entry = record(candidate);
    const kind = entry?.kind === 'video' || entry?.kind === 'audio' ? entry.kind : null;
    if (!kind) continue;
    const mime = entry?.mime;
    const mimePattern = kind === 'video' ? /^video\/[-+.a-z0-9]+$/i : /^audio\/[-+.a-z0-9]+$/i;
    if (typeof mime !== 'string' || !mimePattern.test(mime)) continue;
    const name = boundedString(entry?.name, '', MAX_CLIP_NAME_CHARS);
    const assetId = trimmedBoundedId(entry?.assetId);
    const rawBase64 = typeof entry?.base64 === 'string' ? entry.base64 : '';
    const base64 = !assetId && rawBase64 && rawBase64.length <= MAX_STUDIO_DRAFT_BASE64_CHARS ? rawBase64 : '';
    if (!assetId && !base64) continue;
    const rawPoster = typeof entry?.poster === 'string' ? entry.poster : '';
    const poster =
      /^data:image\/[-+.a-z0-9]+;base64,/i.test(rawPoster) && rawPoster.length <= MAX_STUDIO_DRAFT_BASE64_CHARS
        ? rawPoster
        : undefined;
    const rawSeconds = Number(entry?.seconds);
    const seconds = Number.isFinite(rawSeconds) && rawSeconds > 0 && rawSeconds <= 86_400 ? rawSeconds : undefined;
    const normalized: StudioClip = {
      kind,
      mime,
      name,
      ...(assetId ? { assetId } : { base64 }),
      ...(poster ? { poster } : {}),
      ...(seconds ? { seconds } : {}),
    };
    if (!unique.some((existing) => sameStudioClip(existing, normalized))) unique.push(normalized);
  }
  return unique;
}

/** Frame slots stored by reference index, so each picture's bytes are written once. */
function storedFrameLayout(
  layout: StudioFrameLayout | undefined,
  references: readonly StudioCachedReference[]
): Record<string, unknown> | undefined {
  if (!layout) return undefined;
  const indexOf = (key: string | null): number | null => {
    const at = key === null ? -1 : references.findIndex((reference) => reference.base64 === key);
    return at >= 0 ? at : null;
  };
  return {
    ...(layout.first !== undefined ? { first: indexOf(layout.first) } : {}),
    keyframes: layout.keyframes.map(indexOf),
    ...(layout.last !== undefined ? { last: indexOf(layout.last) } : {}),
  };
}

/** A stored layout read back; a slot naming no stored picture stays emptied. */
function restoredFrameLayout(
  value: unknown,
  references: readonly StudioCachedReference[]
): StudioFrameLayout | undefined {
  const raw = record(value);
  if (!raw) return undefined;
  const keyAt = (entry: unknown): string | null =>
    typeof entry === 'number' && Number.isInteger(entry) && entry >= 0 && entry < references.length
      ? references[entry].base64
      : null;
  return {
    ...('first' in raw ? { first: keyAt(raw.first) } : {}),
    keyframes: Array.isArray(raw.keyframes) ? raw.keyframes.map(keyAt) : [],
    ...('last' in raw ? { last: keyAt(raw.last) } : {}),
  };
}

/** A stored arrangement read back: each list's room and how many it showed, as whole counts. */
function restoredArrangement(value: unknown): StudioSavedSlots['arranged'] {
  const raw = record(value);
  if (!raw) return undefined;
  const arranged: NonNullable<StudioSavedSlots['arranged']> = {};
  for (const input of MEDIA_KINDS) {
    const entry = record(raw[input]);
    const room = Number(entry?.room);
    const shown = Number(entry?.shown);
    if (Number.isInteger(room) && room >= 0 && Number.isInteger(shown) && shown >= 0) {
      arranged[input] = { room, shown };
    }
  }
  return Object.keys(arranged).length ? arranged : undefined;
}

/** Whether the draft keeps `entry` for the next launch: a picture or a picked clip by its bytes, up to the limit;
 *  a work's clip by its id. */
export function studioDraftKeeps(entry: StudioSlotItem<StudioPictureLike>): boolean {
  if (entry.kind !== 'image' && entry.item.assetId) return true;
  return (entry.item.base64?.length ?? 0) <= MAX_STUDIO_DRAFT_BASE64_CHARS;
}

export async function readStudioDraftReferenceState(
  store: StudioReferenceStore = indexedDbReferenceStore
): Promise<{ references: StudioCachedReference[] } & StudioSavedSlots> {
  try {
    const raw = await store.read(DRAFT_REFERENCES_KEY);
    const references = normalizeStudioReferences(raw);
    const frameLayout = restoredFrameLayout(record(raw)?.frameLayout, references);
    const arranged = restoredArrangement(record(raw)?.arranged);
    return {
      references,
      ...(frameLayout ? { frameLayout } : {}),
      ...(record(raw)?.sourceEmptied === true ? { sourceEmptied: true } : {}),
      ...(arranged ? { arranged } : {}),
    };
  } catch {
    return { references: [] };
  }
}

export async function writeStudioDraftReferences(
  references: StudioCachedReference[],
  store: StudioReferenceStore = indexedDbReferenceStore,
  saved: StudioSavedSlots = {}
): Promise<void> {
  try {
    const normalized = normalizeStudioReferences(references);
    const frameLayout = storedFrameLayout(saved.frameLayout, normalized);
    await store.write(DRAFT_REFERENCES_KEY, {
      version: 1,
      references: normalized,
      ...(frameLayout ? { frameLayout } : {}),
      ...(saved.sourceEmptied ? { sourceEmptied: true } : {}),
      ...(saved.arranged ? { arranged: saved.arranged } : {}),
    });
  } catch {
    // Image caching must never turn a successful generation into an error.
  }
}

export async function readStudioDraftClips(
  store: StudioReferenceStore = indexedDbReferenceStore
): Promise<StudioClip[]> {
  try {
    return normalizeStudioClips(await store.read(DRAFT_CLIPS_KEY));
  } catch {
    return [];
  }
}

export async function writeStudioDraftClips(
  clips: readonly StudioClip[],
  store: StudioReferenceStore = indexedDbReferenceStore
): Promise<void> {
  try {
    await store.write(DRAFT_CLIPS_KEY, { version: 1, clips: normalizeStudioClips(clips) });
  } catch {
    // Draft clip caching must never turn a successful action into an error.
  }
}

/** A file used lately: a picture by its bytes, or a video or audio clip. */
export type StudioRecentFile = ({ kind: 'image' } & StudioCachedReference) | StudioClip;

function sameRecentFile(a: StudioRecentFile, b: StudioRecentFile): boolean {
  if (a.kind === 'image' || b.kind === 'image') return a.kind === b.kind && a.base64 === b.base64;
  return sameStudioClip(a, b);
}

function normalizeStudioRecent(value: unknown): StudioRecentFile[] {
  const payload = record(value);
  // The first version kept pictures only, as `references`.
  const rows: unknown[] = Array.isArray(payload?.files) ? payload.files : normalizeStudioReferences(value);
  const unique: StudioRecentFile[] = [];
  for (const row of rows) {
    const kind = record(row)?.kind;
    const file: StudioRecentFile | undefined =
      kind === 'video' || kind === 'audio'
        ? normalizeStudioClips([row])[0]
        : normalizeStudioReferences([row]).map((reference) => ({ kind: 'image' as const, ...reference }))[0];
    if (file && !unique.some((held) => sameRecentFile(held, file))) unique.push(file);
  }
  return unique.slice(0, RECENT_FILE_COUNT);
}

// Each change reads the list the one before it wrote. The queue holds only that a change ended, never its list.
let recentQueue: Promise<void> = Promise.resolve();

function changeStudioRecent(
  change: (earlier: StudioRecentFile[]) => StudioRecentFile[],
  store: StudioReferenceStore
): Promise<StudioRecentFile[]> {
  const run = recentQueue.then(async () => {
    let kept: StudioRecentFile[] | null = null;
    let changed = false;
    const turn = (stored: unknown) => {
      const earlier = normalizeStudioRecent(stored);
      const next = normalizeStudioRecent({ files: change(earlier) });
      changed = next.length !== earlier.length || next.some((file, at) => !sameRecentFile(file, earlier[at]));
      kept = changed ? next : earlier;
      return changed ? { version: 2, files: next } : undefined;
    };
    try {
      await changeStored(store, RECENT_FILES_KEY, turn);
      if (changed) tellStudioWindows({ type: 'recent' });
    } catch {
      // Recent files are a convenience; a full store must not break attaching.
      if (!kept) turn(undefined);
    }
    return kept ?? [];
  });
  recentQueue = run.then(
    () => undefined,
    () => undefined
  );
  return run;
}

export function _studioRecentQueueForTest(): Promise<void> {
  return recentQueue;
}

/** The files used as references lately, newest first. */
export async function readStudioRecent(
  store: StudioReferenceStore = indexedDbReferenceStore
): Promise<StudioRecentFile[]> {
  try {
    return normalizeStudioRecent(await store.read(RECENT_FILES_KEY));
  } catch {
    return [];
  }
}

/** Puts `files` ahead of the recent ones, each file once; answers the files kept. */
export function rememberStudioRecent(
  files: readonly StudioRecentFile[],
  store: StudioReferenceStore = indexedDbReferenceStore
): Promise<StudioRecentFile[]> {
  return changeStudioRecent((earlier) => [...files, ...earlier], store);
}

/** Drops `file` from the recent files; answers the files kept. */
export function forgetStudioRecent(
  file: StudioRecentFile,
  store: StudioReferenceStore = indexedDbReferenceStore
): Promise<StudioRecentFile[]> {
  return changeStudioRecent((earlier) => earlier.filter((held) => !sameRecentFile(held, file)), store);
}

export function readStudioAssetReferences(
  assetId: string,
  store: StudioReferenceStore = indexedDbReferenceStore
): Promise<StudioCachedReference[]> {
  return readReferences(assetReferencesKey(assetId), store);
}

export function writeStudioAssetReferences(
  assetId: string,
  references: StudioCachedReference[],
  store: StudioReferenceStore = indexedDbReferenceStore
): Promise<void> {
  return writeReferences(assetReferencesKey(assetId), references, store);
}

const assetRemovalListeners = new Set<(assetId: string) => void>();

/** Calls `listener` with each work whose references are forgotten; answers the way to stop. */
export function onStudioAssetReferencesRemoved(listener: (assetId: string) => void): () => void {
  assetRemovalListeners.add(listener);
  return () => {
    assetRemovalListeners.delete(listener);
  };
}

export async function removeStudioAssetReferences(
  assetId: string,
  store: StudioReferenceStore = indexedDbReferenceStore
): Promise<void> {
  for (const listener of assetRemovalListeners) listener(assetId);
  try {
    await Promise.all([store.remove(assetReferencesKey(assetId)), store.remove(assetMaskKey(assetId))]);
  } catch {
    // Asset deletion still succeeds if its rebuildable local cache is unavailable.
  }
}

/** The painted area an area edit's result was made with, kept to make the edit again. */
function assetMaskKey(assetId: string): string {
  return assetKey('mask', assetId);
}

export async function readStudioAssetMask(
  assetId: string,
  store: StudioReferenceStore = indexedDbReferenceStore
): Promise<string> {
  try {
    const mask = record(await store.read(assetMaskKey(assetId)))?.mask;
    return typeof mask === 'string' && mask.startsWith('data:image/png;base64,') ? mask : '';
  } catch {
    return '';
  }
}

export async function writeStudioAssetMask(
  assetId: string,
  mask: string,
  store: StudioReferenceStore = indexedDbReferenceStore
): Promise<void> {
  try {
    await store.write(assetMaskKey(assetId), { version: 1, mask });
  } catch {
    // Like references, a mask that cannot be kept only means the edit is painted again.
  }
}
