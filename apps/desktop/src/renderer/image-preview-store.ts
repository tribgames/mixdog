import { registerIdleReclaim } from './idle-reclaim';
import { loadImage } from './load-image';
import { isRemoteContentSurface } from './remote-conversation-privacy';
import { enforceRendererCacheBudget, registerBudgetedCache } from './renderer-cache-budget';
import { afterStartupReads } from './startup-reads';

const PREVIEW_MAX_SIDE = 320;
export const PREVIEW_MAX_BYTES = 40 * 1024;
const PREVIEW_STORE_MAX_BYTES = 50 * 1024 * 1024;
export const HOT_LIMIT = 96;

export interface PreviewMeta {
  key: string;
  session: string;
  size: number;
  at: number;
}

/** Eviction and session deletion run against what the backend holds right now
 *  (one transaction), never a window's cached view: several windows share it. */
export interface PreviewBackend {
  getData(key: string): Promise<string | undefined>;
  put(meta: PreviewMeta, data: string): Promise<void>;
  /** Refreshes recency of an entry that still exists. */
  touch(key: string, at: number): Promise<void>;
  /** Drops least-recently-used entries (never `keepKey`) until the total fits; returns the dropped keys. */
  evict(maxBytes: number, keepKey: string): Promise<string[]>;
  /** Drops every entry of the session; returns the dropped keys. */
  removeSession(session: string): Promise<string[]>;
}

function pickEvictions(metas: PreviewMeta[], maxBytes: number, keepKey: string): string[] {
  let total = 0;
  for (const meta of metas) total += meta.size;
  const evicted: string[] = [];
  if (total <= maxBytes) return evicted;
  for (const meta of [...metas].sort((a, b) => a.at - b.at)) {
    if (total <= maxBytes) break;
    if (meta.key === keepKey) continue;
    total -= meta.size;
    evicted.push(meta.key);
  }
  return evicted;
}

export function memoryPreviewBackend(): PreviewBackend {
  const metas = new Map<string, PreviewMeta>();
  const data = new Map<string, string>();
  const drop = (keys: string[]) => {
    for (const key of keys) {
      metas.delete(key);
      data.delete(key);
    }
    return keys;
  };
  return {
    getData: async (key) => data.get(key),
    put: async (meta, value) => {
      metas.set(meta.key, meta);
      data.set(meta.key, value);
    },
    touch: async (key, at) => {
      const meta = metas.get(key);
      if (meta) metas.set(key, { ...meta, at });
    },
    evict: async (maxBytes, keepKey) => drop(pickEvictions([...metas.values()], maxBytes, keepKey)),
    removeSession: async (session) =>
      drop([...metas.values()].filter((meta) => meta.session === session).map((meta) => meta.key)),
  };
}

const DB_NAME = 'mixdog-image-previews';

export function request<T>(req: IDBRequest<T>): Promise<T> {
  return new Promise((resolve, reject) => {
    req.onsuccess = () => resolve(req.result);
    req.onerror = () => reject(req.error);
  });
}

export function transactionDone(tx: IDBTransaction): Promise<void> {
  return new Promise((resolve, reject) => {
    tx.oncomplete = () => resolve();
    tx.onerror = () => reject(tx.error);
    tx.onabort = () => reject(tx.error);
  });
}

function indexedDbPreviewBackend(factory: IDBFactory = indexedDB): PreviewBackend {
  let opened: Promise<IDBDatabase> | null = null;
  const open = () => {
    opened ??= new Promise<IDBDatabase>((resolve, reject) => {
      const req = factory.open(DB_NAME, 1);
      req.onupgradeneeded = () => {
        req.result.createObjectStore('meta', { keyPath: 'key' });
        req.result.createObjectStore('data');
      };
      req.onsuccess = () => resolve(req.result);
      req.onerror = () => reject(req.error);
    });
    return opened;
  };
  return {
    async getData(key) {
      const db = await open();
      return request(db.transaction('data').objectStore('data').get(key) as IDBRequest<string | undefined>);
    },
    async put(meta, value) {
      const db = await open();
      const tx = db.transaction(['meta', 'data'], 'readwrite');
      tx.objectStore('meta').put(meta);
      tx.objectStore('data').put(value, meta.key);
      await transactionDone(tx);
    },
    async touch(key, at) {
      const db = await open();
      const tx = db.transaction('meta', 'readwrite');
      const store = tx.objectStore('meta');
      const req = store.get(key) as IDBRequest<PreviewMeta | undefined>;
      req.onsuccess = () => {
        if (req.result) store.put({ ...req.result, at });
      };
      await transactionDone(tx);
    },
    async evict(maxBytes, keepKey) {
      return dropWhere((metas) => pickEvictions(metas, maxBytes, keepKey));
    },
    async removeSession(session) {
      return dropWhere((metas) => metas.filter((meta) => meta.session === session).map((meta) => meta.key));
    },
  };
  /** Reads the stored metadata and deletes the chosen entries in one transaction. */
  async function dropWhere(choose: (metas: PreviewMeta[]) => string[]): Promise<string[]> {
    const db = await open();
    const tx = db.transaction(['meta', 'data'], 'readwrite');
    const done = transactionDone(tx);
    const dropped: string[] = [];
    const req = tx.objectStore('meta').getAll() as IDBRequest<PreviewMeta[]>;
    req.onsuccess = () => {
      for (const key of choose(req.result)) {
        tx.objectStore('meta').delete(key);
        tx.objectStore('data').delete(key);
        dropped.push(key);
      }
    };
    await done;
    return dropped;
  }
}

