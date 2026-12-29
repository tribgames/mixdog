import { FILE_DOWNLOAD_MEDIA_VARIANT, type FileDownloadTransfer } from '../shared/file-downloads';
import { MEDIA_SCHEME } from '../shared/remote-media-crypto';
import type { HeldMediaKey } from './remote-held-media';

const KEY_MESSAGE = 'mixdog:media-key';
const KEY_REVOKE_MESSAGE = 'mixdog:media-key-revoke';
const KEY_REQUEST_MESSAGE = 'mixdog:media-key-request';
/** Worker-only download route (public/sw-media.js). The relay never serves
 *  it, so a navigation the worker did not take can never come back as
 *  ciphertext handed to the browser's downloader. */
const DOWNLOAD_PATH = '/__mixdog-download__/';
const LEASE_ASSET_ID = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/;
const VERSION = /^[A-Za-z0-9_-]{43}$/;

/** The URL a host's asset is served at on the lane ({@link remoteMediaLaneUrl}), or ''. */
export type LaneUrl = (assetId: string, variant?: string, version?: string) => string;

/** Where the current session's lane reaches its host. */
export interface MediaLaneRoute {
  /** The relay origin the page talks to; the worker only reaches its own. */
  base: string;
  /** The pairing credential the relay authorizes media requests with. */
  token: () => string;
}

// Keys of live sessions, kept so a restarted worker can ask for them again.
const sessionKeys = new Map<string, { key: CryptoKey; held?: HeldMediaKey }>();
// The live sessions whose lane served a file.
const answering = new Set<string>();
let listening = false;
// The session the newest key belongs to: downloads are leased on it.
let laneSession: { sid: string; route: MediaLaneRoute } | null = null;

function controller(): ServiceWorker | null {
  return typeof navigator === 'undefined' ? null : (navigator.serviceWorker?.controller ?? null);
}

function listenForKeyRequests(): void {
  if (listening || typeof navigator === 'undefined' || !navigator.serviceWorker) return;
  listening = true;
  navigator.serviceWorker.addEventListener('message', (event: MessageEvent) => {
    const data = event.data as { type?: unknown; sid?: unknown } | null;
    if (data?.type !== KEY_REQUEST_MESSAGE || typeof data.sid !== 'string') return;
    postKeys(data.sid);
  });
}

function postKeys(sid: string): void {
  const keys = sessionKeys.get(sid);
  if (keys) controller()?.postMessage({ type: KEY_MESSAGE, sid, ...keys });
}

/** Makes `key` available to the service worker for URLs labelled `sid`.
 *  `route` enables download URLs (fileDownloadLaneUrl) for this session. */
export function publishMediaKey(sid: string, key: CryptoKey, route?: MediaLaneRoute): void {
  sessionKeys.set(sid, { key });
  laneSession = route ? { sid, route } : null;
  listenForKeyRequests();
  postKeys(sid);
}

/** Lets the worker keep the files of the live session `sid` on this phone, sealed with `held`. */
export function publishHeldKey(sid: string, held: HeldMediaKey): void {
  const keys = sessionKeys.get(sid);
  if (!keys) return;
  keys.held = held;
  postKeys(sid);
}

/** The session ended: neither this page nor the worker may keep its key. */
export function revokeMediaKey(sid: string): void {
  sessionKeys.delete(sid);
  answering.delete(sid);
  if (laneSession?.sid === sid) laneSession = null;
  controller()?.postMessage({ type: KEY_REVOKE_MESSAGE, sid });
}

/**
 * Same-origin URL that downloads a media-lane transfer lease through the
 * service worker (navigate or anchor-click it; a `Range` fetch of it resumes
 * from a byte offset), or null when the lane is unavailable: an older host
 * (no `media` lease), no controlling worker, or no media key / route for the
 * current session. The worker checks every window against the transfer's
 * size and version and serves the decrypted bytes as an attachment.
 */
