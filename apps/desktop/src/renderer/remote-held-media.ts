// The files the service worker keeps on this phone (public/sw-media.js "Files kept on this phone"), let go of with their PC.
import { defaultIdbFactory, openSingleStoreDatabase, type IdbFactory } from './remote-idb';

const DATABASE = 'mixdog-held-media';
const STORE = 'blocks';

/** What seals the files kept of one pairing, and its name in the store. */
export interface HeldMediaKey {
  key: CryptoKey;
  scope: string;
}

/** The store's name for the pairing `pairing` of the PC `hostId`. */
export const heldMediaScope = (hostId: string, pairing: string): string => `${hostId}/${pairing}`;

/** Deletes the files kept of every pairing with the PC `hostId`. */
export async function clearHeldMedia(hostId: string, factory: IdbFactory = defaultIdbFactory()): Promise<void> {
  // '0' follows '/': every scope of this PC and no other's.
  const held = ['file', 'block'].map((kind) => IDBKeyRange.bound([kind, `${hostId}/`], [kind, `${hostId}0`]));
  const database = await openSingleStoreDatabase(factory, DATABASE, STORE);
  try {
    await new Promise<void>((resolve, reject) => {
      const transaction = database.transaction(STORE, 'readwrite');
      const store = transaction.objectStore(STORE);
      for (const range of held) store.delete(range);
      transaction.oncomplete = () => resolve();
      transaction.onerror = () => reject(transaction.error);
      transaction.onabort = () => reject(transaction.error);
    });
  } finally {
    database.close();
  }
}
