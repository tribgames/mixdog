/** A page handed to the user, as the page view that shows it can finish it. */
export interface BrowserTakeoverRequest {
  /** The approval's id. */
  id: string;
  /** The session whose browser holds the page. */
  owner: string;
  /** The conversation that shows its card, which answers it. */
  viewer: string;
  /** The site's icon as a data URL, or ''. */
  favicon: string;
  /** Another step than a sign-in: the PC mirrors no state of its page. */
  step?: boolean;
  /** It ends in a value typed on its card, so done with the page leads back there. */
  value?: boolean;
  /** The agent is still being stopped: nothing can be finished yet. */
  stopping: boolean;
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
  request: Omit<BrowserTakeoverRequest, 'owner'> | null = null
): () => void {
  // The agent may write a page id as `P4`; the frame says `p4`.
  const hold = { tab: tab.toLowerCase(), request: request && { ...request, owner: sessionId } };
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

/** The request the page a frame shows was handed over for, as conversation `viewer`, beside which the page stands, has
 *  its card; or null. A named tab the session no longer lists (`tabs`) was opened again under another id: the shown page
 *  stands for it. */
export function browserTakeoverRequest(
  sessionId: string,
  documentId: string,
  viewer: string,
  tabs: readonly { id: string }[] = []
): BrowserTakeoverRequest | null {
  if (!documentId) return null;
  const shown = documentId.split(':')[0];
  for (const { tab, request } of holds.get(sessionId) ?? []) {
    if (request?.viewer !== viewer) continue;
    if (!tab || tab === shown || (tabs.length > 0 && !tabs.some(({ id }) => id === tab))) return request;
  }
  return null;
}

/** The session whose page waits on the user with its card in conversation `viewer`, takeover `except` aside; '' for none. */
export function browserTakeoverOwner(viewer: string, except = ''): string {
  for (const [owner, set] of holds) {
    for (const { request } of set) if (request?.viewer === viewer && request.id !== except) return owner;
  }
  return '';
}

/** The conversations whose closed browser came up for a page handed to the user, each with the session whose page it is,
 *  until that browser is hidden. */
const raised = new Map<string, string>();

/** The browser of conversation `viewer` comes up for the page `owner` hands over. One `open` before is the user's, unless
 *  a takeover had brought it. */
export function raiseTakeoverBrowser(viewer: string, owner: string, open: boolean): void {
  if (!open || raised.has(viewer)) raised.set(viewer, owner);
}

/** The browser of conversation `viewer` is hidden. */
export function lowerTakeoverBrowser(viewer: string): void {
  raised.delete(viewer);
}

/** `here`: by the user's press on this device; else the browser came up only for a page that no longer waits. */
type ReturnListener = (viewer: string, here: boolean) => void;
const returnListeners = new Set<ReturnListener>();

/** Conversation `viewer` may come back from under its browser. */
export function returnFromBrowser(viewer: string, here: boolean): void {
  for (const listener of [...returnListeners]) listener(viewer, here);
}

/** Calls `listener` at each `returnFromBrowser`; returns the unsubscribe. */
export function onBrowserReturn(listener: ReturnListener): () => void {
  returnListeners.add(listener);
  return () => {
    returnListeners.delete(listener);
  };
}

/** Takeover `id` ended. The browser stays for another page that waits in the same conversation, or that it came up for
 *  ahead of that page's card. */
export function endBrowserTakeover(
  { id, owner, viewer }: Pick<BrowserTakeoverRequest, 'id' | 'owner' | 'viewer'>,
  here: boolean
): void {
  const next = browserTakeoverOwner(viewer, id);
  const raisedFor = raised.get(viewer);
  if (next) {
    if (raisedFor === owner) raised.set(viewer, next);
    return;
  }
  if (raisedFor && raisedFor !== owner) return;
  raised.delete(viewer);
  if (here || raisedFor) returnFromBrowser(viewer, here);
}

const finishing = new Map<string, Promise<boolean>>();

/** Answers `request` "done", once: a press while an answer is on its way shares
 *  it. False: not taken; the conversation reads its state again, which drops a
 *  request that ended elsewhere and keeps one that still waits. */
export function finishBrowserTakeover(request: BrowserTakeoverRequest): Promise<boolean> {
  const { id, viewer } = request;
  const running = finishing.get(id);
  if (running) return running;
  const answer = async (): Promise<boolean> => {
    const api = window.mixdogDesktop;
    const taken = await api.resolveToolApprovalForSession(viewer, id, { approved: true, response: 'done' });
    if (taken === true) {
      endBrowserTakeover(request, true);
      return true;
    }
    void Promise.resolve(api.resyncSessionState?.(viewer, { fresh: true })).catch(() => false);
    return false;
  };
  const pending = answer().finally(() => finishing.delete(id));
  finishing.set(id, pending);
  return pending;
}
