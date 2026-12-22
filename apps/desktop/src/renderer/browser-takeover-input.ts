/** A sign-in handed to the user, as the page view that shows it can finish it. */
export interface BrowserTakeoverRequest {
  /** The approval's id. */
  id: string;
  /** The conversation that shows its card, which answers it. */
  viewer: string;
  /** The site's icon as a data URL, or ''. */
  favicon: string;
}

type Hold = { tab: string; request: BrowserTakeoverRequest | null };

/** Each hold is its own token: the same approval can be mounted twice (the
 *  conversation and a handoff copy), and one unmounting must not end the other. */
const holds = new Map<string, Set<Hold>>();
const listeners = new Set<(sessionId: string) => void>();
const changed = (sessionId: string): void => {
  for (const listener of [...listeners]) listener(sessionId);
};

/** Marks a takeover of `sessionId` pending, on page `tab` (`''`: the handoff
 *  named no page); `request` lets the page's view finish it. The returned
 *  function ends only this hold. */
export function holdBrowserTakeover(
  sessionId: string,
  tab: string,
  request: BrowserTakeoverRequest | null = null
): () => void {
  // The agent may write a page id as `P4`; the frame says `p4`.
  const hold = { tab: tab.toLowerCase(), request };
  let set = holds.get(sessionId);
  if (!set) {
    set = new Set();
    holds.set(sessionId, set);
  }
  set.add(hold);
  changed(sessionId);
  return () => {
    const current = holds.get(sessionId);
    if (!current?.delete(hold)) return;
    if (!current.size) holds.delete(sessionId);
    changed(sessionId);
  };
}

/** Whether a browser takeover of `sessionId` waits on the user (its card,
 *  whose "열기" opens the page, is pending): the phone's view of the session's
 *  page is then a take-over view, fitted to the phone, not a watching one. */
export function browserTakeoverPending(sessionId: string): boolean {
  return Boolean(holds.get(sessionId)?.size);
}

/** Calls `listener` with the session whose takeovers changed; returns the unsubscribe. */
export function onBrowserTakeoverChange(listener: (sessionId: string) => void): () => void {
  listeners.add(listener);
  return () => {
    listeners.delete(listener);
  };
}

/** Whether a takeover waits on the page a frame shows (`documentId` is
 *  `<tab>:<n>`). A hold naming a tab covers only that tab; one naming none
 *  covers the session's page as streamed, whichever tab that is. */
export function browserTakeoverCovers(sessionId: string, documentId: string): boolean {
  const tab = documentId.split(':')[0];
  for (const hold of holds.get(sessionId) ?? []) if (!hold.tab || hold.tab === tab) return true;
  return false;
}

/** The sign-in the page a frame shows was handed over for, or null. A named tab
 *  the session no longer lists (`tabs`) was opened again under another id: the
 *  shown page stands for it. */
export function browserTakeoverRequest(
  sessionId: string,
  documentId: string,
  tabs: readonly { id: string }[] = []
): BrowserTakeoverRequest | null {
  if (!documentId) return null;
  const shown = documentId.split(':')[0];
  for (const { tab, request } of holds.get(sessionId) ?? []) {
    if (!request) continue;
    if (!tab || tab === shown || (tabs.length > 0 && !tabs.some(({ id }) => id === tab))) return request;
  }
  return null;
}

const finishing = new Map<string, Promise<boolean>>();

/** Answers `request` "done", once: a press while an answer is on its way shares
 *  it. False: not taken; the conversation reads its state again, which drops a
 *  request that ended elsewhere and keeps one that still waits. */
export function finishBrowserTakeover({ id, viewer }: BrowserTakeoverRequest): Promise<boolean> {
  const running = finishing.get(id);
  if (running) return running;
  const answer = async (): Promise<boolean> => {
    const api = window.mixdogDesktop;
    const taken = await api.resolveToolApprovalForSession(viewer, id, { approved: true, response: 'done' });
    if (taken === true) return true;
    void Promise.resolve(api.resyncSessionState?.(viewer, { fresh: true })).catch(() => false);
    return false;
  };
  const pending = answer().finally(() => finishing.delete(id));
  finishing.set(id, pending);
  return pending;
}
