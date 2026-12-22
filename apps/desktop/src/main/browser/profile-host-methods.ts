import {
  DESKTOP_IPC,
  type DesktopBrowserImportProgress,
  type DesktopCookieAutoImportRequest,
  type DesktopCookieAutoImportStatus,
} from '../../shared/contract';
import type { BrowserCredentialFillResult, createBrowserCredentialFill } from './credential-autofill';
import type { CredentialVault, VaultLoginSummary } from './credential-vault';
import type { LinkedSignIn } from './linked-sign-in';
import type { LinkedSignInStore } from './linked-sign-in-store';
import type {
  BrowserCredentialSuggestion,
  BrowserHistoryEntry,
  BrowserImportRequest,
  BrowserImportResult,
  BrowserImportSource,
  BrowserProfileImportService,
} from './profile-import';
import {
  chromeLockHeld,
  CookieAutoImporter,
  type CookieAutoImporterDeps,
  watchChromeLock,
} from './profile-import-auto';
import { type BrowserSessionRegistry, browserSessionId } from './session-registry';
import type { BrowserSignedInSite, createBrowserSignIns } from './signed-in-sites';

/** The automatic cookie import over this host's importer (Windows only: Chrome's
 *  cookies are read from the Windows profile). The caller starts and stops it. */
export function createCookieAutoImporter(options: {
  profileImporter: BrowserProfileImportService;
  settings: CookieAutoImporterDeps['settings'];
  onError: (error: unknown) => void;
}): CookieAutoImporter {
  const { profileImporter } = options;
  return new CookieAutoImporter({
    settings: options.settings,
    state: profileImporter.cookieAutoImportState,
    run: (profileId, stillSelected) => profileImporter.runAutomaticCookieImport(profileId, stillSelected),
    chromeRunning: async () => chromeLockHeld(profileImporter.chromeLockFile()),
    watchChromeExit: (onExit, onStopped) => {
      try {
        return watchChromeLock(profileImporter.chromeLockFile(), onExit, onStopped);
      } catch {
        // No Chrome profile location on this account: nothing to watch.
        return undefined;
      }
    },
    keyStatus: () => profileImporter.savedKeyStatus(),
    forgetKey: () => profileImporter.withCookieMutation(() => profileImporter.forgetSavedKey()),
    onError: options.onError,
  });
}

