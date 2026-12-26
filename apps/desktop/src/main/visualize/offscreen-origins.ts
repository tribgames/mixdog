// Electron never frees a session (electron/electron#28566): one shared session, one never-reused `<id>.localhost` origin per page.
import { randomBytes } from 'node:crypto';
import type { Session } from 'electron';

/** Answers one request to an open origin (`url` is the request's own); `signal` aborts once nothing waits for it. */
export type OriginServer = (url: URL, request: Request, signal: AbortSignal) => Promise<Response> | Response;

export interface OffscreenOrigin {
  /** `http://<id>.localhost`, never handed out again. */
  origin: string;
  /** Stops serving the origin and drops what its page stored. */
  release(): Promise<void>;
}

export interface OffscreenOrigins {
  open(serve: OriginServer): OffscreenOrigin;
}

const ORIGIN_HOST = /^[\da-f]{32}\.localhost$/;

/** Whether `url` is at an origin of this module's kind (any page's). */
export function isOffscreenOriginUrl(url: string): boolean {
  try {
    return ORIGIN_HOST.test(new URL(url).host);
  } catch {
    return false;
  }
}

/** Takes over `session`'s `http` scheme: an open origin's requests go to its
 *  server, a released or unknown one of ours is not found, and any other
 *  `http` request goes to `other`. One `signalOf` knows no signal of is
 *  nobody's any more, and fails. */
export function offscreenOrigins(
  session: Session,
  signalOf: (request: Request) => AbortSignal | undefined,
  other: (request: Request, signal: AbortSignal) => Promise<Response> | Response
): OffscreenOrigins {
  const servers = new Map<string, OriginServer>();
  session.protocol.handle('http', (request) => {
    const url = new URL(request.url);
    const serve = servers.get(url.host);
    if (!serve && ORIGIN_HOST.test(url.host)) return new Response(null, { status: 404 });
    const signal = signalOf(request);
    if (!signal) return Response.error();
    return serve ? serve(url, request, signal) : other(request, signal);
  });
  return {
    open(serve) {
      const host = `${randomBytes(16).toString('hex')}.localhost`;
      servers.set(host, serve);
      const origin = `http://${host}`;
      return {
        origin,
        async release() {
          servers.delete(host);
          // The origin is never used again: this only frees its memory.
          await session.clearData({ origins: [origin] });
        },
      };
    },
  };
}
