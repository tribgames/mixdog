import { useSyncExternalStore } from 'react';
import type { DesktopApi } from '../shared/contract';
import { isReplyStyle, type ReplyStyle } from '../shared/reply-style';
import { isRemoteLinkAway, subscribeRemoteLink } from './remote-connection-state';

/** The choice heard last, so a conversation is drawn as chosen before the core has answered. */
const HEARD_KEY = 'mixdog.desktop.reply-style-heard.v1';

type Bridge = Partial<Pick<DesktopApi, 'readReplyStyle' | 'writeReplyStyle' | 'subscribeSettingsChanged'>>;
const bridge = (): Bridge | undefined => (window as { mixdogDesktop?: Bridge }).mixdogDesktop;

function heardLast(): ReplyStyle {
  try {
    const heard = window.localStorage.getItem(HEARD_KEY);
    return isReplyStyle(heard) ? heard : 'concise';
  } catch {
    return 'concise';
  }
}

let style: ReplyStyle | undefined;
/** What the core is known to hold, whatever is shown while a choice is being saved. */
let kept: ReplyStyle | undefined;
let read = 0;
let source: { api: Bridge | undefined; release: () => void } | undefined;
const listeners = new Set<() => void>();

export const getReplyStyle = (): ReplyStyle => {
  style ??= heardLast();
  return style;
};

function hear(next: ReplyStyle): void {
  try {
    window.localStorage.setItem(HEARD_KEY, next);
  } catch {
    // Not kept, the next start draws the default until the core answers.
  }
  if (getReplyStyle() === next) return;
  style = next;
  for (const listener of [...listeners]) listener();
}

function refresh(): void {
  read += 1;
  const mine = read;
  source?.api?.readReplyStyle?.().then(
    (next) => {
      if (!isReplyStyle(next)) return;
      kept = next;
      if (mine === read) hear(next);
    },
    () => undefined
  );
}

function listen(): void {
  const api = bridge();
  if (source?.api === api && source) return;
  source?.release();
  const unsubscribe = api?.subscribeSettingsChanged?.(({ scope }) => {
    if (scope === 'desktop') refresh();
  });
  // A change made while the phone was away was told to no one here.
  const unlink = subscribeRemoteLink(() => {
    if (!isRemoteLinkAway()) refresh();
  });
  source = {
    api,
    release: () => {
      unsubscribe?.();
      unlink();
    },
  };
  refresh();
}

function subscribe(listener: () => void): () => void {
  listeners.add(listener);
  listen();
  return () => {
    listeners.delete(listener);
  };
}

export const useReplyStyle = (): ReplyStyle => useSyncExternalStore(subscribe, getReplyStyle, getReplyStyle);

export const replyStyleWritable = (): boolean => typeof bridge()?.writeReplyStyle === 'function';

/** Shown at once, and as the core stored it once it has; refused, the choice the core holds stands again. */
export async function saveReplyStyle(next: ReplyStyle): Promise<void> {
  const api = bridge();
  if (!api?.writeReplyStyle) throw new Error('The reply style cannot be saved here.');
  kept ??= getReplyStyle();
  read += 1;
  const mine = read;
  hear(next);
  try {
    const stored = await api.writeReplyStyle(next);
    kept = stored;
    if (mine === read) hear(stored);
  } catch (error) {
    if (mine === read) hear(kept);
    throw error;
  }
}