export function createBrowserProfileHostMethods(options: {
  profileImporter: BrowserProfileImportService;
  /** Absent where automatic cookie import does not exist (not Windows, or no settings store). */
  cookieAutoImport: Pick<CookieAutoImporter, 'status' | 'configure' | 'forgetKey' | 'manualImportDone'> | null;
  signIns: ReturnType<typeof createBrowserSignIns>;
  vault: Pick<CredentialVault, 'list' | 'saveManual' | 'remove' | 'mergeImport'>;
  /** The remembered "Continue with Google/GitHub" sign-ins (linked-sign-in-store.ts). */
  linkedSignIns: Pick<LinkedSignInStore, 'list' | 'remove' | 'clear'>;
  liveGuest: BrowserSessionRegistry['liveGuest'];
  fillCredentialInGuest: ReturnType<typeof createBrowserCredentialFill>['fillCredentialInGuest'];
  /** A login takeover's saved-login fill into the page it was bound to
   *  (host-agent.ts fillBoundLogin). */
  fillBoundLogin: (sessionId: string, fillId: string, credentialId: string) => Promise<BrowserCredentialFillResult>;
  /** An import of the sign-ins starts; the returned function runs once they
   *  are in (user-takes-page.ts: refused sign-ins go back to their address). */
  importStarting?: () => () => void;
  sendToRenderer: (channel: string, ...args: unknown[]) => void;
  publishRemoteImportProgress?: (progress: DesktopBrowserImportProgress) => Promise<void>;
  onDiagnostic?: (event: string, data: Record<string, unknown>) => void;
}) {
  const { profileImporter, vault } = options;
  const requiredCookieAutoImport = () => {
    if (!options.cookieAutoImport) throw new Error('Automatic cookie import is unavailable on this system.');
    return options.cookieAutoImport;
  };
  return {
    /** The saved logins, no passwords or authenticator keys (설정 › 인증 관리). */
    browserVaultLogins: (): Promise<VaultLoginSummary[]> => vault.list(),
    /** Add (no id) or edit (id) a saved login; secrets flow in only. */
    browserVaultSave: (input: {
      id?: string;
      origin: string;
      username: string;
      password?: string;
      totpSecret?: string;
      note?: string;
    }): Promise<void> => vault.saveManual(input),
    browserVaultDelete: (id: string): Promise<boolean> => vault.remove(id),
    /** Which identity provider (and account, when known) each site was last signed in with. */
    browserLinkedSignIns: (): Promise<LinkedSignIn[]> => options.linkedSignIns.list(),
    browserLinkedSignInDelete: (id: string): Promise<boolean> => options.linkedSignIns.remove(id),
    async browserImportSources(): Promise<BrowserImportSource[]> {
      return await profileImporter.sources();
    },
    async browserImport(request: BrowserImportRequest): Promise<BrowserImportResult> {
      const imported = request.items.includes('cookies') ? options.importStarting?.() : undefined;
      let result: BrowserImportResult;
      try {
        result = await profileImporter.importProfile(request, (progress) => {
          options.sendToRenderer(DESKTOP_IPC.browserProfileImportProgress, progress);
          void options.publishRemoteImportProgress?.(progress)?.catch(() => undefined);
        });
      } catch (error) {
        options.onDiagnostic?.('browser-import-failed', {
          items: request.items,
          error: error instanceof Error ? error.message : String(error),
        });
        throw error;
      }
      for (const item of request.items) {
        const error = result.errors[item];
        if (error) options.onDiagnostic?.('browser-import-item-failed', { item, count: result.counts[item], error });
      }
      if (request.items.includes('cookies') && !result.errors.cookies) {
        imported?.();
        // The first one binds the automatic target; the key it saved opens the Chrome-exit watch.
        await options.cookieAutoImport?.manualImportDone(request.profileId).catch(() => undefined);
      }
      return result;
    },
    browserCookieAutoImportStatus(): Promise<DesktopCookieAutoImportStatus> {
      return requiredCookieAutoImport().status();
    },
    browserCookieAutoImportConfigure(request: DesktopCookieAutoImportRequest): Promise<DesktopCookieAutoImportStatus> {
      return requiredCookieAutoImport().configure(request);
    },
    browserCookieAutoImportForgetKey(): Promise<DesktopCookieAutoImportStatus> {
      return requiredCookieAutoImport().forgetKey();
    },
    browserSignedInSites: (): Promise<BrowserSignedInSite[]> => options.signIns.list(),
    browserSignOutSite: (site: string): Promise<number> => options.signIns.signOut(site),
    /** Every sign-in goes, the remembered linked ones with it. */
    async browserClearSignIns(): Promise<void> {
      await options.signIns.clearAll();
      await options.linkedSignIns.clear();
    },
    async browserHistorySearch(query: string): Promise<BrowserHistoryEntry[]> {
      return await profileImporter.searchHistory(query);
    },
    async browserCredentialSuggestions(sessionId: string): Promise<BrowserCredentialSuggestion[]> {
      const guest = options.liveGuest(browserSessionId(sessionId));
      if (!guest) return [];
      return await profileImporter.credentialSuggestions(guest.getURL());
    },
    /** Fill a stored login into the session's page; with `fillId` (a login
     *  takeover's card), into the page that takeover was bound to instead.
     *  Either way the fill is held to the address checked before the vault
     *  is read: a navigation meanwhile sends nothing to the new page. */
    async browserCredentialFill(
      sessionId: string,
      credentialId: string,
      fillId?: string
    ): Promise<BrowserCredentialFillResult> {
      if (fillId) return await options.fillBoundLogin(sessionId, fillId, credentialId);
      const guest = options.liveGuest(browserSessionId(sessionId));
      if (!guest) throw new Error('Open a Browser Use page before filling a stored credential.');
      const url = guest.getURL();
      // biome-ignore lint/correctness/useHookAtTopLevel: useCredential is a vault method in the main process, not a React hook
      return await profileImporter.useCredential(url, credentialId, (credential) =>
        options.fillCredentialInGuest(guest, credential, undefined, url)
      );
    },
  };
}
