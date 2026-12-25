import type { WebContents } from 'electron';

import type { RemoteStream } from './remote-stream';

/** The stream no longer shows the page whose answer it waited for. */
export class PageLeftError extends Error {
  constructor() {
    super('The remote Browser Use view left this page.');
  }
}

/** What streams wait for from their pages. Chromium carries out its own part of a screencast or metrics command at once, but answers it
 *  only when the page is free: not while a navigation waits for its server, a script runs on or a dialog is open. So no page is waited
 *  for longer than it is shown. */
export function createPageAnswers(shows: (sessionId: string, stream: RemoteStream, guest: WebContents) => boolean) {
  const waits = new WeakMap<RemoteStream, Set<{ guest: WebContents; leave(): void }>>();
  const owed = new WeakMap<WebContents, number>();

  function track(guest: WebContents, answer: Promise<unknown>): void {
    owed.set(guest, (owed.get(guest) ?? 0) + 1);
    const answered = (): void => void owed.set(guest, (owed.get(guest) ?? 1) - 1);
    answer.then(answered, answered);
  }

  return {
    /** Sent to a page; nobody waits for the answer. */
    send: track,
    /** The page has not answered what it was last sent. */
    owes: (guest: WebContents): boolean => (owed.get(guest) ?? 0) > 0,
    /** The page's answer; rejects with `PageLeftError` once the stream shows another page. */
    until<T>(sessionId: string, stream: RemoteStream, guest: WebContents, answer: Promise<T>): Promise<T> {
      track(guest, answer);
      return new Promise<T>((resolve, reject) => {
        if (!shows(sessionId, stream, guest)) {
          reject(new PageLeftError());
          return;
        }
        const open = waits.get(stream) ?? new Set();
        waits.set(stream, open);
        const wait = { guest, leave: () => reject(new PageLeftError()) };
        open.add(wait);
        answer.then(resolve, reject).finally(() => open.delete(wait));
      });
    },
    /** End the waits for pages the stream does not show any more; whether there were any. */
    leave(sessionId: string, stream: RemoteStream): boolean {
      const open = waits.get(stream);
      const left = [...(open ?? [])].filter(({ guest }) => !shows(sessionId, stream, guest));
      for (const wait of left) {
        open?.delete(wait);
        wait.leave();
      }
      return left.length > 0;
    },
  };
}

export type PageAnswers = ReturnType<typeof createPageAnswers>;
