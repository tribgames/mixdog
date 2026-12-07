import type { WebContents } from 'electron';

import {
  DESKTOP_IPC,
  MAIN_BROWSER_PAGE_PREFIX,
  type DesktopBrowserViewportConfig,
  type DesktopCookieAutoImportRequest,
} from '../shared/contract';
import { requiredSessionId } from './desktop-state';
import type { BrowserHost } from './browser/host-types';
import type { BrowserLoginPopup } from './browser/login-popup';
import { normalizeSignedInSite } from './browser/signed-in-site-name';
import type { IpcHandle as Handle } from './ipc';
import { normalizeBrowserPageControl } from '../shared/browser-page-control';
import {
  normalizeBrowserCredentialId,
  normalizeBrowserHistoryQuery,
  normalizeBrowserImportRequest,
} from '../shared/remote-browser';

type MaybePromise<T> = T | Promise<T>;

export type BrowserIpcHost = Pick<
  BrowserHost,
  | 'browserImportSources'
  | 'browserImport'
  | 'browserCookieAutoImportStatus'
  | 'browserCookieAutoImportConfigure'
  | 'browserCookieAutoImportForgetKey'
  | 'browserHistorySearch'
  | 'configureGuestViewport'
  | 'browserCredentialSuggestions'
  | 'browserCredentialFill'
  | 'browserPageFrame'
  | 'browserPageControl'
  | 'browserPageMetadata'
  | 'browserSignedInSites'
  | 'browserSignOutSite'
  | 'browserClearSignIns'
  | 'browserVaultLogins'
  | 'browserVaultSave'
  | 'browserVaultDelete'
  | 'browserLinkedSignIns'
  | 'browserLinkedSignInDelete'
> & {
  releaseSession: (...args: Parameters<BrowserHost['releaseSession']>) => MaybePromise<void>;
  setGuestActive: (...args: Parameters<BrowserHost['setGuestActive']>) => MaybePromise<void>;
  browserPanelShown: (...args: Parameters<BrowserHost['browserPanelShown']>) => MaybePromise<void>;
  browserPresentNative: (
    ...args: Parameters<BrowserHost['browserPresentNative']>
  ) => MaybePromise<ReturnType<BrowserHost['browserPresentNative']>>;
  browserPageIdentity: (
    ...args: Parameters<BrowserHost['browserPageIdentity']>
  ) => MaybePromise<ReturnType<BrowserHost['browserPageIdentity']>>;
};

export type BrowserLoginIpcHost = {
  open: (
    ...args: Parameters<BrowserLoginPopup['open']>
  ) => MaybePromise<Awaited<ReturnType<BrowserLoginPopup['open']>>>;
  status: (...args: Parameters<BrowserLoginPopup['status']>) => MaybePromise<ReturnType<BrowserLoginPopup['status']>>;
};

interface BrowserIpcOptions {
  handle: Handle;
  browserHost?: BrowserIpcHost;
  /** Login takeovers' sign-in windows (browser/login-popup.ts). */
  browserLogin?: BrowserLoginIpcHost;
  /** Resolves an in-app browser approval dialog (defaults to lazily loading `browser/approval-dialog`). */
  decideApproval?: (sender: WebContents, id: unknown, decision: unknown, reason: unknown) => MaybePromise<void>;
}

/** The automatic cookie import setting from 설정 › 인증 관리: on/off and one Chrome profile directory name. */
function normalizeCookieAutoImportRequest(value: unknown): DesktopCookieAutoImportRequest {
  if (!value || typeof value !== 'object' || Array.isArray(value)) {
    throw new TypeError('Automatic cookie import request is invalid.');
  }
  const { enabled, profileId } = value as Record<string, unknown>;
  if (typeof enabled !== 'boolean' || typeof profileId !== 'string' || profileId.length > 120) {
    throw new TypeError('Automatic cookie import request is invalid.');
  }
  if (/[\\/]/.test(profileId) || (enabled && !profileId)) {
    throw new TypeError('Automatic cookie import needs a Chrome profile.');
  }
  return { enabled, profileId };
}

