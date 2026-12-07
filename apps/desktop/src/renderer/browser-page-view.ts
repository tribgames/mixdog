import { BROWSER_TAB_GONE_MESSAGE } from '../shared/browser-page-control';
import { revealBrowserPane } from './browser-page-request';
import { clearBorrowedBrowserTab, showBorrowedBrowserTab } from './browser-pane-borrowed-tab';

type BrowserPageViewResult =
  | { status: 'shown' }
  | { status: 'gone'; message: string }
  | { status: 'failed'; message: string };

/** A `select-tab` page id (`p14`), normalized from case-insensitive `P14`; null for tab names or `v1` refs. */
function canonicalPageId(tabId: string): string | null {
  const trimmed = tabId.trim();
  return /^p\d+$/i.test(trimmed) ? trimmed.toLowerCase() : null;
}

const failed = (reason: string): BrowserPageViewResult => ({ status: 'failed', message: reason });

/** `viewer`: the conversation whose panel opens; `owner`: the session that
 *  owns the page (another one's shows as a borrowed tab under `ownerName`). */
export async function showBrowserPage(page: {
  viewer: string;
  owner: string;
  ownerName: string;
  tabId: string;
}): Promise<BrowserPageViewResult> {
  const { viewer, owner, ownerName, tabId } = page;
  if (!owner) {
    return failed('session id is invalid.');
  }
  const pageId = canonicalPageId(tabId);
  if (!pageId) {
    return failed(`remote browser tab id is invalid: "${tabId.trim()}".`);
  }
  const api = window.mixdogDesktop;
  try {
    if (api?.browserPageControl) {
      await api.browserPageControl(owner, {
        type: 'select-tab',
        tabId: pageId,
        follow: 'view',
        documentId: `${pageId}:0`,
      });
    } else if (api?.remoteBrowserSessionTabs === true && api.remoteBrowserControl) {
      await api.remoteBrowserControl(owner, { type: 'select-tab', tabId: pageId });
    } else {
      return failed(
        api?.remoteBrowserControl ? 'Browser tabs are unavailable on this connection.' : 'Browser tabs are unavailable.'
      );
    }
  } catch (error) {
    // The host's IPC wraps the message, so the missing-tab answer is matched inside it.
    const message = error instanceof Error ? error.message : String(error);
    return message.includes(BROWSER_TAB_GONE_MESSAGE) ? { status: 'gone', message } : { status: 'failed', message };
  }
  if (owner !== viewer) showBorrowedBrowserTab(viewer, { ownerSessionId: owner, ownerName, tabId: pageId });
  else clearBorrowedBrowserTab(viewer);
  revealBrowserPane(viewer, { showsTab: true });
  return { status: 'shown' };
}
