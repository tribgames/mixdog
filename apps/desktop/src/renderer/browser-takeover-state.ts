import { useEffect, useState } from 'react';
import { type DesktopLoginTakeover, LOGIN_TAKEOVER_STATE_KEY } from '../shared/contract-browser';
import { asRecord } from './text-format';

function takeoverOf(value: unknown, sessionId: string, id: string): DesktopLoginTakeover | null {
  const held = asRecord(asRecord(value)?.[sessionId]);
  return held?.id === id ? (held as unknown as DesktopLoginTakeover) : null;
}

/** Where the page of sign-in takeover `id` stands, as the PC whose browser holds it says: from the state it mirrors to
 *  every client and, on that PC, from the browser itself (told before the mirror comes round, so it wins from then on). */
export function useLoginTakeover(sessionId: string, id: string, waiting: boolean): DesktopLoginTakeover | null {
  const [state, setState] = useState<DesktopLoginTakeover | null>(null);
  useEffect(() => {
    if (!waiting || !sessionId || !id) return;
    const api = window.mixdogDesktop;
    let live = true;
    let told = false;
    // A mirrored change is newer than a whole read that was already on its way.
    let changes = 0;
    const read = async () => {
      const before = changes;
      const held = await api?.sections?.snapshot().catch(() => null);
      if (!live || told || !held || changes !== before) return;
      const entry = held.entries.find((item) => item.section === 'hostState' && item.key === LOGIN_TAKEOVER_STATE_KEY);
      setState(takeoverOf(entry?.value, sessionId, id));
    };
    const stopBrowser = api?.onBrowserTakeoverState?.((next) => {
      if (next.sessionId !== sessionId || next.id !== id) return;
      told = true;
      setState(next);
    });
    const stopMirror = api?.sections?.subscribe((push) => {
      if (told) return;
      if (push.kind === 'replace' && push.stage === 'commit') void read();
      if (push.kind !== 'sections') return;
      const change = push.changes.find((item) => item.section === 'hostState' && item.key === LOGIN_TAKEOVER_STATE_KEY);
      if (!change) return;
      changes += 1;
      setState(takeoverOf(change.entry?.value, sessionId, id));
    });
    void read();
    return () => {
      live = false;
      stopBrowser?.();
      stopMirror?.();
    };
  }, [sessionId, id, waiting]);
  return state?.id === id ? state : null;
}