/** A saved-login id (the 24-hex derived from its site and username), or a
 *  linked sign-in's (from its site and provider). */
function requiredVaultLoginId(value: unknown, label = 'Saved login'): string {
  if (typeof value !== 'string' || !/^[a-f0-9]{24}$/.test(value)) throw new TypeError(`${label} id is invalid.`);
  return value;
}

/** An add/edit from 설정 › 인증 관리: every secret is bounded text, flowing in only. */
function normalizeVaultLoginInput(value: unknown): {
  id?: string;
  origin: string;
  username: string;
  password?: string;
  totpSecret?: string;
  note?: string;
} {
  if (!value || typeof value !== 'object' || Array.isArray(value)) throw new TypeError('Saved login is invalid.');
  const input = value as Record<string, unknown>;
  const text = (field: unknown, label: string, max = 4096): string => {
    if (field === undefined || field === null) return '';
    if (typeof field !== 'string' || field.length > max) throw new TypeError(`${label} is invalid.`);
    return field;
  };
  const origin = text(input.origin, 'Saved login site').trim();
  const username = text(input.username, 'Saved login username').trim();
  if (!origin || !username) throw new TypeError('A saved login needs a site and a username.');
  return {
    ...(input.id !== undefined ? { id: requiredVaultLoginId(input.id) } : {}),
    origin,
    username,
    ...(input.password !== undefined ? { password: text(input.password, 'Saved login password') } : {}),
    ...(input.totpSecret !== undefined ? { totpSecret: text(input.totpSecret, 'Authenticator key').trim() } : {}),
    ...(input.note !== undefined ? { note: text(input.note, 'Saved login note') } : {}),
  };
}

/** A pane rectangle in shell CSS pixels, or null to park the page. */
function nativeRect(value: unknown): { x: number; y: number; width: number; height: number } | null {
  if (value === null) return null;
  if (!value || typeof value !== 'object' || Array.isArray(value)) {
    throw new TypeError('Browser native rectangle is invalid.');
  }
  const { x, y, width, height } = value as Record<string, unknown>;
  const rect = { x: Number(x), y: Number(y), width: Number(width), height: Number(height) };
  if (
    ![rect.x, rect.y, rect.width, rect.height].every(Number.isFinite) ||
    rect.x < 0 ||
    rect.y < 0 ||
    rect.width < 1 ||
    rect.height < 1 ||
    rect.x + rect.width > 16_384 ||
    rect.y + rect.height > 16_384
  ) {
    throw new TypeError('Browser native rectangle is invalid.');
  }
  return rect;
}

function requiredGuestId(value: unknown): number {
  if (!Number.isSafeInteger(value) || Number(value) <= 0) {
    throw new TypeError('Browser guest id is invalid.');
  }
  return Number(value);
}

