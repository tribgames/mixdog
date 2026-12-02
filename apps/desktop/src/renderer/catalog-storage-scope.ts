import { normalizeRemoteRelayOrigin, readRemoteDeviceId, REMOTE_PAIRING_STORAGE_KEYS } from './remote-pairing-recovery';
import { isNativeDesktopWindow, isRemoteHostRenderer } from './remote-ui-projection';

function isLoopbackHttpLocation(location: Location | undefined): boolean {
  if (location?.protocol !== 'http:') return false;
  const host = location.hostname;
  if (host) return host === 'localhost' || host === '127.0.0.1' || host === '[::1]';
  return /^http:\/\/(?:localhost|127\.0\.0\.1|\[::1\])(?::\d+)?$/i.test(location.origin || '');
}

/** Cache provenance only, never authentication. Legacy unscoped data remains
 * readable on desktop but is never migrated into an unknown remote device. */
export function catalogStorageScope(): string {
  if (typeof window === 'undefined') return 'desktop';
  const location = window.location;
  const http = /^https?:$/.test(location?.protocol || '');
  const routed = /^\/d\/([^/]+)(?:\/|$)/.exec(location?.pathname || '')?.[1];
  if (
    !isRemoteHostRenderer() &&
    !routed &&
    (!http || (isLoopbackHttpLocation(location) && isNativeDesktopWindow()))
  ) {
    return 'desktop';
  }
  let device = routed || '';
  // A file: page has no origin of its own; the host it drives names it.
  let server =
    (http ? location?.origin : (window as unknown as { mixdogRemoteServer?: string }).mixdogRemoteServer) || '';
  try {
    device ||=
      readRemoteDeviceId(location?.pathname || '', typeof document === 'undefined' ? '' : document.cookie) ||
      window.localStorage.getItem(REMOTE_PAIRING_STORAGE_KEYS.device) ||
      '';
    server =
      normalizeRemoteRelayOrigin(window.localStorage.getItem(REMOTE_PAIRING_STORAGE_KEYS.server) || '') || server;
  } catch {
    /* unavailable storage: the route remains authoritative */
  }
  return `remote:${server}:${device || 'unpaired'}`;
}

export function catalogStorageKey(key: string, scope = catalogStorageScope()): string {
  return scope === 'desktop' ? key : `${key}:scope:${encodeURIComponent(scope)}`;
}