export function previewKey(session: string, line: string): string {
  return `${session}|${line.trim()}`;
}

let imagePreviewHotSequence = 0;

export function createImagePreviewStore(backend: PreviewBackend, maxBytes = PREVIEW_STORE_MAX_BYTES) {
  const name = `image-preview-hot-${++imagePreviewHotSequence}`;
  const hot = new Map<string, string>();
  const reads = new Set<{ key: string }>();
  let hotChars = 0;
  let clock = 0;
  const tick = () => {
    clock = Math.max(Date.now(), clock + 1);
    return clock;
  };
  const hotSession = new Map<string, string>();
  let unregisterBudget: (() => void) | null = null;
  let unregisterReclaim: (() => void) | null = null;

  const unregisterIfEmpty = () => {
    if (hot.size) return;
    unregisterBudget?.();
    unregisterBudget = null;
    unregisterReclaim?.();
    unregisterReclaim = null;
  };

  const forget = (key: string) => {
    const existing = hot.get(key);
    if (existing !== undefined) {
      hotChars -= existing.length + key.length;
      hot.delete(key);
    }
    hotSession.delete(key);
    unregisterIfEmpty();
  };

  const clearHot = () => {
    if (!hot.size) return;
    hot.clear();
    hotSession.clear();
    hotChars = 0;
    unregisterIfEmpty();
  };

  const trimHot = (target: number) => {
    while (hotChars > target && hot.size > 0) {
      forget(hot.keys().next().value as string);
    }
  };

  const ensureRegistered = () => {
    if (!unregisterBudget) {
      unregisterBudget = registerBudgetedCache({
        name,
        chars: () => hotChars,
        trim: trimHot,
      });
    }
    if (!unregisterReclaim) {
      unregisterReclaim = registerIdleReclaim(clearHot);
    }
  };

  const remember = (key: string, dataUrl: string, session?: string) => {
    const preservedSession = session ?? hotSession.get(key);
    const existing = hot.get(key);
    if (existing !== undefined) {
      hotChars -= existing.length + key.length;
      hot.delete(key);
    }
    hot.set(key, dataUrl);
    hotChars += dataUrl.length + key.length;
    if (preservedSession !== undefined) hotSession.set(key, preservedSession);
    while (hot.size > HOT_LIMIT) forget(hot.keys().next().value as string);
    ensureRegistered();
    enforceRendererCacheBudget();
  };
  return {
    /** Synchronous read of what this window already loaded or stored. */
    peek: (key: string): string | undefined => hot.get(key),
    async get(key: string): Promise<string | undefined> {
      let dataUrl = hot.get(key);
      if (dataUrl === undefined) {
        const read = { key };
        reads.add(read);
        try {
          dataUrl = await backend.getData(key);
          if (!reads.has(read)) return undefined;
        } finally {
          reads.delete(read);
        }
      }
      if (!dataUrl) return undefined;
      remember(key, dataUrl);
      void backend.touch(key, tick()).catch(() => undefined);
      return dataUrl;
    },
    async put(key: string, session: string, dataUrl: string): Promise<void> {
      remember(key, dataUrl, session);
      await backend.put({ key, session, size: dataUrl.length, at: tick() }, dataUrl);
      for (const evictedKey of await backend.evict(maxBytes, key)) forget(evictedKey);
    },
    async deleteSession(session: string): Promise<void> {
      const belongs = (key: string) => (hotSession.get(key) ?? key.split('|')[0]) === session;
      for (const read of reads) if (belongs(read.key)) reads.delete(read);
      const own = () => [...hot.keys()].filter(belongs);
      for (const key of own()) forget(key);
      for (const key of await backend.removeSession(session)) forget(key);
      for (const key of own()) forget(key);
    },
  };
}