export function registerBrowserIpc({ handle, browserHost, browserLogin, decideApproval }: BrowserIpcOptions): void {
  // Main-tab page ids are unique per tab instance. Once released, a late frame
  // or control request (still queued in the renderer, or already awaiting page
  // creation) must not recreate the page, so the id stays closed.
  const releasedPages = new Set<string>();
  // Only the renderer that released an id can still send requests for it: they end with that renderer's page.
  const releasedBy = new WeakMap<object, Set<string>>();
  const rememberReleased = (sender: WebContents, pageId: string): void => {
    releasedPages.add(pageId);
    let ids = releasedBy.get(sender);
    if (!ids) {
      const owned = new Set<string>();
      ids = owned;
      releasedBy.set(sender, owned);
      const forget = () => {
        for (const id of owned) releasedPages.delete(id);
        owned.clear();
      };
      sender.on('did-navigate', forget);
      sender.on('render-process-gone', forget);
      sender.once('destroyed', forget);
    }
    ids.add(pageId);
  };
  const live = (pageId: string) => {
    if (releasedPages.has(pageId)) throw new Error('Browser page was closed.');
  };
  const guarded = async <T>(pageId: string, work: () => Promise<T>): Promise<T> => {
    live(pageId);
    const result = await work();
    if (releasedPages.has(pageId)) {
      // Released while the request was creating the page: drop what it made.
      browserHost?.releaseSession(pageId);
      throw new Error('Browser page was closed.');
    }
    return result;
  };
  handle(DESKTOP_IPC.browserPageFrame, (_event, sessionId, previousId, texture) => {
    if (!browserHost) throw new Error('Browser Use is unavailable.');
    if (previousId !== undefined && (typeof previousId !== 'string' || previousId.length > 160)) {
      throw new TypeError('Browser frame id is invalid.');
    }
    if (texture !== undefined && typeof texture !== 'boolean') throw new TypeError('Browser texture mode is invalid.');
    const pageId = requiredSessionId(sessionId);
    return guarded(pageId, () =>
      browserHost.browserPageFrame(pageId, previousId as string | undefined, texture === true)
    );
  });
  handle(DESKTOP_IPC.browserPageControl, (_event, sessionId, input) => {
    if (!browserHost) throw new Error('Browser Use is unavailable.');
    const pageId = requiredSessionId(sessionId);
    live(pageId);
    const control = normalizeBrowserPageControl(input);
    return guarded(pageId, async () => browserHost.browserPageControl(pageId, control));
  });
  handle(DESKTOP_IPC.browserPageMetadata, (_event, sessionId) => {
    if (!browserHost) throw new Error('Browser Use is unavailable.');
    const pageId = requiredSessionId(sessionId);
    return guarded(pageId, () => browserHost.browserPageMetadata(pageId));
  });
  handle(DESKTOP_IPC.browserPresentNative, (_event, sessionId, rect) => {
    if (!browserHost) return { enabled: false, shown: false };
    return browserHost.browserPresentNative(requiredSessionId(sessionId), nativeRect(rect));
  });
  const consumers = new Map<string, { owner: string; guest: number; pixels: boolean; sender: number }>();
  const watched = new WeakSet<Electron.WebContents>();
  const report = (owner: string, guest: number) => {
    const panes = [...consumers.values()].filter((entry) => entry.owner === owner && entry.guest === guest);
    browserHost?.setGuestActive(
      owner,
      guest,
      panes.length > 0,
      panes.some((entry) => entry.pixels)
    );
  };
  handle(
    DESKTOP_IPC.browserSetActiveGuest,
    (event, sessionId, webContentsId, active, pixels = active, pane = 'default') => {
      if (!browserHost) throw new Error('Browser Use is unavailable in this app surface.');
      const ownerSessionId = requiredSessionId(sessionId);
      const guestId = requiredGuestId(webContentsId);
      if (typeof active !== 'boolean') throw new TypeError('Browser guest activity is invalid.');
      if (typeof pixels !== 'boolean' || typeof pane !== 'string' || !pane || pane.length > 64)
        throw new TypeError('Browser pane visibility is invalid.');
      const sender = event.sender;
      const senderId = sender.id;
      if (!watched.has(sender)) {
        watched.add(sender);
        const forget = () => {
          for (const [key, entry] of consumers) {
            if (entry.sender !== senderId) continue;
            consumers.delete(key);
            report(entry.owner, entry.guest);
          }
        };
        sender.on('did-navigate', forget);
        sender.on('render-process-gone', forget);
        sender.once('destroyed', forget);
      }
      const key = JSON.stringify([sender.id, pane, ownerSessionId, guestId]);
      if (active) consumers.set(key, { owner: ownerSessionId, guest: guestId, pixels, sender: sender.id });
      else consumers.delete(key);
      report(ownerSessionId, guestId);
    }
  );
  handle(DESKTOP_IPC.browserPanelShown, (event, sessionId, shown, pane) => {
    if (!browserHost) return;
    if (typeof shown !== 'boolean') throw new TypeError('Browser panel visibility is invalid.');
    if (typeof pane !== 'string' || !pane || pane.length > 64) throw new TypeError('Browser pane id is invalid.');
    browserHost.browserPanelShown(requiredSessionId(sessionId), shown, event.sender, pane);
  });
  // The renderer may only release pages it owns: main-workspace browser tabs.
  // A conversation's own page belongs to the agent's session lifecycle.
  handle(DESKTOP_IPC.browserReleasePage, (event, sessionId) => {
    if (!browserHost) return;
    const pageId = requiredSessionId(sessionId);
    if (!pageId.startsWith(MAIN_BROWSER_PAGE_PREFIX)) throw new TypeError('Browser page is not a main tab page.');
    rememberReleased(event.sender, pageId);
    browserHost.releaseSession(pageId);
  });
  handle(DESKTOP_IPC.browserConfigureGuestViewport, (_event, sessionId, webContentsId, value) => {
    if (!browserHost) throw new Error('Browser Use is unavailable in this app surface.');
    const ownerSessionId = requiredSessionId(sessionId);
    const guestId = requiredGuestId(webContentsId);
    if (!value || typeof value !== 'object' || Array.isArray(value)) {
      throw new TypeError('Browser viewport config is invalid.');
    }
    const input = value as Record<string, unknown>;
    const { width, height } = input;
    const fixedViewport = width !== null && height !== null;
    if (
      (width === null) !== (height === null) ||
      (fixedViewport &&
        (!Number.isSafeInteger(width) ||
          !Number.isSafeInteger(height) ||
          Number(width) < 200 ||
          Number(width) > 3840 ||
          Number(height) < 200 ||
          Number(height) > 3840))
    ) {
      throw new TypeError('Browser viewport dimensions are invalid.');
    }
    const deviceScaleFactor = Number(input.deviceScaleFactor);
    if (
      !Number.isFinite(deviceScaleFactor) ||
      deviceScaleFactor < 0.5 ||
      deviceScaleFactor > 4 ||
      typeof input.mobile !== 'boolean' ||
      typeof input.touch !== 'boolean'
    ) {
      throw new TypeError('Browser viewport emulation is invalid.');
    }
    const userAgent = input.userAgent;
    if (userAgent !== null && (typeof userAgent !== 'string' || userAgent.length > 2048 || /[\r\n]/.test(userAgent))) {
      throw new TypeError('Browser viewport user agent is invalid.');
    }
    const config: DesktopBrowserViewportConfig = {
      width: width === null ? null : Number(width),
      height: height === null ? null : Number(height),
      deviceScaleFactor,
      mobile: input.mobile,
      touch: input.touch,
      userAgent,
    };
    return browserHost.configureGuestViewport(ownerSessionId, guestId, config);
  });
  handle(DESKTOP_IPC.browserApprovalDecide, async (event, id, decision, reason) => {
    if (decideApproval) {
      await decideApproval(event.sender, id, decision, reason);
      return;
    }
    const { decideBrowserApproval } = await import('./browser/approval-dialog');
    decideBrowserApproval(event.sender, id, decision, reason);
  });
  handle(DESKTOP_IPC.browserProfileImportSources, () => {
    if (!browserHost) throw new Error('Browser profile import is unavailable in this app surface.');
    return browserHost.browserImportSources();
  });
  handle(DESKTOP_IPC.browserProfileImportStart, (_event, value) => {
    if (!browserHost) throw new Error('Browser profile import is unavailable in this app surface.');
    return browserHost.browserImport(normalizeBrowserImportRequest(value));
  });
  handle(DESKTOP_IPC.browserCookieAutoImportStatus, () => {
    if (!browserHost) throw new Error('Browser profile import is unavailable in this app surface.');
    return browserHost.browserCookieAutoImportStatus();
  });
  handle(DESKTOP_IPC.browserCookieAutoImportConfigure, (_event, value) => {
    if (!browserHost) throw new Error('Browser profile import is unavailable in this app surface.');
    return browserHost.browserCookieAutoImportConfigure(normalizeCookieAutoImportRequest(value));
  });
  handle(DESKTOP_IPC.browserCookieAutoImportForgetKey, () => {
    if (!browserHost) throw new Error('Browser profile import is unavailable in this app surface.');
    return browserHost.browserCookieAutoImportForgetKey();
  });
  handle(DESKTOP_IPC.browserHistorySearch, (_event, query) => {
    if (!browserHost) throw new Error('Browser history is unavailable in this app surface.');
    return browserHost.browserHistorySearch(normalizeBrowserHistoryQuery(query));
  });
  handle(DESKTOP_IPC.browserCredentialSuggestions, (_event, sessionId) => {
    if (!browserHost) throw new Error('Stored browser credentials are unavailable in this app surface.');
    return browserHost.browserCredentialSuggestions(requiredSessionId(sessionId));
  });
  handle(DESKTOP_IPC.browserCredentialFill, (_event, sessionId, credentialId, fillId) => {
    if (!browserHost) throw new Error('Stored browser credentials are unavailable in this app surface.');
    if (fillId !== undefined && (typeof fillId !== 'string' || !/^secret_[A-Za-z0-9-]{8,80}$/.test(fillId))) {
      throw new TypeError('Saved-login fill binding is invalid.');
    }
    return browserHost.browserCredentialFill(
      requiredSessionId(sessionId),
      normalizeBrowserCredentialId(credentialId),
      fillId
    );
  });
  handle(DESKTOP_IPC.browserSignedInSites, () => {
    if (!browserHost) throw new Error('Browser sign-ins are unavailable in this app surface.');
    return browserHost.browserSignedInSites();
  });
  handle(DESKTOP_IPC.browserSignOutSite, (_event, site) => {
    if (!browserHost) throw new Error('Browser sign-ins are unavailable in this app surface.');
    return browserHost.browserSignOutSite(normalizeSignedInSite(site));
  });
  handle(DESKTOP_IPC.browserClearSignIns, () => {
    if (!browserHost) throw new Error('Browser sign-ins are unavailable in this app surface.');
    return browserHost.browserClearSignIns();
  });
  handle(DESKTOP_IPC.browserVaultLogins, () => {
    if (!browserHost) throw new Error('Saved logins are unavailable in this app surface.');
    return browserHost.browserVaultLogins();
  });
  handle(DESKTOP_IPC.browserVaultSave, (_event, input) => {
    if (!browserHost) throw new Error('Saved logins are unavailable in this app surface.');
    return browserHost.browserVaultSave(normalizeVaultLoginInput(input));
  });
  handle(DESKTOP_IPC.browserVaultDelete, (_event, id) => {
    if (!browserHost) throw new Error('Saved logins are unavailable in this app surface.');
    return browserHost.browserVaultDelete(requiredVaultLoginId(id));
  });
  handle(DESKTOP_IPC.browserLinkedSignIns, () => {
    if (!browserHost) throw new Error('Saved logins are unavailable in this app surface.');
    return browserHost.browserLinkedSignIns();
  });
  handle(DESKTOP_IPC.browserLinkedSignInDelete, (_event, id) => {
    if (!browserHost) throw new Error('Saved logins are unavailable in this app surface.');
    return browserHost.browserLinkedSignInDelete(requiredVaultLoginId(id, 'Linked sign-in'));
  });
  // A login takeover's sign-in window: only the takeover this PC saw for that
  // session (its page comes from the session state, never from the caller).
  const loginWindows = (sessionId: unknown, id: unknown) => {
    if (!browserLogin) throw new Error('Browser sign-in is unavailable in this app surface.');
    if (typeof id !== 'string' || !id || id.length > 1_024) throw new TypeError('Takeover id is invalid.');
    return { login: browserLogin, sessionId: requiredSessionId(sessionId), id };
  };
  handle(DESKTOP_IPC.browserLoginOpen, (_event, sessionId, id) => {
    const target = loginWindows(sessionId, id);
    return target.login.open(target.sessionId, target.id);
  });
  handle(DESKTOP_IPC.browserLoginStatus, (_event, sessionId, id) => {
    const target = loginWindows(sessionId, id);
    return target.login.status(target.sessionId, target.id);
  });
  handle(DESKTOP_IPC.browserPageIdentity, (_event, url, preview) => {
    if (typeof url !== 'string' || url.length > 4096) throw new TypeError('Browser page address is invalid.');
    return browserHost?.browserPageIdentity(url, preview === true) ?? null;
  });
}
