import type { WebContents } from 'electron';

import type {
  DesktopBrowserPageDialog,
  DesktopBrowserPageList,
  DesktopRemoteBrowserStreamFrame,
} from '../../shared/contract';
import type { DesktopRemoteBrowserFocusedField } from '../../shared/contract-browser';
import type { PictureView } from './remote-stream';
import type { SessionTabStrip } from './tabs-close-result';

/** What a frame reports besides the page itself. */
export interface FrameFacts {
  tabs?: SessionTabStrip;
  dialog?(guest: WebContents): DesktopBrowserPageDialog | undefined;
  list?(guest: WebContents, viewport: PictureView['viewport']): DesktopBrowserPageList | undefined;
}

/** Everything a frame reports besides pixels; a change pushes a frame. */
function pageSignature(
  facts: FrameFacts,
  guest: WebContents,
  documentId: string,
  sessionId: string,
  view: PictureView
): string {
  const history = guest.navigationHistory;
  return [
    JSON.stringify(facts.tabs?.list(sessionId) ?? []),
    documentId,
    guest.getURL(),
    guest.getTitle(),
    guest.isLoadingMainFrame(),
    history.canGoBack(),
    history.canGoForward(),
    facts.dialog?.(guest)?.id ?? '',
    JSON.stringify(facts.list?.(guest, view.viewport) ?? ''),
    guest.getZoomFactor(),
  ].join('\u0000');
}

/** What a client is told besides pixels: the page's facts and the picture
 *  described — a resize that retires the picture is news too. */
export function frameSignature(
  facts: FrameFacts,
  sessionId: string,
  guest: WebContents,
  documentId: string,
  view: PictureView,
  field: DesktopRemoteBrowserFocusedField
): string {
  const picture = [view.size.width, view.size.height, view.viewport.width, view.viewport.height].join('x');
  const focus = `${field.id}:${field.secret}:${field.pending === true}`;
  return `${pageSignature(facts, guest, documentId, sessionId, view)}\u0000${picture}\u0000${focus}`;
}

/** A page's document facts, and the picture `view` describes (0×0 for none)
 *  with `image` when one goes out with it. */
export function buildFrame(
  facts: FrameFacts,
  sessionId: string,
  seq: number,
  guest: WebContents,
  documentId: string,
  view: PictureView,
  image: DesktopRemoteBrowserStreamFrame['image'],
  field: DesktopRemoteBrowserFocusedField
): DesktopRemoteBrowserStreamFrame {
  const history = guest.navigationHistory;
  const dialog = facts.dialog?.(guest);
  const list = facts.list?.(guest, view.viewport);
  return {
    sessionId,
    seq,
    frameId: `rbf_${seq.toString(36)}`,
    documentId,
    url: guest.getURL() || 'about:blank',
    title: guest.getTitle(),
    loading: guest.isLoadingMainFrame(),
    canGoBack: history.canGoBack(),
    canGoForward: history.canGoForward(),
    width: view.size.width,
    height: view.size.height,
    viewportWidth: view.viewport.width,
    viewportHeight: view.viewport.height,
    ...(facts.tabs ? { tabs: facts.tabs.list(sessionId) } : {}),
    ...(dialog ? { dialog } : {}),
    ...(list ? { list } : {}),
    focusedField: field,
    ...(image ? { image } : {}),
  };
}
