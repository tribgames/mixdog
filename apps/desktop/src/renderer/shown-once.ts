// What the clients of a core show once between them: a version's news, the question about the statistics. The core holds
// both facts and pushes them; an older one holds neither, and what this device remembers stands alone.
import { useSyncExternalStore } from 'react';

import type { ShownOnce } from '../shared/shown-once';
import { record } from './record-utils';
import { isRemoteCallTimeoutError } from './remote-call-deadline';
import { isRemoteConnectionInterruptedError, subscribeRemoteReturn } from './remote-connection-state';
import { isRemoteBrowserRenderer } from './remote-ui-projection';
import { useSection, windowSectionStore } from './section-store';
import { isStoredViewRefusal } from './stored-view-refusal';

export function useShownOnce(): { releaseSeen: string; statsAsked: boolean } {
  const { releaseSeen, statsAsked } = record(useSection<unknown>('config', 'desktop'));
  return { releaseSeen: typeof releaseSeen === 'string' ? releaseSeen : '', statsAsked: statsAsked === true };
}

const coreHeard = (): boolean => (windowSectionStore()?.status() ?? 'ready') === 'ready';

const subscribeStore = (listener: () => void): (() => void) =>
  windowSectionStore()?.subscribe('*', listener) ?? (() => {});

/** The core is there and has said what it holds. Always so in a host that pushes nothing. */
export const useCoreHeard = (): boolean => useSyncExternalStore(subscribeStore, coreHeard, () => false);

/** Calls `listener` at each connection to the core after this one is gone: what failed for want of it can be asked again. */
export function atNextConnection(listener: () => void): () => void {
  if (isRemoteBrowserRenderer()) return subscribeRemoteReturn(listener);
  let was = coreHeard();
  return subscribeStore(() => {
    const now = coreHeard();
    const back = now && !was;
    was = now;
    if (back) listener();
  });
}

/** How the client library ends a call whose connection is gone. */
const CONNECTION_ENDS = new Set(['connectionLost', 'clientClosed', 'requestTimeout', 'opOutcomeUnknown']);

/** The core did not get to refuse it. */
function unheard(error: unknown): boolean {
  return (
    isRemoteConnectionInterruptedError(error) ||
    isRemoteCallTimeoutError(error) ||
    isStoredViewRefusal(error) ||
    CONNECTION_ENDS.has((error as { detail?: { kind?: string } } | null)?.detail?.kind ?? '')
  );
}

/** Tells every client of the core; where the core cannot be reached, at the next connection. One that refuses it, an older
 *  one, is not told again. */
export function noteShownOnce<What extends keyof ShownOnce>(what: What, value: ShownOnce[What]): void {
  void window.mixdogDesktop?.noteShownOnce?.(what, value).catch((error: unknown) => {
    if (!unheard(error)) return;
    const stop = atNextConnection(() => {
      stop();
      noteShownOnce(what, value);
    });
  });
}
