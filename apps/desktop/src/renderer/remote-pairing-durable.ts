import type { RelayE2EEDeviceKey } from '../shared/remote-e2ee';
import { generateSecureDesktopControllerKey } from '../shared/secure-desktop-grant';
import { defaultIdbFactory, openSingleStoreDatabase, type IdbFactory } from './remote-idb';
import { readStoredKey } from './remote-screen-controller-key';

const DATABASE = 'mixdog-remote-pairing';
const STORE = 'approvals';

export interface DurablePairing {
  token: string;
  e2eePublicKey: string;
  e2eeSecret: string;
  browserId: string;
  server: string;
  /** The device key the PC binds this pairing's credential to, in the same
   *  record so the two are only ever kept or lost together. Its private half
   *  is a CryptoKey that cannot be exported. */
  deviceKey?: RelayE2EEDeviceKey;
  /** Set with the key the first time this pairing's PC offered device keys,
   *  and kept: a challenge without the offer after that had it removed on the
   *  way (or comes from a PC no longer on a version with device keys). */
  deviceKeysOffered?: true;
  /** The approval secret the PC sealed with this pairing's approval: presented
   *  with the device key, it makes the approval final on the PC. */
  approval?: string;
}

/** One transaction, settled only when it COMPLETES with the value `work`
 *  reported: a resolved request is not yet a committed write. */
const transact = async <T>(
  factory: IdbFactory,
  mode: IDBTransactionMode,
  work: (store: IDBObjectStore, report: (value: T) => void) => void
): Promise<T> => {
  const database = await openSingleStoreDatabase(factory, DATABASE, STORE);
  try {
    return await new Promise<T>((resolve, reject) => {
      let reported: T | undefined;
      const transaction = database.transaction(STORE, mode);
      transaction.oncomplete = () => resolve(reported as T);
      transaction.onerror = () => reject(transaction.error);
      transaction.onabort = () => reject(transaction.error);
      work(transaction.objectStore(STORE), (value) => {
        reported = value;
      });
    });
  } finally {
    database.close();
  }
};

/** A stored record that is a whole pairing, with its device key when it holds a usable one. */
const readPairing = (value: unknown): DurablePairing | null => {
  if (!value || typeof value !== 'object') return null;
  const record = value as Partial<DurablePairing>;
  const fields = ['token', 'e2eePublicKey', 'e2eeSecret', 'browserId', 'server'] as const;
  if (!fields.every((field) => typeof record[field] === 'string' && record[field])) return null;
  const { deviceKey, ...pairing } = record as DurablePairing;
  const key = readStoredKey(deviceKey);
  return key ? { ...pairing, deviceKey: key } : pairing;
};

const read = (key: string, factory: IdbFactory): Promise<unknown> =>
  transact<unknown>(factory, 'readonly', (store, report) => {
    const request = store.get(key);
    request.onsuccess = () => report(request.result);
  });

/** Stores an approval, with the device key it was claimed with (whose id is
 *  the credential's) when there is one. */
export const saveDurablePairing = async (
  key: string,
  pairing: DurablePairing,
  factory: IdbFactory = defaultIdbFactory()
): Promise<void> => {
  await transact<undefined>(factory, 'readwrite', (store) => {
    store.put(pairing, key);
  });
};

/** The record holds a pairing that was not dropped: a claim does not write
 *  over it (the pairing and its device key would be lost with it). */
export class DurablePairingHeldError extends Error {
  constructor() {
    super('This container holds a pairing already.');
    this.name = 'DurablePairingHeldError';
  }
}

/** The device key a pairing claim is made with, kept in the record its
 *  approval will be written to (one with no pairing in it yet): the one a
 *  claim made before holds, or, with `renew` or when there is none, a new one
 *  written in its place. A record that holds a pairing is written over only
 *  when `dropped` (its pairing was refused or unpaired); otherwise this
 *  rejects with `DurablePairingHeldError`, and the pairing is to be restored.
 *  Rejects when the record cannot be read or written, so no claim names a key
 *  this container would not keep. */
export const claimDurableDeviceKey = async (
  key: string,
  renew: boolean,
  dropped: boolean,
  factory: IdbFactory = defaultIdbFactory()
): Promise<RelayE2EEDeviceKey> => {
  const fresh = await generateSecureDesktopControllerKey();
  const claimed = await transact<RelayE2EEDeviceKey | null>(factory, 'readwrite', (store, report) => {
    const request = store.get(key);
    request.onsuccess = () => {
      const held = request.result as { token?: unknown; deviceKey?: unknown } | undefined;
      if (held?.token && !dropped) {
        report(null);
        return;
      }
      const kept = held && !held.token ? readStoredKey(held.deviceKey) : null;
      if (kept && !renew) {
        report(kept);
        return;
      }
      store.put({ deviceKey: fresh }, key);
      report(fresh);
    };
  });
  if (!claimed) throw new DurablePairingHeldError();
  return claimed;
};

export const loadDurablePairing = async (
  key: string,
  factory: IdbFactory = defaultIdbFactory()
): Promise<DurablePairing | null> => readPairing(await read(key, factory));

/** Whether this pairing's PC has offered device keys (`deviceKeysOffered`).
 *  Rejects when the record cannot be read. */
export const durableDeviceKeysOffered = async (
  key: string,
  factory: IdbFactory = defaultIdbFactory()
): Promise<boolean> => (await loadDurablePairing(key, factory))?.deviceKeysOffered === true;

/** Deletes the record: the pairing and its device key go in one write. */
export const clearDurablePairing = async (key: string, factory: IdbFactory = defaultIdbFactory()): Promise<void> => {
  await transact<undefined>(factory, 'readwrite', (store) => {
    store.delete(key);
  });
};

/** A pairing's device key, or `lost`: one was made for this pairing and its record no longer holds it. */
export type DurableDeviceKey = { key: RelayE2EEDeviceKey } | { lost: true };

/** The key a record holds, with the approval secret it came with. */
const presented = (deviceKey: RelayE2EEDeviceKey, approval: string | undefined): RelayE2EEDeviceKey =>
  approval ? { ...deviceKey, approval } : deviceKey;

/** The device key in this pairing's record, made and written into it first
 *  when it has none, with the mark that its PC offers device keys (it is
 *  asked for only on that offer). A pairing with no record (one only
 *  localStorage holds) gets one, `pairing` and the key in the same write.
 *  `made`: the public half of a key already made for this pairing (empty if
 *  none was): a record that no longer holds it is not given another, because
 *  the PC takes this pairing's credential with that key alone. The key comes
 *  with the record's approval secret. Rejects when the record cannot be read
 *  or written, so no key is presented that is not kept. */
export const ensureDurableDeviceKey = async (
  key: string,
  pairing: DurablePairing,
  made: string,
  factory: IdbFactory = defaultIdbFactory()
): Promise<DurableDeviceKey> => {
  const held = readPairing(await read(key, factory));
  if (held?.deviceKey && held.deviceKeysOffered) return { key: presented(held.deviceKey, held.approval) };
  if (!held?.deviceKey && made) return { lost: true };
  const fresh = await generateSecureDesktopControllerKey();
  // The check and the write are one transaction: two pages racing end up with the first key written.
  return transact<DurableDeviceKey>(factory, 'readwrite', (store, report) => {
    const request = store.get(key);
    request.onsuccess = () => {
      const record = readPairing(request.result);
      const deviceKey = record?.deviceKey ?? fresh;
      store.put({ ...(record ?? pairing), deviceKey, deviceKeysOffered: true }, key);
      report({ key: presented(deviceKey, record?.approval) });
    };
  });
};
