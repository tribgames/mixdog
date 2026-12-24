import { useSyncExternalStore } from 'react';

const unwatched = () => () => undefined;

/** A store's present value, followed only while `active`: a kept but hidden surface hears nothing of it, and shown
 *  again it reads what the store holds in that same render. */
export function useStoreWhile<T>(active: boolean, subscribe: (listener: () => void) => () => void, read: () => T): T {
  return useSyncExternalStore(active ? subscribe : unwatched, read, read);
}
