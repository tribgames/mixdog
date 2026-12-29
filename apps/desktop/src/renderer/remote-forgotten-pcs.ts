import { FORGOTTEN_PC_COOKIE } from '../../../mobile/src/hosts';
import { clearDurablePairing } from './remote-pairing-durable';
import { clearStoredRemotePairing, durableRevokedKey, remotePairingKeys } from './remote-pairing-recovery';
import { readSavedPcs, removeSavedPc } from './remote-saved-pcs';
import { clearControllerKey } from './remote-screen-controller-key';
import { clearStoredView } from './remote-stored-view-vault';
import { clearWebPageHost } from './remote-web-page-frames';

/** The app's cookie plugin; only iOS gives a relay page one. */
type CookiePlugin = { deleteCookie(cookie: { url: string; key: string }): Promise<unknown> };
const appCookies = (): CookiePlugin | undefined =>
  (window as { Capacitor?: { Plugins?: { CapacitorCookies?: CookiePlugin } } }).Capacitor?.Plugins?.CapacitorCookies;

/** Everything this relay origin keeps of one PC's pairing, and its place in the saved PC list. */
function clearPc(deviceId: string): void {
  const keys = remotePairingKeys(location.origin, deviceId);
  const label = localStorage.getItem(keys.device);
  clearStoredRemotePairing(localStorage, keys);
  // The label is the origin's, and may name another PC.
  if (label && label !== deviceId) localStorage.setItem(keys.device, label);
  // The mark keeps the durable copy from being restored should its delete fail.
  localStorage.setItem(durableRevokedKey(keys), '1');
  void clearDurablePairing(keys.token).catch(() => undefined);
  void clearControllerKey(keys.token).catch(() => undefined);
  void clearStoredView(keys.token, deviceId.toLowerCase());
  void clearWebPageHost().catch(() => undefined);
  removeSavedPc(deviceId);
}

/** Clear the PCs the phone app forgot since a page last ran here (a cookie each, holding when). One used again after that,
 *  through a web client that did not know the cookie, is a pairing the user has now: it is kept. */
export function clearForgottenPcs(): void {
  for (const part of String(document.cookie || '').split(';')) {
    const [name, forgottenAt] = part.trim().split('=');
    if (!name.startsWith(FORGOTTEN_PC_COOKIE)) continue;
    const deviceId = name.slice(FORGOTTEN_PC_COOKIE.length);
    const usedAt = readSavedPcs().find((pc) => pc.deviceId === deviceId)?.lastConnectedAt ?? 0;
    if (usedAt <= Number(forgottenAt)) clearPc(deviceId);
    // biome-ignore lint/suspicious/noDocumentCookie: read and cleared before anything here may wait (cookieStore is async, and Safari has none).
    document.cookie = `${name}=; expires=Thu, 01 Jan 1970 00:00:00 GMT; path=/`;
    // The iOS app keeps a copy of its own, which its next cookie call would put back into this page's.
    void appCookies()
      ?.deleteCookie({ url: location.origin, key: name })
      .catch(() => undefined);
  }
}