export function fileDownloadLaneUrl(transfer: FileDownloadTransfer): string | null {
  const media = transfer.media;
  const session = laneSession;
  if (!media || media.variant !== FILE_DOWNLOAD_MEDIA_VARIANT || !session || !controller()) return null;
  if (typeof location === 'undefined' || session.route.base !== location.origin) return null;
  if (!sessionKeys.has(session.sid) || !LEASE_ASSET_ID.test(media.assetId) || !VERSION.test(transfer.version)) {
    return null;
  }
  if (!Number.isSafeInteger(transfer.size) || transfer.size < 0) return null;
  const query = new URLSearchParams({
    sid: session.sid,
    enc: MEDIA_SCHEME,
    v: transfer.version,
    size: String(transfer.size),
    name: transfer.name,
  });
  const token = session.route.token();
  if (token) query.set('token', token);
  return `${location.origin}${DOWNLOAD_PATH}${media.assetId}?${query.toString()}`;
}

/** The media session a lane URL names; null for any other URL. */
function laneSid(url: string): string | null {
  try {
    const query = new URL(url).searchParams;
    return query.get('enc') === MEDIA_SCHEME ? query.get('sid') : null;
  } catch {
    return null;
  }
}

/** Whether `url` is a lane URL of a media session this page no longer holds (the connection it was made on ended): its stream is
 *  dead, and the URL resolved on the next session replaces it. False for any other URL. */
export function mediaLaneUrlStale(url: string): boolean {
  const sid = laneSid(url);
  return sid !== null && !sessionKeys.has(sid);
}

/** Whether the lane really answers for `url`; a relay or host that cannot (version skew) leaves the file to its ranges.
 *  `streamed`: whoever shows it reports a failure (`mediaLaneFailed`), so a session that served one file is not asked again. */
export async function mediaLaneAnswers(url: string, streamed = false): Promise<boolean> {
  const sid = laneSid(url);
  if (streamed && sid !== null && answering.has(sid)) return true;
  const ask = async (): Promise<number> => {
    try {
      const response = await fetch(url, { headers: { Range: 'bytes=0-0' }, cache: 'no-store' });
      void response.body?.cancel().catch(() => undefined);
      return response.status;
    } catch {
      return 0;
    }
  };
  let status = await ask();
  // The path under it was just changing (a reconnect, a worker started anew): the file read whole instead would take far longer.
  if (status === 0 || status >= 500) status = await ask();
  const isServed = status >= 200 && status < 300;
  if (isServed && sid !== null && sessionKeys.has(sid)) answering.add(sid);
  return isServed;
}

/** A stream of `url` failed: the next one of its session is asked for first. */
export function mediaLaneFailed(url: string): void {
  const sid = laneSid(url);
  if (sid !== null) answering.delete(sid);
}

/** The lane needs the host's capability AND a worker controlling this page. */
export function mediaLaneSupported(peerMediaE2ee: boolean): boolean {
  return peerMediaE2ee && controller() !== null;
}

/**
 * URL for an asset on the encrypted lane, or '' when it is unavailable (an
 * older host, no controlling worker, no session key yet): callers keep their
 * RPC path. `healthz` is the plain feature probe the relay answers itself.
 */
export function remoteMediaLaneUrl(input: {
  base: string;
  token: string | null;
  sid: string | null;
  supported: boolean;
  assetId: string;
  variant?: string;
  /** The file's version as the host names it: what the worker keeps its bytes under (none: not kept). */
  version?: string;
}): string {
  if (!input.supported) return '';
  const isProbe = input.assetId === 'healthz';
  if (!isProbe && !input.sid) return '';
  const query = [`variant=${encodeURIComponent(input.variant || 'original')}`];
  // `enc` opts into the encrypted protocol; the host answers requests
  // without it as if the media did not exist.
  if (!isProbe && input.sid) query.push(`sid=${encodeURIComponent(input.sid)}`, `enc=${MEDIA_SCHEME}`);
  if (input.version) query.push(`fv=${encodeURIComponent(input.version)}`);
  if (input.token) query.push(`token=${encodeURIComponent(input.token)}`);
  return `${input.base}/media/${encodeURIComponent(input.assetId)}?${query.join('&')}`;
}
