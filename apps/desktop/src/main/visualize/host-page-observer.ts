import type { WebContents, WebFrameMain } from 'electron';

import { OUTSIDE_NETWORK_URL_PATTERNS } from '../../shared/visualize-network-policy';
import type { RequesterFrame, VisualizeService } from './service';

type PageProblemSink = Pick<
  VisualizeService,
  'reportConsole' | 'guardNavigation' | 'guardRequest' | 'reportAssetFailure' | 'reportNavigation' | 'reportLoadFailure'
>;

type RequestDetails = {
  webContentsId?: number;
  frame?: WebFrameMain | null;
  referrer: string;
};

const isAsset = (type: string) => type !== 'mainFrame' && type !== 'subFrame';
// An aborted request is a navigation or removed element; ERR_CACHE_MISS fires
// before Chromium's network fetch for Cache-Control: no-store assets (e.g. fonts
// from the local page server), whose real outcome arrives onCompleted / later error.
export const IGNORED_REQUEST_ERRORS: ReadonlySet<string> = new Set(['net::ERR_ABORTED', 'net::ERR_CACHE_MISS']);

/** The URLs of a frame and its ancestors, nearest first. */
function frameChain(start: WebFrameMain | null | undefined): RequesterFrame[] {
  const chain: RequesterFrame[] = [];
  try {
    for (let frame = start; frame && !frame.isDestroyed(); frame = frame.parent) {
      chain.push({ url: frame.url, id: frame.frameTreeNodeId });
    }
  } catch {
    // A frame going away mid-request: judge by what was read.
  }
  return chain;
}

/** The session is shared by every webContents using it (and a window opened
 *  later is a new one), so a request is judged by its requesting frame's URL
 *  and that frame's ancestors (and the referrer); a frame that is no lease
 *  page yields no blocking lease. */
function requesterOrigins(details: RequestDetails): RequesterFrame[] {
  const chain = frameChain(details.frame);
  if (details.referrer) chain.push(details.referrer);
  return chain;
}

function watchConsole(contents: WebContents, service: Pick<PageProblemSink, 'reportConsole'>): void {
  contents.on('console-message', (event) => {
    const frame = event.frame;
    service.reportConsole({
      level: event.level,
      message: event.message,
      sourceId: event.sourceId,
      lineNumber: event.lineNumber,
      frameUrl: frame && !frame.isDestroyed() ? frame.url : '',
    });
  });
}

/** A pane frame may not navigate itself away from its lease (a link, a
 *  `location` assignment, a `blob:`/`data:` URL): that would hand the page
 *  an origin the request guard no longer recognizes by URL. Navigations the
 *  app starts itself (it points the iframe) are initiated by the main frame. */
function guardNavigations(contents: WebContents, service: Pick<PageProblemSink, 'guardNavigation'>): void {
  contents.on('will-frame-navigate', (event) => {
    if (event.isMainFrame || !event.frame) return;
    const appInitiated = event.initiator ? event.initiator.parent === null : false;
    if (service.guardNavigation(frameChain(event.frame), event.url, appInitiated)) event.preventDefault();
  });
}

/** Chromium logs a failed subresource load to the devtools console only, never
 *  to `console-message`, so failures are read from the network layer. */
export function watchPageRequests(
  requests: Pick<WebContents['session']['webRequest'], 'onBeforeRequest' | 'onCompleted' | 'onErrorOccurred'>,
  service: Pick<PageProblemSink, 'guardRequest' | 'reportAssetFailure'>
): void {
  requests.onBeforeRequest({ urls: OUTSIDE_NETWORK_URL_PATTERNS }, (details, callback) => {
    // A request naming no window or frame belongs to no Visualize page (workers cannot run there) and passes untouched.
    callback({
      cancel: service.guardRequest(requesterOrigins(details), { url: details.url, resourceType: details.resourceType }),
    });
  });
  requests.onCompleted({ urls: ['http://*/*', 'https://*/*'] }, (details) => {
    if (details.statusCode >= 400 && isAsset(details.resourceType)) {
      service.reportAssetFailure(details.url, `${details.statusCode}`, requesterOrigins(details));
    }
  });
  requests.onErrorOccurred({ urls: ['http://*/*', 'https://*/*'] }, (details) => {
    if (isAsset(details.resourceType) && !IGNORED_REQUEST_ERRORS.has(details.error)) {
      service.reportAssetFailure(details.url, details.error, requesterOrigins(details));
    }
  });
}

/** Whether the frame identified by `(processId, routingId)` is nested inside a
 *  pane frame rather than being a direct child pane frame of `contents.mainFrame`. */
function isNestedPaneChild(contents: WebContents, processId?: number, routingId?: number): boolean {
  if (typeof processId !== 'number' || typeof routingId !== 'number') return false;
  const main = contents.mainFrame;
  if (!main?.framesInSubtree) return false;
  const target = main.framesInSubtree.find(
    (frame) => !frame.isDestroyed() && frame.processId === processId && frame.routingId === routingId
  );
  return Boolean(target?.parent && target.parent !== main);
}

function watchLoads(contents: WebContents, service: Pick<PageProblemSink, 'reportNavigation' | 'reportLoadFailure'>) {
  contents.on(
    'did-frame-navigate',
    (_event, url, httpResponseCode, _statusText, isMainFrame, frameProcessId, frameRoutingId) => {
      if (isMainFrame) return;
      const childFrame = isNestedPaneChild(contents, frameProcessId, frameRoutingId);
      if (childFrame) service.reportNavigation(url, httpResponseCode, { childFrame: true });
      else service.reportNavigation(url, httpResponseCode);
    }
  );
  contents.on('did-fail-load', (_event, code, description, url, isMainFrame) => {
    // -3 is a navigation that was superseded, not a failure.
    if (!isMainFrame && code !== -3) service.reportLoadFailure(url, description);
  });
}

/** Wires one webContents' console, frame navigations and loads into `service`. Call once per webContents. */
export function watchPageContents(contents: WebContents, service: PageProblemSink): void {
  watchConsole(contents, service);
  guardNavigations(contents, service);
  watchLoads(contents, service);
}

/** Wires `contents`' page problems and its session's requests into `service`. */
export function watchPageProblems(contents: WebContents, service: PageProblemSink): void {
  watchPageContents(contents, service);
  watchPageRequests(contents.session.webRequest, service);
}