export type ImagePreviewStore = ReturnType<typeof createImagePreviewStore>;

export const persistentImagePreviews: ImagePreviewStore = createImagePreviewStore(
  typeof indexedDB === 'undefined' || isRemoteContentSurface() ? memoryPreviewBackend() : indexedDbPreviewBackend()
);

/** Downscales a data URL to at most 320 px on its longest side, re-encoded
 *  (WebP, else JPEG) to roughly 40 KB. */
export async function makeImageThumbnail(dataUrl: string): Promise<string> {
  return drawThumbnail(await loadImage(dataUrl));
}

/** `dataUrl` itself when it already is thumbnail-sized (sides and bytes), else
 *  its `makeImageThumbnail` downscale. Rejects when it is not a picture. */
export async function fitImageThumbnail(dataUrl: string): Promise<string> {
  const image = await loadImage(dataUrl);
  const fits =
    Math.max(image.naturalWidth, image.naturalHeight) <= PREVIEW_MAX_SIDE &&
    dataUrl.length * 0.75 <= PREVIEW_MAX_BYTES * 2;
  return fits ? dataUrl : drawThumbnail(image);
}

function drawThumbnail(image: HTMLImageElement): string {
  const scale = Math.min(1, PREVIEW_MAX_SIDE / Math.max(image.naturalWidth, image.naturalHeight, 1));
  const canvas = document.createElement('canvas');
  canvas.width = Math.max(1, Math.round(image.naturalWidth * scale));
  canvas.height = Math.max(1, Math.round(image.naturalHeight * scale));
  const context = canvas.getContext('2d');
  if (!context) throw new Error('canvas unavailable');
  context.drawImage(image, 0, 0, canvas.width, canvas.height);
  let type = 'image/webp';
  let out = '';
  for (let quality = 0.82; quality >= 0.3; quality -= 0.15) {
    out = canvas.toDataURL(type, quality);
    if (!out.startsWith('data:image/webp')) {
      type = 'image/jpeg';
      out = canvas.toDataURL(type, quality);
    }
    if (out.length * 0.75 <= PREVIEW_MAX_BYTES) break;
  }
  return out;
}

export type SessionPreviewsListener = (session: string) => void;
const deletionListeners = new Set<SessionPreviewsListener>();

/** Called whenever a session's previews are deleted (so in-memory bookkeeping can forget it). */
export function onSessionPreviewsDeleted(listener: SessionPreviewsListener): () => void {
  deletionListeners.add(listener);
  return () => deletionListeners.delete(listener);
}

export function deleteSessionImagePreviews(session: string): void {
  if (!session) return;
  for (const listener of deletionListeners) listener(session);
  void persistentImagePreviews.deleteSession(session).catch(() => undefined);
}

// Earlier builds saved a new chat's first-send previews under the empty
// session, where any chat could show them and nothing deleted them. Purged once.
const LEGACY_PURGE_FLAG = 'mixdog.image-previews.empty-session-purged.v1';

/** The page's localStorage; undefined where reading it throws (an opaque or
 *  sandboxed origin denies the property itself, not just its writes). */
function deviceStorage(): Pick<Storage, 'getItem' | 'setItem'> | undefined {
  try {
    return typeof localStorage === 'undefined' ? undefined : localStorage;
  } catch {
    return undefined;
  }
}

/** Deletes the empty-session entries, once per device profile. */
export function purgeEmptySessionPreviews(
  store: ImagePreviewStore = persistentImagePreviews,
  storage: Pick<Storage, 'getItem' | 'setItem'> | undefined = deviceStorage()
): Promise<void> {
  try {
    if (storage?.getItem(LEGACY_PURGE_FLAG)) return Promise.resolve();
  } catch {
    // Unreadable storage: purging again is harmless.
  }
  return store.deleteSession('').then(
    () => {
      try {
        storage?.setItem(LEGACY_PURGE_FLAG, '1');
      } catch {
        // Purged again next start.
      }
    },
    () => undefined
  );
}

// Once the boot hold on startup reads lets go, in any window, never during the launch. Asked after the module graph
// has run, so the entry's hold (taken in the same job) is already in place.
if (typeof indexedDB !== 'undefined' && !isRemoteContentSurface()) {
  queueMicrotask(() => afterStartupReads(() => void purgeEmptySessionPreviews()));
}
