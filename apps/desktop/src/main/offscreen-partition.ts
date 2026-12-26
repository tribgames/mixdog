import type { OnCompletedListenerDetails, OnErrorOccurredListenerDetails, Session, WebContents } from 'electron';

import { type OffscreenOrigins, offscreenOrigins } from './visualize/offscreen-origins';

/** One non-persistent partition shared by off-screen visualize renders and file snapshots. */
export const OFFSCREEN_PARTITION = 'mixdog-offscreen';
/** Dedicated non-persistent partition for proxied off-screen HTTP fetches, isolated from
 *  `session.defaultSession` and separate from `OFFSCREEN_PARTITION`'s per-window request filter. */
export const OFFSCREEN_FETCH_PARTITION = 'mixdog-offscreen-fetch';


/** What a frame from another origin runs under: everything but its origin. */
const FOREIGN_FRAME_POLICY = 'sandbox allow-scripts allow-forms allow-modals allow-pointer-lock allow-presentation';

export interface OffscreenRenderHooks {
  origin: string;
  admit(details: { id: number; url: string }): boolean;
  settled?(details: OnCompletedListenerDetails | OnErrorOccurredListenerDetails): void;
}

export interface SharedOffscreenPartition {
  session: Session;
  origins: OffscreenOrigins;
  register(webContentsId: number, hooks: OffscreenRenderHooks): () => void;
  fetch(input: string | Request, init?: RequestInit & { bypassCustomProtocolHandlers?: boolean }): Promise<Response>;
}

/** An admitted request still under way. */
interface Asked {
  render: OffscreenRenderHooks;
  address: string;
  /** The `http` handler has it. */
  handed: boolean;
  /** Aborted once its page has let go of it, or the render has ended. */
  over: AbortController;
}

/** `url` as both the request filter and the `http` handler name it. */
const addressOf = (url: string): string => {
  const address = new URL(url);
  address.hash = '';
  return address.href;
};

/** Rejects once the page of an off-screen window is gone, with its renderer or its window: what was asked of it is never
 *  answered then. The page itself has no say in the window's close, nor so in the app's quit. */
export function offscreenPageGone(contents: WebContents): Promise<never> {
  contents.on('will-prevent-unload', (event) => event.preventDefault());
  const gone = new Promise<never>((_resolve, reject) => {
    contents.on('render-process-gone', (_event, { reason }) =>
      reject(new Error(`the page's renderer ended (${reason})`))
    );
    contents.on('destroyed', () => reject(new Error("the page's window was closed")));
  });
  gone.catch(() => {});
  return gone;
}

const without = <T>(headers: Record<string, T>, name: string): Record<string, T> =>
  Object.fromEntries(Object.entries(headers).filter(([key]) => key.toLowerCase() !== name));

/** `response`, its request aborted once its reader cancels: Electron leaves a cancelled body's request paused, and six
 *  of those take every connection Chromium opens to one host. */
function releasedOnCancel(
  response: Response,
  source: NonNullable<Response['body']>,
  upstream: AbortController
): Response {
  const reader = source.getReader();
  const body = new ReadableStream<Uint8Array>({
    async pull(controller) {
      const { done, value } = await reader.read();
      if (done) controller.close();
      else controller.enqueue(value);
    },
    cancel: () => upstream.abort(),
  });
  return new Response(body, { status: response.status, statusText: response.statusText, headers: response.headers });
}

let sharedPartition: SharedOffscreenPartition | null = null;

