// The sessions the user is reading in windows beside this one. A conversation in a window of its own is read there: the
// main window marks none of it unread while it is. Each such window says what it paints while it has the focus.
import { useEffect } from 'react';
import { sessionSurfaceEngaged } from '../app-unread-sessions';

const CHANNEL = 'mixdog.engaged-sessions';

type Message = { ask: true } | { window: string; sessionIds: readonly string[] };

const elsewhere = new Map<string, readonly string[]>();

function openChannel(): BroadcastChannel | null {
  const Channel = globalThis.window?.BroadcastChannel;
  return Channel ? new Channel(CHANNEL) : null;
}

/** One window has the focus at a time: with it here, what another last said is over. */
export function engagedElsewhere(sessionId: string): boolean {
  if (sessionSurfaceEngaged()) return false;
  for (const ids of elsewhere.values()) if (ids.includes(sessionId)) return true;
  return false;
}

export function followEngagedWindows(): () => void {
  const channel = openChannel();
  if (!channel) return () => undefined;
  channel.onmessage = ({ data }: MessageEvent<Message>) => {
    if ('ask' in data) return;
    if (data.sessionIds.length) elsewhere.set(data.window, data.sessionIds);
    else elsewhere.delete(data.window);
  };
  channel.postMessage({ ask: true } satisfies Message);
  return () => {
    channel.close();
    elsewhere.clear();
  };
}

/** This separate window paints `sessionId`. */
export function useEngagedSession(sessionId: string): void {
  useEffect(() => {
    const channel = openChannel();
    if (!channel) return undefined;
    const id = globalThis.crypto.randomUUID();
    const say = (sessionIds: readonly string[]) => channel.postMessage({ window: id, sessionIds } satisfies Message);
    const tell = () => say(sessionSurfaceEngaged() ? [sessionId] : []);
    const leave = () => say([]);
    channel.onmessage = ({ data }: MessageEvent<Message>) => {
      if ('ask' in data) tell();
    };
    tell();
    window.addEventListener('focus', tell);
    window.addEventListener('blur', tell);
    window.addEventListener('pagehide', leave);
    document.addEventListener('visibilitychange', tell);
    return () => {
      window.removeEventListener('focus', tell);
      window.removeEventListener('blur', tell);
      window.removeEventListener('pagehide', leave);
      document.removeEventListener('visibilitychange', tell);
      leave();
      channel.close();
    };
  }, [sessionId]);
}
