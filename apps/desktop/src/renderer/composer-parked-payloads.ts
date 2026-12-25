// Payloads of composer chips nobody is looking at (a parked tab's, a refused send waiting for its conversation) wait in
// this profile's IndexedDB; memory keeps a descriptor that draws the same card. Each window writes under an owner id
// whose Web Lock it holds while it lives; a window starting up deletes an owner's payloads only while it holds that
// owner's own lock, which no living window lets go of.
import { composerCardMeta, pdfFirstPage } from './attachment-card';
import type { ComposerAttachment } from './composer-support';
import { looksLikeCode, minimapRows, type MinimapRows } from './file-thumbnail-art';
import { request, transactionDone } from './image-preview-store';
import { loadImage } from './load-image';
import { isRemoteContentSurface } from './remote-conversation-privacy';

/** The card a parked chip draws without its payload: what it drew while it held it. */
export type ParkedPayloadPreview = {
  /** Image chips: the picture as the card shows it (its own bytes when those are no larger). */
  imageUrl?: string;
  /** Text chips: whether the whole text reads as code, and both its minimaps. */
  code?: boolean;
  minimap?: MinimapRows;
  /** PDF chips: the first page the card drew, when it drew one. */
  pageUrl?: string;
  meta: string;
  /** Characters the preview keeps in memory. */
  chars: number;
};

/** Where a parked chip's payload waits, and the length its `data` has when read back. */
export type ParkedPayload = {
  id: string;
  length: number;
  preview: ParkedPayloadPreview;
  /** The payload did not come along from the window the chip was in: its card says so. */
  lost?: true;
};

export interface ParkedPayloadBackend {
  put(id: string, owner: string, data: string): Promise<void>;
  get(id: string): Promise<string | undefined>;
  has(id: string): Promise<boolean>;
  remove(id: string): Promise<void>;
  /** The owners that have payloads stored. */
  owners(): Promise<string[]>;
  /** Deletes every payload of `owner`, in one transaction. */
  removeOwner(owner: string): Promise<void>;
}

export interface ParkedPayloadStore {
  /** Resolves to the payload's id once it is durably stored; rejects when it is not. */
  write(data: string): Promise<string>;
  /** Rejects when the payload is not stored. */
  read(id: string): Promise<string>;
  /** Whether the payload is still stored (a store cleared or evicted outside this window loses it). */
  has(id: string): Promise<boolean>;
  remove(id: string): Promise<void>;
  preview(attachment: ComposerAttachment): Promise<ParkedPayloadPreview>;
}

// `.attachment-card` (15-composer.css): every card is 104×80 CSS pixels, a picture covering it.
const CARD_WIDTH = 104;
const CARD_HEIGHT = 80;

/** The picture as the card shows it: cropped to cover the card, at the card's device pixels, lossless. */
async function cardPicture(dataUrl: string): Promise<string> {
  const image = await loadImage(dataUrl);
  const scale = Math.max(1, globalThis.devicePixelRatio || 1);
  const canvas = document.createElement('canvas');
  canvas.width = Math.round(CARD_WIDTH * scale);
  canvas.height = Math.round(CARD_HEIGHT * scale);
  const context = canvas.getContext('2d');
  if (!context) throw new Error('canvas unavailable');
  const cover = Math.max(canvas.width / image.naturalWidth, canvas.height / image.naturalHeight);
  const width = image.naturalWidth * cover;
  const height = image.naturalHeight * cover;
  context.imageSmoothingQuality = 'high';
  context.drawImage(image, (canvas.width - width) / 2, (canvas.height - height) / 2, width, height);
  const picture = canvas.toDataURL('image/png');
  return picture.length < dataUrl.length ? picture : dataUrl;
}

function previewOf(fields: Omit<ParkedPayloadPreview, 'chars'>): ParkedPayloadPreview {
  const chars =
    fields.meta.length +
    (fields.imageUrl?.length ?? 0) +
    (fields.pageUrl?.length ?? 0) +
    (fields.minimap ? JSON.stringify(fields.minimap).length : 0);
  return { ...fields, chars };
}

export async function parkedPayloadPreview(attachment: ComposerAttachment): Promise<ParkedPayloadPreview> {
  const meta = composerCardMeta(attachment);
  const { data } = attachment;
  if (attachment.kind === 'image') {
    return previewOf({ imageUrl: await cardPicture(`data:${attachment.mimeType};base64,${data}`), meta });
  }
  if (attachment.kind === 'text') return previewOf({ code: looksLikeCode(data), minimap: minimapRows(data), meta });
  if (attachment.kind === 'pdf') {
    // The page the card drew (or failed to draw: then it shows the drawn sheet), under the key it drew it by.
    const digest = attachment.contentDigest?.of === data ? attachment.contentDigest.sha256 : undefined;
    const pageUrl = await pdfFirstPage(data, undefined, digest).catch(() => undefined);
    return previewOf({ ...(pageUrl ? { pageUrl } : {}), meta });
  }
  return previewOf({ meta });
}

let payloadSequence = 0;

