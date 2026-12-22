// Saved passwords never travel: the host fills them straight into its guest.
import type { DesktopRemoteBrowserControl, DesktopRemoteBrowserStreamOptions } from '../shared/contract';
import {
  normalizeBrowserCredentialId,
  normalizeBrowserHistoryQuery,
  normalizeBrowserImportRequest,
  normalizeRemoteBrowserTabId,
} from '../shared/remote-browser';
import type { BrowserHost } from './browser/host-types';
import { remotePageIdentity } from './browser/remote-page-pictures';
import { requiredSessionId } from './desktop-state';

const BROWSER_REMOTE_METHOD_NAMES = [
  'stream',
  'control',
  'release',
  'tabsWatch',
  'tabOpen',
  'history',
  'pageIdentity',
  'credentialSuggestions',
  'credentialFill',
  'importSources',
  'importStart',
  // WebRTC live view (main/remote-webrtc/relay.ts): a phone's validated signal
  // with the client it came from, and a viewer's departure.
  'webrtcSignal',
  'webrtcViewerLeft',
  // The whole-PC screen source's display list (authorized by the service).
  'screenDisplays',
  // A paired client's whole-PC screen access, decided by the service.
  'screenAccess',
] as const;

export type BrowserRemoteMethod = (typeof BROWSER_REMOTE_METHOD_NAMES)[number];

export const BROWSER_REMOTE_METHODS: ReadonlySet<string> = new Set<BrowserRemoteMethod>(BROWSER_REMOTE_METHOD_NAMES);

/** An import may wait on the host's administrator prompt. */
const IMPORT_TIMEOUT_MS = 10 * 60_000;
const MAX_TAB_URL = 4_096;

type BrowserRemoteHost = Pick<
  BrowserHost,
  | 'remoteBrowserStream'
  | 'remoteBrowserControl'
  | 'releaseSession'
  | 'remoteTabsWatch'
  | 'remoteTabOpen'
  | 'browserHistorySearch'
  | 'browserPageIdentity'
  | 'browserCredentialSuggestions'
  | 'browserCredentialFill'
  | 'browserImportSources'
  | 'browserImport'
  | 'remoteWebrtcSignal'
  | 'remoteWebrtcViewerLeft'
  | 'remoteScreenDisplays'
  | 'remoteScreenAccess'
>;

/** The address a client may open a main-workspace tab on. */
export function normalizeRemoteTabUrl(url: unknown): string {
  if (typeof url !== 'string' || url.length < 1 || url.length > MAX_TAB_URL) {
    throw new TypeError('remote browser url is invalid.');
  }
  return url;
}

/** Window-process end of a daemon `browserRemote` request. */
export async function runBrowserRemoteRequest(
  host: BrowserRemoteHost,
  method: BrowserRemoteMethod,
  args: unknown[]
): Promise<unknown> {
  const sessionId = typeof args[0] === 'string' ? args[0] : '';
  switch (method) {
    case 'stream':
      return host.remoteBrowserStream(sessionId, args[1] as DesktopRemoteBrowserStreamOptions | null);
    case 'control':
      return host.remoteBrowserControl(sessionId, args[1] as DesktopRemoteBrowserControl);
    case 'release':
      return host.releaseSession(sessionId);
    case 'tabsWatch':
      return host.remoteTabsWatch(args[0] === true);
    case 'tabOpen':
      return host.remoteTabOpen(String(args[0] ?? ''));
    case 'history':
      return host.browserHistorySearch(String(args[0] ?? ''));
    case 'pageIdentity': {
      const url = String(args[0] ?? '');
      // Never a preview: that makes this PC request the address with the user's cookies.
      return remotePageIdentity(url, host.browserPageIdentity(url));
    }
    case 'credentialSuggestions':
      return host.browserCredentialSuggestions(sessionId);
    case 'credentialFill':
      return host.browserCredentialFill(sessionId, String(args[1] ?? ''));
    case 'importSources':
      return host.browserImportSources();
    case 'importStart':
      return host.browserImport(args[0] as Parameters<BrowserRemoteHost['browserImport']>[0]);
    // args[0] is the relay client id here, not a session.
    case 'webrtcSignal':
      return host.remoteWebrtcSignal(String(args[0] ?? ''), args[1], args[2]);
    case 'webrtcViewerLeft':
      return host.remoteWebrtcViewerLeft(String(args[0] ?? ''), String(args[1] ?? ''));
    case 'screenDisplays':
      if (!host.remoteScreenDisplays) throw new Error('Remote screen is unavailable.');
      return host.remoteScreenDisplays();
    case 'screenAccess':
      // No screen sources on this PC: there is no session to gate.
      return host.remoteScreenAccess?.(String(args[0] ?? ''), args[1]);
  }
}

type RemoteBrowserRequest = (method: BrowserRemoteMethod, args: unknown[], timeoutMs?: number) => Promise<unknown>;

/** Daemon-side RPC table for the remote browser methods; each validates before forwarding. */
export function browserParityRemoteMethods(browserRemote: RemoteBrowserRequest | undefined) {
  const request: RemoteBrowserRequest = (method, args, timeoutMs) => {
    if (!browserRemote) throw new TypeError('Remote Browser Use is unavailable.');
    return browserRemote(method, args, timeoutMs);
  };
  return {
    browserRemoteTabOpen: ([url]: unknown[]) => request('tabOpen', [normalizeRemoteTabUrl(url)]),
    browserRemoteTabClose: ([id]: unknown[]) => request('release', [normalizeRemoteBrowserTabId(id)]),
    browserHistorySearch: ([query]: unknown[]) => request('history', [normalizeBrowserHistoryQuery(query)]),
    browserCredentialSuggestions: ([sessionId]: unknown[]) =>
      request('credentialSuggestions', [requiredSessionId(sessionId)]),
    browserCredentialFill: ([sessionId, credentialId]: unknown[]) =>
      request('credentialFill', [requiredSessionId(sessionId), normalizeBrowserCredentialId(credentialId)]),
    browserProfileImportSources: () => request('importSources', []),
    browserProfileImportStart: ([value]: unknown[]) =>
      request('importStart', [normalizeBrowserImportRequest(value)], IMPORT_TIMEOUT_MS),
  };
}