/** Lazily creates and returns the single non-persistent off-screen partition. */
export function getSharedOffscreenPartition(
  electronSession: typeof import('electron').session,
  _electronNet?: typeof import('electron').net
): SharedOffscreenPartition {
  if (sharedPartition) return sharedPartition;
  const shared = electronSession.fromPartition(OFFSCREEN_PARTITION, { cache: false });
  const fetchSession = electronSession.fromPartition(OFFSCREEN_FETCH_PARTITION, { cache: false });
  const renders = new Map<number, OffscreenRenderHooks>();
  /** By request id, the longest under way first. */
  const asked = new Map<number, Asked>();
  const letGo = (id: number): void => {
    asked.get(id)?.over.abort();
    asked.delete(id);
  };
  const renderOf = (webContentsId: number | undefined) =>
    webContentsId === undefined ? undefined : renders.get(webContentsId);

  shared.webRequest.onBeforeRequest({ urls: ['<all_urls>'] }, (details, callback) => {
    const render = renderOf(details.webContentsId);
    const admitted = render?.admit(details) === true;
    // A redirect asks again under the same id.
    letGo(details.id);
    if (admitted) {
      asked.set(details.id, { render, address: addressOf(details.url), handed: false, over: new AbortController() });
    }
    callback({ cancel: !admitted });
  });
  shared.webRequest.onBeforeSendHeaders?.({ urls: ['<all_urls>'] }, (details, callback) => {
    callback({ requestHeaders: without(details.requestHeaders, 'cookie') });
  });
  shared.webRequest.onHeadersReceived?.({ urls: ['<all_urls>'] }, (details, callback) => {
    const responseHeaders = without(details.responseHeaders ?? {}, 'set-cookie');
    const own = renderOf(details.webContentsId)?.origin;
    if (details.resourceType === 'subFrame' && (own === undefined || new URL(details.url).origin !== own)) {
      const policy = Object.keys(responseHeaders).find((key) => key.toLowerCase() === 'content-security-policy');
      responseHeaders[policy ?? 'Content-Security-Policy'] = [
        ...(policy ? responseHeaders[policy] : []),
        FOREIGN_FRAME_POLICY,
      ];
    }
    callback({ responseHeaders });
  });
  const settled = (details: OnCompletedListenerDetails | OnErrorOccurredListenerDetails) => {
    letGo(details.id);
    renderOf(details.webContentsId)?.settled?.(details);
  };
  shared.webRequest.onCompleted?.({ urls: ['<all_urls>'] }, settled);
  shared.webRequest.onErrorOccurred?.({ urls: ['<all_urls>'] }, settled);
  shared.setPermissionRequestHandler((_contents, _permission, callback) => callback(false));
  shared.setPermissionCheckHandler(() => false);

  fetchSession.webRequest?.onBeforeSendHeaders?.({ urls: ['<all_urls>'] }, (details, callback) => {
    callback({ requestHeaders: without(details.requestHeaders, 'cookie') });
  });
  fetchSession.webRequest?.onHeadersReceived?.({ urls: ['<all_urls>'] }, (details, callback) => {
    callback({ responseHeaders: without(details.responseHeaders ?? {}, 'set-cookie') });
  });
  fetchSession.setPermissionRequestHandler((_contents, _permission, callback) => callback(false));
  fetchSession.setPermissionCheckHandler(() => false);

  const fetchUncached: SharedOffscreenPartition['fetch'] = async (input, init) => {
    const upstream = new AbortController();
    const response = await fetchSession.fetch(input, {
      ...init,
      cache: 'no-store',
      credentials: 'omit',
      bypassCustomProtocolHandlers: true,
      signal: init?.signal ? AbortSignal.any([init.signal, upstream.signal]) : upstream.signal,
    });
    return response.body ? releasedOnCancel(response, response.body, upstream) : response;
  };

  /** The signal of the admitted request the handler is handed; undefined once its page has let go of it. A `Request`
   *  names neither window nor id, but requests are handed over in the order they were admitted in. */
  const askedSignal = (request: Request): AbortSignal | undefined => {
    const address = addressOf(request.url);
    const next = [...asked.values()].find((one) => !one.handed && one.address === address);
    if (next) next.handed = true;
    return next?.over.signal;
  };

  const origins = offscreenOrigins(shared, askedSignal, (request, signal) => fetchUncached(request, { signal }));

  sharedPartition = {
    session: shared,
    origins,
    register(webContentsId, hooks) {
      renders.set(webContentsId, hooks);
      return () => {
        if (renders.get(webContentsId) === hooks) renders.delete(webContentsId);
        for (const [id, { render }] of asked) if (render === hooks) letGo(id);
      };
    },
    fetch: fetchUncached,
  };
  return sharedPartition;
}