export function createParkedPayloadStore({
  backend,
  owner,
  ready = Promise.resolve(),
  preview = parkedPayloadPreview,
}: {
  backend: ParkedPayloadBackend;
  owner: string;
  /** Settles once `owner`'s lock is held: nothing is written before another window can tell this one is alive. */
  ready?: Promise<void>;
  preview?: (attachment: ComposerAttachment) => Promise<ParkedPayloadPreview>;
}): ParkedPayloadStore {
  return {
    async write(data) {
      await ready;
      const id = `${owner}/${++payloadSequence}`;
      await backend.put(id, owner, data);
      return id;
    },
    async read(id) {
      const data = await backend.get(id);
      if (typeof data !== 'string') throw new Error('The parked attachment is no longer stored.');
      return data;
    },
    has: (id) => backend.has(id),
    remove: (id) => backend.remove(id),
    preview,
  };
}

const DB_NAME = 'mixdog-composer-payloads';
const OWNERS = 'owners';
const DATA = 'data';

export function indexedDbParkedPayloadBackend(factory: Pick<IDBFactory, 'open'>): ParkedPayloadBackend {
  let opened: Promise<IDBDatabase> | null = null;
  const open = () => {
    opened ??= new Promise<IDBDatabase>((resolve, reject) => {
      const req = factory.open(DB_NAME, 1);
      req.onupgradeneeded = () => {
        req.result.createObjectStore(OWNERS);
        req.result.createObjectStore(DATA);
      };
      req.onsuccess = () => resolve(req.result);
      req.onerror = () => reject(req.error);
    });
    return opened;
  };
  return {
    async put(id, owner, data) {
      const tx = (await open()).transaction([OWNERS, DATA], 'readwrite');
      tx.objectStore(OWNERS).put(owner, id);
      tx.objectStore(DATA).put(data, id);
      await transactionDone(tx);
    },
    async get(id) {
      const db = await open();
      return request(db.transaction(DATA).objectStore(DATA).get(id) as IDBRequest<string | undefined>);
    },
    async has(id) {
      const db = await open();
      return (await request(db.transaction(DATA).objectStore(DATA).getKey(id))) !== undefined;
    },
    async remove(id) {
      const tx = (await open()).transaction([OWNERS, DATA], 'readwrite');
      tx.objectStore(OWNERS).delete(id);
      tx.objectStore(DATA).delete(id);
      await transactionDone(tx);
    },
    async owners() {
      const db = await open();
      const all = await request(db.transaction(OWNERS).objectStore(OWNERS).getAll() as IDBRequest<string[]>);
      return [...new Set(all.map(String))];
    },
    async removeOwner(owner) {
      const tx = (await open()).transaction([OWNERS, DATA], 'readwrite');
      const done = transactionDone(tx);
      const cursor = tx.objectStore(OWNERS).openCursor();
      cursor.onsuccess = () => {
        const at = cursor.result;
        if (!at) return;
        if (String(at.value) === owner) {
          tx.objectStore(DATA).delete(at.key);
          at.delete();
        }
        at.continue();
      };
      await done;
    },
  };
}

type OwnerLocks = Pick<LockManager, 'request'>;
const OWNER_LOCK_PREFIX = 'mixdog-composer-payloads:';

/** Holds `owner`'s lock for the life of this window; settles once it is held. */
export function holdPayloadOwner(locks: OwnerLocks, owner: string): Promise<void> {
  return new Promise((resolve, reject) => {
    locks
      .request(OWNER_LOCK_PREFIX + owner, () => {
        resolve();
        return new Promise<void>(() => {});
      })
      .catch(reject);
  });
}

/** Deletes the payloads of every owner whose own lock this window can take: no window lives under that owner, and none
 *  can again (an owner id is never reused), so no draft references them. A window reloaded is a new owner: what it
 *  parked before is deleted here as well, as the reload lost those drafts' attachments (it always did). */
export async function sweepClosedOwners(backend: ParkedPayloadBackend, locks: OwnerLocks, self: string): Promise<void> {
  for (const owner of await backend.owners()) {
    if (owner === self) continue;
    await locks.request(OWNER_LOCK_PREFIX + owner, { ifAvailable: true }, async (lock) => {
      if (lock) await backend.removeOwner(owner);
    });
  }
}

/** The store of this window, or null where payloads stay in memory: the remote surface keeps no conversation content on
 *  the device, and without IndexedDB or Web Locks no window could tell its payloads from a closed window's. */
export function defaultParkedPayloadStore(
  env: { remote: boolean; indexedDB?: Pick<IDBFactory, 'open'>; locks?: OwnerLocks; newOwner(): string } = {
    remote: isRemoteContentSurface(),
    indexedDB: globalThis.indexedDB,
    locks: globalThis.navigator?.locks,
    newOwner: () => globalThis.crypto.randomUUID(),
  }
): ParkedPayloadStore | null {
  if (env.remote || !env.indexedDB || !env.locks) return null;
  const { locks } = env;
  const owner = env.newOwner();
  const backend = indexedDbParkedPayloadBackend(env.indexedDB);
  const ready = holdPayloadOwner(locks, owner);
  void ready.then(() => sweepClosedOwners(backend, locks, owner)).catch(() => undefined);
  return createParkedPayloadStore({ backend, owner, ready });
}
