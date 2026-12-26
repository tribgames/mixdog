import type { ClientMethods } from '../../../../packages/protocol/src/index.ts';
import type { ProtocolClient, SessionFold } from '../../../../packages/protocol-client/src/index.ts';
import { phoneCallError } from './remote-protocol-scm';
import type { NodeCall, PhoneProtocolAdapter } from './remote-shim-protocol';
import { installStorageLink, isStorageAnnouncement, type StorageAnnouncement, type StorageLink } from './storage-link';

const METHODS = [
  'storage/getStorageSummary',
  'storage/listStorageItems',
  'storage/previewStorageClean',
  'storage/previewStorageClean',
  'storage/cleanStorage',
  'storage/cancelStorageClean',
] as const satisfies readonly (keyof ClientMethods)[];

const calls: Record<string, NodeCall> = Object.fromEntries(
  METHODS.map((method): [string, NodeCall] => [
    method,
    async ([params], host) => {
      try {
        return await (host.client().call as (m: string, p: unknown) => Promise<unknown>)(method, params);
      } catch (error) {
        throw phoneCallError(error);
      }
    },
  ])
);

export const adapter: PhoneProtocolAdapter = {
  group: 'storage',
  calls,
  install(host) {
    const announced = new Set<(announcement: StorageAnnouncement) => void>();
    const reconnected = new Set<() => void>();
    let off: (() => void) | undefined;
    const follow = (client: ProtocolClient<SessionFold>) => {
      off?.();
      off = client.on((event) => {
        if (event.type === 'notification') {
          const { notification } = event as { notification: { method: string } };
          if (isStorageAnnouncement(notification)) for (const listener of [...announced]) listener(notification);
        } else if (event.type === 'status' && client.status.state === 'ready') {
          for (const listener of [...reconnected]) listener();
        }
      });
      for (const listener of [...reconnected]) listener();
    };
    const listen = <T>(listeners: Set<T>, listener: T) => {
      listeners.add(listener);
      return () => void listeners.delete(listener);
    };
    const stop = host.onClient?.(follow);
    installStorageLink({
      call: ((method, params) => host.ctx.call(method, [params])) as StorageLink['call'],
      onAnnounced: (listener) => listen(announced, listener),
      onReconnected: (listener) => listen(reconnected, listener),
    });
    return () => {
      stop?.();
      off?.();
    };
  },
};
