/** Whether the phone's feed still holds a session's publications after the page was away (remote-session-states.ts
 *  `pending`): its lane is not yet the one the return will show. Nothing is held where no remote feed follows sessions. */
let source: ((sessionId: string) => boolean) | null = null;
const listeners = new Set<() => void>();

export function remoteCatchUpChanged(): void {
  for (const listener of [...listeners]) listener();
}

/** Installs the feed that answers `remoteCatchUpPending`; returns its removal, which leaves a later one in place. */
export function setRemoteCatchUpSource(pending: (sessionId: string) => boolean): () => void {
  source = pending;
  remoteCatchUpChanged();
  return () => {
    if (source !== pending) return;
    source = null;
    remoteCatchUpChanged();
  };
}

export function remoteCatchUpPending(sessionId: string): boolean {
  return Boolean(sessionId) && (source?.(sessionId) ?? false);
}

export function subscribeRemoteCatchUp(listener: () => void): () => void {
  listeners.add(listener);
  return () => void listeners.delete(listener);
}
