import type { WebContents } from 'electron';

import {
  DESKTOP_IPC,
  MAIN_BROWSER_PAGE_PREFIX,
  type DesktopBrowserViewportConfig,
  type DesktopCookieAutoImportRequest,
} from '../shared/contract';
import type { DesktopBrowserTakeoverOpenResult } from '../shared/contract-browser';
import { requiredSessionId } from './desktop-state';
import type { BrowserHost } from './browser/host-types';
import { normalizeSignedInSite } from './browser/signed-in-site-name';
import type { IpcHandle as Handle } from './ipc';
import { normalizeBrowserPageControl } from '../shared/browser-page-control';
import type { OverPagePlace } from '../shared/browser-over-page';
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
  browserLeaveFullscreen: (...args: Parameters<BrowserHost['browserLeaveFullscreen']>) => MaybePromise<void>;
  browserPageIdentity: (
    ...args: Parameters<BrowserHost['browserPageIdentity']>
  ) => MaybePromise<ReturnType<BrowserHost['browserPageIdentity']>>;
};

export interface BrowserTakeoverIpcHost {
  open(sessionId: string, id: string): Promise<DesktopBrowserTakeoverOpenResult>;
}

interface BrowserIpcOptions {
  handle: Handle;
  browserHost?: BrowserIpcHost;
  /** Shows the page an open takeover hands over (takeover-state.ts). */
  browserTakeovers?: BrowserTakeoverIpcHost;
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

function requiredTakeoverId(value: unknown): string {
  if (typeof value !== 'string' || !value || value.length > 1_024) throw new TypeError('Takeover id is invalid.');
  return value;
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

function nativePlacement(value: unknown): { focus: boolean | 'app'; over: OverPagePlace[] } {
  const { focus, over } = (value ?? {}) as { focus?: unknown; over?: unknown };
  return {
    focus: focus === 'app' ? focus : focus === true,
    over: (Array.isArray(over) ? over.slice(0, 8) : []).map((place) => {
      const rect = nativeRect(place?.rect);
      if (!rect || typeof place.name !== 'string') throw new TypeError('Browser native placement is invalid.');
      return { name: place.name, rect };
    }),
  };
}

function requiredGuestId(value: unknown): number {
  if (!Number.isSafeInteger(value) || Number(value) <= 0) {
    throw new TypeError('Browser guest id is invalid.');
  }
  return Number(value);
}

export function registerBrowserIpc(options: BrowserIpcOptions): void {
  const { handle, browserHost, browserTakeovers, decideApproval } = options;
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
  handle(DESKTOP_IPC.browserPresentNative, (_event, sessionId, rect, placement) => {
    if (!browserHost) return { enabled: false, shown: false };
    return browserHost.browserPresentNative(requiredSessionId(sessionId), nativeRect(rect), nativePlacement(placement));
  });
  handle(DESKTOP_IPC.browserLeaveFullscreen, (_event, sessionId) =>
    browserHost?.browserLeaveFullscreen(requiredSessionId(sessionId))
  );
  const host = (feature: string): BrowserIpcHost => {
    if (!browserHost) throw new Error(`${feature} is unavailable in this app surface.`);
    return browserHost;
  };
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
      host('Browser Use');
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
    const browser = host('Browser Use');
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
    return browser.configureGuestViewport(ownerSessionId, guestId, config);
  });
  handle(DESKTOP_IPC.browserApprovalDecide, async (event, id, decision, reason) => {
    if (decideApproval) {
      await decideApproval(event.sender, id, decision, reason);
      return;
    }
    const { decideBrowserApproval } = await import('./browser/approval-dialog');
    decideBrowserApproval(event.sender, id, decision, reason);
  });
  handle(DESKTOP_IPC.browserProfileImportSources, () => host('Browser profile import').browserImportSources());
  handle(DESKTOP_IPC.browserProfileImportStart, (_event, value) =>
    host('Browser profile import').browserImport(normalizeBrowserImportRequest(value))
  );
  handle(DESKTOP_IPC.browserCookieAutoImportStatus, () =>
    host('Browser profile import').browserCookieAutoImportStatus()
  );
  handle(DESKTOP_IPC.browserCookieAutoImportConfigure, (_event, value) =>
    host('Browser profile import').browserCookieAutoImportConfigure(normalizeCookieAutoImportRequest(value))
  );
  handle(DESKTOP_IPC.browserCookieAutoImportForgetKey, () =>
    host('Browser profile import').browserCookieAutoImportForgetKey()
  );
  handle(DESKTOP_IPC.browserHistorySearch, (_event, query) =>
    host('Browser history').browserHistorySearch(normalizeBrowserHistoryQuery(query))
  );
  handle(DESKTOP_IPC.browserCredentialSuggestions, (_event, sessionId) =>
    host('Stored browser credentials').browserCredentialSuggestions(requiredSessionId(sessionId))
  );
  handle(DESKTOP_IPC.browserCredentialFill, (_event, sessionId, credentialId, fillId) => {
    const browser = host('Stored browser credentials');
    if (fillId !== undefined && (typeof fillId !== 'string' || !/^secret_[A-Za-z0-9-]{8,80}$/.test(fillId))) {
      throw new TypeError('Saved-login fill binding is invalid.');
    }
    return browser.browserCredentialFill(requiredSessionId(sessionId), normalizeBrowserCredentialId(credentialId), fillId);
  });
  handle(DESKTOP_IPC.browserSignedInSites, () => host('Browser sign-ins').browserSignedInSites());
  handle(DESKTOP_IPC.browserSignOutSite, (_event, site) =>
    host('Browser sign-ins').browserSignOutSite(normalizeSignedInSite(site))
  );
  handle(DESKTOP_IPC.browserClearSignIns, () => host('Browser sign-ins').browserClearSignIns());
  handle(DESKTOP_IPC.browserVaultLogins, () => host('Saved logins').browserVaultLogins());
  handle(DESKTOP_IPC.browserVaultSave, (_event, input) =>
    host('Saved logins').browserVaultSave(normalizeVaultLoginInput(input))
  );
  handle(DESKTOP_IPC.browserVaultDelete, (_event, id) => host('Saved logins').browserVaultDelete(requiredVaultLoginId(id)));
  handle(DESKTOP_IPC.browserLinkedSignIns, () => host('Saved logins').browserLinkedSignIns());
  handle(DESKTOP_IPC.browserLinkedSignInDelete, (_event, id) =>
    host('Saved logins').browserLinkedSignInDelete(requiredVaultLoginId(id, 'Linked sign-in'))
  );
  // Only a takeover this PC has open for that session: its page and address come
  // from the core's request, never from the caller.
  handle(DESKTOP_IPC.browserTakeoverOpen, (_event, sessionId, id) => {
    if (!browserTakeovers) throw new Error('Browser sign-in is unavailable in this app surface.');
    return browserTakeovers.open(requiredSessionId(sessionId), requiredTakeoverId(id));
  });
  handle(DESKTOP_IPC.browserPageIdentity, (_event, url, preview) => {
    if (typeof url !== 'string' || url.length > 4096) throw new TypeError('Browser page address is invalid.');
    return browserHost?.browserPageIdentity(url, preview === true) ?? null;
  });
}
