import type { ClientMethods, ServerNotification } from '../../../../packages/protocol/src/index.ts';

type StorageMethod = Extract<keyof ClientMethods, `storage/${string}`>;
/** The library assigns the `opId` of a call that changes something. */
type StorageParams<M extends StorageMethod> = Omit<ClientMethods[M]['params'], 'opId'>;
export type StorageAnnouncement = Extract<ServerNotification, { method: `storage/${string}` }>;

/** The `storage/*` part of the page's core connection: the window's own (core-direct/install.ts) or the phone's
 *  (remote-protocol-storage.ts). */
export interface StorageLink {
  call<M extends StorageMethod>(method: M, params: StorageParams<M>): Promise<ClientMethods[M]['result']>;
  onAnnounced(listener: (announcement: StorageAnnouncement) => void): () => void;
  /** The connection came back: what the core announced meanwhile was not heard. */
  onReconnected(listener: () => void): () => void;
}

let installed: StorageLink | null = null;

export function installStorageLink(link: StorageLink): void {
  installed = link;
}

export function storageLink(): StorageLink {
  if (!installed) throw new Error('This page has no core connection.');
  return installed;
}

export function isStorageAnnouncement(notification: { method: string }): notification is StorageAnnouncement {
  return notification.method === 'storage/clean/updated' || notification.method === 'storage/summary/updated';
}
