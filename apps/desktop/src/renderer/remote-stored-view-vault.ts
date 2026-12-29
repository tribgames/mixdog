// The phone's encrypted copy of what it showed last (remote-stored-view.ts): one record per PC, sealed with a key derived from two
// secrets. One is a random key per PC that the phone app keeps in the system's key store (Android Keystore, iOS Keychain) and
// drops with that PC; the other is the pairing itself, so a new pairing, even with the same PC, reads nothing of the old one's.
import { nativeAppInfo } from '../shared/native-app';
import { clearHeldMedia, heldMediaScope, type HeldMediaKey } from './remote-held-media';
import { defaultIdbFactory, openSingleStoreDatabase, type IdbFactory } from './remote-idb';

const DATABASE = 'mixdog-remote-stored-view';
const STORE = 'views';
/** Of the record and of what it holds: another number is not read. */
const FORMAT = 1;
const KEY_BYTES = 32;
const IV_BYTES = 12;

interface SealedView {
  format: number;
  iv: Uint8Array<ArrayBuffer>;
  sealed: ArrayBuffer;
}

export interface StoredViewVault {
  /** What was written last, or null: nothing stored, no secure key, another pairing's, damaged, or of another format. */
  read(): Promise<unknown>;
  /** False when nothing was written. */
  write(view: unknown): Promise<boolean>;
}

const bytes = (text: string): Uint8Array<ArrayBuffer> => new TextEncoder().encode(text);

function decodeKey(encoded: unknown): Uint8Array<ArrayBuffer> | null {
  if (typeof encoded !== 'string') return null;
  try {
    const key = Uint8Array.from(atob(encoded), (char) => char.charCodeAt(0));
    return key.length === KEY_BYTES ? key : null;
  } catch {
    return null;
  }
}

/** Null on every surface without a system key store: a browser page, an older app, a page with no Web Crypto (plain http). */
async function sealingKey(hostId: string, scope: string, info: string): Promise<CryptoKey | null> {
  const subtle = globalThis.crypto?.subtle;
  if (!subtle) return null;
  const native = decodeKey(await nativeAppInfo()?.call?.('getStoredViewKey', { hostId }));
  if (!native) return null;
  const secret = await subtle.importKey('raw', native, 'HKDF', false, ['deriveKey']);
  native.fill(0);
  return subtle.deriveKey(
    { name: 'HKDF', hash: 'SHA-256', salt: bytes(scope), info: bytes(info) },
    secret,
    { name: 'AES-GCM', length: 256 },
    false,
    ['encrypt', 'decrypt']
  );
}

/** The names a pairing with a PC goes by: another PC, server or pairing secret is another scope. */
export const pairingScope = (pairing: {
  serverBase: string;
  deviceId: string;
  serverPublicKey: string;
  pairingSecret: string;
}): string => [pairing.serverBase, pairing.deviceId, pairing.serverPublicKey, pairing.pairingSecret].join('\n');

/** What the files of `scope` kept on this phone are sealed with (remote-held-media.ts); null where nothing may be kept. */
export async function heldMediaKey(hostId: string, scope: string): Promise<HeldMediaKey | null> {
  const key = await sealingKey(hostId, scope, 'mixdog held media v1');
  if (!key) return null;
  const digest = new Uint8Array(await crypto.subtle.digest('SHA-256', bytes(scope)));
  const name = Array.from(digest, (byte) => byte.toString(16).padStart(2, '0')).join('');
  return { key, scope: heldMediaScope(hostId, name) };
}

const inStore = async <T>(
  factory: IdbFactory,
  mode: IDBTransactionMode,
  work: (store: IDBObjectStore) => IDBRequest
): Promise<T | undefined> => {
  const database = await openSingleStoreDatabase(factory, DATABASE, STORE);
  try {
    return await new Promise<T | undefined>((resolve, reject) => {
      const transaction = database.transaction(STORE, mode);
      const request = work(transaction.objectStore(STORE));
      transaction.oncomplete = () => resolve(request.result as T | undefined);
      transaction.onerror = () => reject(transaction.error);
      transaction.onabort = () => reject(transaction.error);
    });
  } finally {
    database.close();
  }
};

function sealedView(value: unknown): SealedView | null {
  const record = value as Partial<SealedView> | null | undefined;
  return record?.format === FORMAT && record.iv instanceof Uint8Array && record.sealed ? (record as SealedView) : null;
}

/** The vault of one pairing, under the record key of its PC. `current`: the pairing still stands; nothing is written once it
 *  does not. */
export function createStoredViewVault(
  { recordKey, hostId, scope, current }: { recordKey: string; hostId: string; scope: string; current(): boolean },
  factory?: IdbFactory
): StoredViewVault {
  let derived: Promise<CryptoKey | null> | undefined;
  const key = (): Promise<CryptoKey | null> => {
    derived ??= sealingKey(hostId, scope, 'mixdog stored view v1').catch(() => null);
    return derived;
  };
  const cipher = (iv: Uint8Array<ArrayBuffer>) => ({
    name: 'AES-GCM',
    iv,
    additionalData: bytes(`${FORMAT}\n${hostId}`),
  });
  const put = async (view: unknown): Promise<boolean> => {
    try {
      const seal = await key();
      if (!seal || !current()) return false;
      const iv = crypto.getRandomValues(new Uint8Array(IV_BYTES));
      const sealed = await crypto.subtle.encrypt(cipher(iv), seal, bytes(JSON.stringify(view)));
      // One transaction: the app ended in the middle of it leaves the record before.
      let written = false;
      await inStore(factory ?? defaultIdbFactory(), 'readwrite', (store) => {
        written = current();
        return written
          ? store.put({ format: FORMAT, iv, sealed } satisfies SealedView, recordKey)
          : store.get(recordKey);
      });
      return written;
    } catch {
      return false;
    }
  };
  // One after another: a shorter view, written after one still being sealed, is the one that stays.
  let writes: Promise<boolean> = Promise.resolve(false);
  return {
    async read() {
      try {
        const [record, unseal] = await Promise.all([
          inStore<unknown>(factory ?? defaultIdbFactory(), 'readonly', (store) => store.get(recordKey)),
          key(),
        ]);
        const held = sealedView(record);
        if (!held || !unseal || !current()) return null;
        const plain = await crypto.subtle.decrypt(cipher(held.iv), unseal, held.sealed);
        return current() ? (JSON.parse(new TextDecoder().decode(plain)) as unknown) : null;
      } catch {
        return null;
      }
    },
    write(view) {
      writes = writes.then(() => put(view));
      return writes;
    },
  };
}

/** Forgets what is stored of a PC: its view's record, its kept files, and their key, without which what could not be deleted is
 *  unreadable. */
export async function clearStoredView(recordKey: string, hostId: string, factory?: IdbFactory): Promise<void> {
  if (!nativeAppInfo()?.call) return;
  await Promise.allSettled([
    (async () => inStore(factory ?? defaultIdbFactory(), 'readwrite', (store) => store.delete(recordKey)))(),
    (async () => clearHeldMedia(hostId, factory))(),
    (async () => nativeAppInfo()?.call?.('dropStoredViewKey', { hostId }))(),
  ]);
}
