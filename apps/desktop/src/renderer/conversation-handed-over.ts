// What a mounted part of a conversation alone holds (the picks of an open question, an edited command), as the
// conversation moves between windows (conversation-handover.ts): each part answers for its own under a name of its
// session, and the same part mounted in the other window takes it back once.
import { useLayoutEffect, useRef } from 'react';

const holders = new Map<string, Map<string, () => unknown>>();
const arrived = new Map<string, Map<string, unknown>>();

/** `read` answers undefined for nothing worth taking along. An empty `sessionId` holds nothing. */
export function useHandedOver(sessionId: string | undefined, name: string, read: () => unknown): void {
  const latest = useRef(read);
  latest.current = read;
  useLayoutEffect(() => {
    if (!sessionId) return undefined;
    const answer = () => latest.current();
    const parts = holders.get(sessionId) ?? new Map<string, () => unknown>();
    holders.set(sessionId, parts.set(name, answer));
    return () => {
      if (parts.get(name) === answer) parts.delete(name);
      if (!parts.size && holders.get(sessionId) === parts) holders.delete(sessionId);
    };
  }, [sessionId, name]);
}

export function takeHandedOver<T>(sessionId: string | undefined, name: string): T | undefined {
  const parts = sessionId ? arrived.get(sessionId) : undefined;
  const value = parts?.get(name);
  parts?.delete(name);
  return value as T | undefined;
}

export function handedOverOf(sessionId: string): [string, unknown][] {
  return [...(holders.get(sessionId) ?? [])].flatMap(([name, read]): [string, unknown][] => {
    const value = read();
    return value === undefined ? [] : [[name, value]];
  });
}

/** A part that stood here all along kept its own. */
export function adoptHandedOver(sessionId: string, parts: readonly (readonly [string, unknown])[]): void {
  const standing = holders.get(sessionId);
  arrived.set(sessionId, new Map(parts.filter(([name]) => !standing?.has(name))));
}
