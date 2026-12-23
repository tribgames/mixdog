import { randomUUID } from 'node:crypto';
import { existsSync } from 'node:fs';
import { mkdir, readdir, readFile, rm, writeFile } from 'node:fs/promises';
import { basename, join, resolve, sep } from 'node:path';
import { execFile } from 'node:child_process';
import { promisify } from 'node:util';
import { app, safeStorage, type Session } from 'electron';
import { errorMessage } from '../error-message';
import type { BrowserCookieJar, CookieScope } from './cookie-jar';
import { CookieSignOutScopes, signOutCookieMatcher } from './cookie-sign-out-scopes';
import { clearPendingPauses, readVaultFile } from './credential-vault-file';
import { CredentialVault, exactOrigin, maskedCredentialLabel, secureOrigin } from './credential-vault';
import { prepareChromeForImport } from './profile-import-chrome-close';
import {
  NATIVE_FAILURE,
  nativeBrowserImporterPath,
  readEncryptedChildJson,
  resolvePackagedBrowserImporter,
  type NativeBrowserImporter,
} from './profile-import-native';
import {
  type CookieImportOutcome,
  CookieImportError,
  cookieStoreIdentity,
  importBrowserCookies,
  parseBrowserCookieReport,
  skippedCookies,
  type NativeAppBoundKey,
} from './profile-import-cookies';
import {
  APP_BOUND_KEY_FILE,
  AppBoundKeyStore,
  SavedKeyUnavailableError,
  readAppBoundBlobSha256,
  type KeyEncryption,
} from './profile-import-key';
import { CookieAutoImportStateStore, type AutoCookieImportOutcome } from './profile-import-auto';
import { ImportedCookieMarks } from './profile-import-own-cookies';
import {
  type BrowserHistoryEntry,
  importChromeHistory,
  invalidateImportedHistoryCache,
  readCachedImportedHistory,
} from './profile-import-history';
import { requireSensitiveImportApproval } from './profile-import-approval';
import type { DesktopBrowserImportUnsupportedReason } from '../../shared/contract-browser';
export type { BrowserImportCookie } from './profile-import-cookies';
export type { BrowserHistoryEntry } from './profile-import-history';
export { prepareChromeForImport } from './profile-import-chrome-close';
export { readEncryptedChildJson } from './profile-import-native';

const CHROME_SOURCE_ID = 'chrome';
const HISTORY_SEARCH_LIMIT = 12;
const CAPABILITY_PROBE_TIMEOUT_MS = 5_000;
/** Automatic runs back the cookie jar up like any import; only this many of their snapshots are kept. */
const AUTOMATIC_BACKUPS_KEPT = 3;
const AUTOMATIC_JOB_ID = 'automatic-cookie-import';
const AUTO_STATE_FILE = 'browser-cookie-auto-import.json';
const SIGN_OUT_SCOPES_FILE = 'browser-cookie-sign-out-scopes.json';
const IMPORTED_COOKIE_MARKS_FILE = 'browser-imported-cookie-marks.bin';
const execFileAsync = promisify(execFile);
const unsealVault = (sealed: Buffer): string => safeStorage.decryptString(sealed);

type BrowserImportItem = 'passwords' | 'cookies' | 'history';
type BrowserImportItemState = 'running' | 'completed' | 'failed';

interface BrowserImportProfile {
  id: string;
  name: string;
  accountEmail?: string;
}

export interface BrowserImportSource {
  id: string;
  name: string;
  profiles: BrowserImportProfile[];
  /** The profile Chrome itself was last used with, when it is one of `profiles`. */
  lastUsedProfileId?: string;
  supports: Record<BrowserImportItem, boolean>;
  supportReasons?: Partial<Record<BrowserImportItem, DesktopBrowserImportUnsupportedReason>>;
  passwordSupportReason?: DesktopBrowserImportUnsupportedReason;
  mayPrompt?: Partial<Record<BrowserImportItem, boolean>>;
}

export interface BrowserImportRequest {
  jobId: string;
  sourceId: string;
  profileId: string;
  items: BrowserImportItem[];
  administratorApproved: boolean;
}

export interface BrowserImportProgress {
  jobId: string;
  item: BrowserImportItem;
  state: BrowserImportItemState;
  count?: number;
  /** What the source held and this browser could not store; the rest is in. */
  skipped?: number;
  error?: string;
}

export interface BrowserImportResult {
  jobId: string;
  counts: Record<BrowserImportItem, number>;
  skipped?: Partial<Record<BrowserImportItem, number>>;
  errors: Partial<Record<BrowserImportItem, string>>;
}

export interface BrowserCredentialSuggestion {
  id: string;
  label: string;
}

export interface BrowserCredentialValue {
  username: string;
  password: string;
}

interface StoredBrowserCredential extends BrowserCredentialValue {
  id: string;
  url: string;
  note: string;
}

interface ChromeProfileCacheEntry {
  name?: unknown;
  user_name?: unknown;
}

interface ChromeLocalState {
  profile?: {
    info_cache?: Record<string, ChromeProfileCacheEntry>;
    last_used?: unknown;
  };
}

interface NativeCredential {
  url?: unknown;
  username?: unknown;
  password?: unknown;
  note?: unknown;
  /** Chrome's last use of the login (ms since the Unix epoch); absent from an older importer. */
  lastUsedAt?: unknown;
}

/** Where the cookies an import stored are sent (of one nobody asked for, only those it changed). */
export interface ImportedSignIns {
  cookies: readonly CookieScope[];
  automatic: boolean;
}

interface BrowserProfileImportOptions {
  userDataDirectory: string;
  temporaryDirectory: string;
  partition: Session | (() => Session);
  cookieJar?: BrowserCookieJar | (() => BrowserCookieJar);
  nativeImporterPath?: string;
  chromeExecutablePath?: string;
  chromeUserDataDirectory?: string;
  prepareChromeForImport?: () => Promise<void>;
  readNativeCredentials?: (profileId: string) => Promise<NativeCredential[]>;
  readNativeCookies?: (profileId: string, route: NativeCookieRoute) => Promise<unknown>;
  /** Test seam: the native importer to run instead of the packaged one. */
  nativeImporterOverride?: NativeBrowserImporter;
  /** Test seam: OS encryption for the saved Chrome key; defaults to `safeStorage`. */
  keyEncryption?: KeyEncryption;
  /** An import stored cookies; an automatic one, some that are new here or hold another value. */
  onSignInsImported?: (imported: ImportedSignIns) => void;
}

/** How one native cookie import may obtain Chrome's App-Bound key. */
export interface NativeCookieRoute {
  /** The saved key, sent over stdin so the elevated helper is not needed. Wiped after the call. */
  savedKey?: Buffer;
  /** Whether the elevated helper (a UAC prompt) may run. Automatic runs never allow it. */
  allowElevation: boolean;
  /** Ask the importer to hand back a freshly unwrapped key to keep. */
  returnKey: boolean;
}

function cleanError(error: unknown): string {
  return errorMessage(error)
    .replace(/[A-Za-z]:\\[^\r\n"]+/g, '[local path]')
    .slice(0, 600);
}

function uniqueItems(items: BrowserImportItem[]): BrowserImportItem[] {
  const allowed = new Set<BrowserImportItem>(['passwords', 'cookies', 'history']);
  return [...new Set(items)].filter((item) => allowed.has(item));
}

function chromeExecutableCandidates(explicit?: string): string[] {
  const local = String(process.env.LOCALAPPDATA || '');
  const programFiles = String(process.env.ProgramFiles || '');
  const programFilesX86 = String(process.env['ProgramFiles(x86)'] || '');
  return [
    explicit || '',
    local && join(local, 'Google', 'Chrome', 'Application', 'chrome.exe'),
    programFiles && join(programFiles, 'Google', 'Chrome', 'Application', 'chrome.exe'),
    programFilesX86 && join(programFilesX86, 'Google', 'Chrome', 'Application', 'chrome.exe'),
  ].filter(Boolean);
}

function chromeUserDataDirectory(): string {
  const local = String(process.env.LOCALAPPDATA || '');
  if (!local) throw new Error('Chrome profile location is unavailable on this Windows account.');
  return join(local, 'Google', 'Chrome', 'User Data');
}

function exactProfileDirectory(userDataDirectory: string, profileId: string): string {
  if (!profileId || basename(profileId) !== profileId || /[\\/]/.test(profileId)) {
    throw new Error('Chrome profile id is invalid.');
  }
  const root = resolve(userDataDirectory);
  const target = resolve(root, profileId);
  if (target === root || !target.startsWith(`${root}${sep}`)) {
    throw new Error('Chrome profile escaped its user-data directory.');
  }
  return target;
}

function exactTemporaryJob(root: string, jobId: string): string {
  if (!/^[a-zA-Z0-9_-]{8,120}$/.test(jobId)) throw new Error('Import job id is invalid.');
  const base = resolve(root, 'mixdog-browser-import');
  const target = resolve(base, `job-${jobId}`);
  if (!target.startsWith(`${base}${sep}`)) throw new Error('Import job escaped its temporary root.');
  return target;
}

function chromeProfiles(userData: string, localState: ChromeLocalState): BrowserImportProfile[] {
  return Object.entries(localState.profile?.info_cache || {})
    .filter(([profileId]) => {
      try {
        return existsSync(exactProfileDirectory(userData, profileId));
      } catch {
        return false;
      }
    })
    .map(([profileId, value]) => ({
      id: profileId,
      name: String(value?.name || profileId).trim() || profileId,
      ...(String(value?.user_name || '').trim() ? { accountEmail: String(value?.user_name || '').trim() } : {}),
    }))
    .sort((left, right) => left.name.localeCompare(right.name));
}

export class BrowserProfileImportService {
  private readonly historyFile: string;
  private readonly keyStore: AppBoundKeyStore;
  private readonly autoState: CookieAutoImportStateStore;
  private readonly signOutScopes: CookieSignOutScopes;
  private readonly importedCookies: ImportedCookieMarks;
  private readonly keyReuseSupport = new Map<string, boolean>();
  private activeJobId = '';
  private cookieMutations: Promise<unknown> = Promise.resolve();

  constructor(private readonly options: BrowserProfileImportOptions) {
    this.historyFile = join(options.userDataDirectory, 'browser-imported-history.json');
    this.keyStore = new AppBoundKeyStore(
      join(options.userDataDirectory, APP_BOUND_KEY_FILE),
      options.keyEncryption ?? safeStorage
    );
    this.autoState = new CookieAutoImportStateStore(join(options.userDataDirectory, AUTO_STATE_FILE));
    this.signOutScopes = new CookieSignOutScopes(join(options.userDataDirectory, SIGN_OUT_SCOPES_FILE));
    this.importedCookies = new ImportedCookieMarks(
      join(options.userDataDirectory, IMPORTED_COOKIE_MARKS_FILE),
      options.keyEncryption ?? safeStorage
    );
  }

  withCookieMutation<T>(work: () => Promise<T>): Promise<T> {
    const next = this.cookieMutations.then(work);
    this.cookieMutations = next.catch(() => undefined);
    return next;
  }

  withSiteSignOut(site: string, work: () => Promise<number>): Promise<number> {
    return this.withCookieMutation(async () => {
      await this.signOutScopes.add(site);
      return await work();
    });
  }

  /** The record of the latest automatic/manual cookie imports (no secrets). */
  get cookieAutoImportState(): CookieAutoImportStateStore {
    return this.autoState;
  }

  /** Whether a Chrome key is saved for Chrome's current key, and whether the OS can protect one. */
  async savedKeyStatus(): Promise<{ available: boolean; saved: boolean }> {
    const available = this.keyStore.available();
    const blob = await this.currentKeyBinding();
    const key = available && blob ? await this.keyStore.load(blob) : null;
    key?.fill(0);
    return { available, saved: key !== null };
  }

  /** The hash a saved key must be bound to now: Chrome's current `app_bound_encrypted_key`.
   *  Undefined when Chrome has none (older Chrome) or its Local State is not readable. */
  private async currentKeyBinding(): Promise<string | undefined> {
    try {
      return await readAppBoundBlobSha256(join(this.chromeUserData(), 'Local State'));
    } catch {
      // This account has no Chrome profile location: nothing to match a key against.
      return undefined;
    }
  }

  async forgetSavedKey(): Promise<void> {
    await this.keyStore.forget();
  }

  /** Delete everything an import copied out of Chrome: the password vault,
   *  the history list and the backups of cookies an import replaced. */
  async clearImportedData(): Promise<void> {
    if (this.activeJobId) throw new Error('A browser import is running; clear its data after it finishes.');
    const root = this.options.userDataDirectory;
    // The vault's last-good copy and any damaged copy kept aside hold the same passwords.
    // Only a missing directory is empty; any other failure must not report the copies as gone.
    const entries = await readdir(root).catch((error: NodeJS.ErrnoException) => {
      if (error.code === 'ENOENT') return [];
      throw error;
    });
    const vaultCopies = entries.filter(
      (name) => name === 'browser-password-vault.bin.bak' || name.startsWith('browser-password-vault.bin.corrupt-')
    );
    invalidateImportedHistoryCache(this.historyFile);
    await Promise.all([
      rm(join(root, 'browser-password-vault.bin'), { force: true }),
      clearPendingPauses(join(root, 'browser-password-vault.bin')),
      ...vaultCopies.map((name) => rm(join(root, name), { force: true })),
      rm(this.historyFile, { force: true }).finally(() => invalidateImportedHistoryCache(this.historyFile)),
      rm(join(root, 'browser-import-backups'), { recursive: true, force: true }),
      // The saved Chrome key is imported data too; the import record goes with it.
      this.keyStore.forget(),
      this.autoState.clear(),
      this.importedCookies.clear(),
    ]);
    await this.signOutScopes.clear();
  }

  /** Chrome's lock file in the user-data folder this importer reads: it exists exactly while Chrome runs. */
  chromeLockFile(): string {
    return join(this.chromeUserData(), 'lockfile');
  }

  private chromeUserData(): string {
    return this.options.chromeUserDataDirectory || chromeUserDataDirectory();
  }

  private async nativeImporter(item: 'passwords' | 'cookies'): Promise<NativeBrowserImporter | undefined> {
    if (this.options.nativeImporterOverride) return this.options.nativeImporterOverride;
    if (
      (item === 'passwords' && this.options.readNativeCredentials) ||
      (item === 'cookies' && this.options.readNativeCookies)
    ) {
      return { executable: '[test seam]', sha256: '' };
    }
    return await resolvePackagedBrowserImporter({
      isPackaged: app.isPackaged,
      platform: process.platform,
      resourcesPath: process.resourcesPath,
      requestedPath: this.options.nativeImporterPath,
    });
  }

  async sources(): Promise<BrowserImportSource[]> {
    if (process.platform !== 'win32') return [];
    const chromeExecutable = chromeExecutableCandidates(this.options.chromeExecutablePath).find((candidate) =>
      existsSync(candidate)
    );
    const userData = this.chromeUserData();
    const localStatePath = join(userData, 'Local State');
    if (!chromeExecutable || !existsSync(localStatePath)) return [];
    let localState: ChromeLocalState;
    try {
      localState = JSON.parse(await readFile(localStatePath, 'utf8')) as ChromeLocalState;
    } catch {
      // The file system's text names the user's profile path; JSON's quotes the file.
      throw new Error("Chrome's profile list (Local State) could not be read.");
    }
    const profiles = chromeProfiles(userData, localState);
    if (!profiles.length) return [];
    const lastUsed = profiles.find((profile) => profile.id === localState.profile?.last_used);
    const [passwordImporter, cookieImporter] = await Promise.all([
      this.nativeImporter('passwords'),
      this.nativeImporter('cookies'),
    ]);
    const passwordSupport = Boolean(passwordImporter && safeStorage.isEncryptionAvailable());
    const cookieSupport = Boolean(cookieImporter);
    let passwordSupportReason: DesktopBrowserImportUnsupportedReason | undefined;
    if (!passwordImporter) passwordSupportReason = 'password-importer-missing';
    else if (!safeStorage.isEncryptionAvailable()) passwordSupportReason = 'credential-encryption-unavailable';
    const cookieSupportReason: DesktopBrowserImportUnsupportedReason | undefined = !cookieImporter
      ? 'cookie-importer-missing'
      : undefined;
    return [
      {
        id: CHROME_SOURCE_ID,
        name: 'Google Chrome',
        profiles,
        ...(lastUsed ? { lastUsedProfileId: lastUsed.id } : {}),
        supports: {
          passwords: passwordSupport,
          cookies: cookieSupport,
          history: true,
        },
        supportReasons: {
          ...(passwordSupportReason ? { passwords: passwordSupportReason } : {}),
          ...(cookieSupportReason ? { cookies: cookieSupportReason } : {}),
        },
        ...(passwordSupportReason ? { passwordSupportReason } : {}),
        // Left out, a prompt is taken for possible.
        mayPrompt: await this.mayPrompt(cookieImporter).catch(() => undefined),
      },
    ];
  }

  /** What may raise the elevated helper's prompt now: whatever Chrome's App-Bound key locks, but the cookies a saved
   *  key opens. */
  private async mayPrompt(
    cookieImporter: NativeBrowserImporter | undefined
  ): Promise<Partial<Record<BrowserImportItem, boolean>>> {
    const locked = (await this.currentKeyBinding()) !== undefined;
    const opened =
      locked &&
      cookieImporter !== undefined &&
      (this.options.readNativeCookies !== undefined || (await this.importerReusesKeys(cookieImporter))) &&
      (await this.savedKeyStatus()).saved;
    return { passwords: locked, cookies: locked && !opened };
  }

  async searchHistory(query: string, limit = HISTORY_SEARCH_LIMIT): Promise<BrowserHistoryEntry[]> {
    const normalized = query.trim().toLowerCase();
    if (!normalized) return [];
    try {
      const entries = await readCachedImportedHistory(this.historyFile);
      return entries
        .filter(
          (entry) => entry.url.toLowerCase().includes(normalized) || entry.title.toLowerCase().includes(normalized)
        )
        .slice(0, Math.max(1, Math.min(30, Math.trunc(limit))));
    } catch {
      return [];
    }
  }

  async credentialSuggestions(url: string): Promise<BrowserCredentialSuggestion[]> {
    const origin = secureOrigin(url);
    if (!origin) return [];
    const credentials = await this.readCredentialVault();
    return credentials
      .filter((credential) => secureOrigin(credential.url) === origin)
      .map((credential) => ({
        id: credential.id,
        label: maskedCredentialLabel(credential.username),
      }))
      .sort((left, right) => left.label.localeCompare(right.label));
  }

  /** Resolve an agent-supplied account (exact username or its masked label)
   *  to the stored login for the page origin. Errors list only masked labels,
   *  so a wrong guess never reveals which usernames the vault holds. */
  async useCredentialByAccount<T>(
    url: string,
    account: string,
    use: (credential: Readonly<BrowserCredentialValue>, id: string) => Promise<T>,
    signal?: AbortSignal
  ): Promise<T> {
    signal?.throwIfAborted();
    const origin = secureOrigin(url);
    if (!origin) throw new Error('Stored credentials are available only on secure HTTPS pages.');
    const wanted = account.trim();
    if (!wanted) throw new Error('savedAccount requires the account name or its masked label.');
    const candidates = (await this.readCredentialVault(signal)).filter(
      (credential) => secureOrigin(credential.url) === origin
    );
    if (!candidates.length) throw new Error(`No stored login for ${origin}.`);
    const matches = candidates.filter(
      (credential) =>
        credential.username.trim().toLowerCase() === wanted.toLowerCase() ||
        maskedCredentialLabel(credential.username) === wanted
    );
    // Usernames that differ only by case are different logins (the vault keeps
    // them apart), so the exact username wins over a case variant of it.
    const exact = matches.filter((credential) => credential.username.trim() === wanted);
    const named = exact.length ? exact : matches;
    // Chrome keeps one row per sign-in URL, so the same account can appear
    // more than once for one origin; identical usernames are one login. The
    // site's other form (`www.` or bare) may hold an older password: the
    // page's own form comes first.
    const usernames = new Set(named.map((credential) => credential.username.trim()));
    const login = named.find((credential) => exactOrigin(credential.url) === exactOrigin(url)) ?? named[0];
    // biome-ignore lint/correctness/useHookAtTopLevel: useCredential is this class's vault method, not a React hook
    if (usernames.size === 1) return await this.useCredential(url, login.id, use, signal);
    const labels = [...new Set(candidates.map((credential) => maskedCredentialLabel(credential.username)))]
      .sort()
      .join(', ');
    throw new Error(
      matches.length
        ? `savedAccount "${wanted}" matches several stored logins for ${origin}; stored: ${labels}`
        : `savedAccount "${wanted}" is not a stored login for ${origin}; stored: ${labels}`
    );
  }

  async useCredential<T>(
    url: string,
    credentialId: string,
    use: (credential: Readonly<BrowserCredentialValue>, id: string) => Promise<T>,
    signal?: AbortSignal
  ): Promise<T> {
    signal?.throwIfAborted();
    const origin = secureOrigin(url);
    if (!origin) throw new Error('Stored credentials are available only on secure HTTPS pages.');
    if (!/^[a-f0-9]{24}$/.test(credentialId)) throw new Error('Stored credential id is invalid.');
    const credential = (await this.readCredentialVault(signal)).find((candidate) => candidate.id === credentialId);
    if (!credential || secureOrigin(credential.url) !== origin) {
      throw new Error('The stored credential does not match the current page origin.');
    }
    signal?.throwIfAborted();
    return await use(
      {
        username: credential.username,
        password: credential.password,
      },
      credential.id
    );
  }

  private async readCredentialVault(signal?: AbortSignal): Promise<StoredBrowserCredential[]> {
    signal?.throwIfAborted();
    const vaultPath = join(this.options.userDataDirectory, 'browser-password-vault.bin');
    if (!existsSync(vaultPath)) return [];
    if (!safeStorage.isEncryptionAvailable()) {
      throw new Error('Credential encryption is unavailable.');
    }
    let parsed: unknown;
    try {
      parsed = await readVaultFile(vaultPath, unsealVault);
      signal?.throwIfAborted();
    } catch {
      signal?.throwIfAborted();
      throw new Error('The stored browser credential vault could not be opened.');
    }
    const entries =
      parsed && typeof parsed === 'object' && Array.isArray((parsed as { credentials?: unknown }).credentials)
        ? (parsed as { credentials: unknown[] }).credentials
        : [];
    if (entries.length > 100_000) throw new Error('Stored browser credential vault is too large.');
    return entries.flatMap((entry) => {
      if (!entry || typeof entry !== 'object') return [];
      const value = entry as Record<string, unknown>;
      const id = String(value.id || '');
      const url = String(value.url || '');
      const username = String(value.username || '');
      const password = String(value.password || '');
      if (!/^[a-f0-9]{24}$/.test(id) || !secureOrigin(url) || !username || !password) return [];
      return [
        {
          id,
          url,
          username,
          password,
          note: typeof value.note === 'string' ? value.note : '',
        },
      ];
    });
  }

  async importProfile(
    request: BrowserImportRequest,
    onProgress: (progress: BrowserImportProgress) => void
  ): Promise<BrowserImportResult> {
    if (this.activeJobId && this.activeJobId !== AUTOMATIC_JOB_ID) {
      throw new Error('Another browser import is already running.');
    }
    const run = () => this.runProfileImport(request, onProgress);
    return request.items.includes('cookies') ? await this.withCookieMutation(run) : await run();
  }

  private async runProfileImport(
    request: BrowserImportRequest,
    onProgress: (progress: BrowserImportProgress) => void
  ): Promise<BrowserImportResult> {
    if (this.activeJobId) throw new Error('Another browser import is already running.');
    this.activeJobId = request.jobId || 'pending';
    try {
      const items = uniqueItems(request.items);
      if (!items.length) throw new Error('Select at least one browser data type to import.');
      const sources = await this.sources();
      const source = sources.find((candidate) => candidate.id === request.sourceId);
      const profile = source?.profiles.find((candidate) => candidate.id === request.profileId);
      if (!source || !profile) throw new Error('The selected Chrome profile is no longer available.');
      for (const item of items) {
        if (!source.supports[item]) throw new Error(`${item} import is unavailable in this build.`);
      }
      requireSensitiveImportApproval({
        hasSensitiveItem: items.includes('passwords') || items.includes('cookies'),
        administratorApproved: request.administratorApproved,
      });
      await (this.options.prepareChromeForImport || prepareChromeForImport)();
      const counts: Record<BrowserImportItem, number> = {
        passwords: 0,
        cookies: 0,
        history: 0,
      };
      const errors: Partial<Record<BrowserImportItem, string>> = {};
      const skipped: Partial<Record<BrowserImportItem, number>> = {};
      for (const item of items) onProgress({ jobId: request.jobId, item, state: 'running' });
      // Passwords and cookies both drive the elevated helper over a single
      // fixed-name pipe, so items must run sequentially. Running them together
      // makes the second helper launch collide on the pipe (first_pipe_instance)
      // and fail, dropping only the second item of a combined import.
      for (const item of items) {
        try {
          let count: number;
          let left = 0;
          if (item === 'cookies') {
            const outcome = await this.importCookies(profile.id);
            count = outcome.imported;
            left = skippedCookies(outcome.skipped);
          } else if (item === 'history') count = await this.importHistory(profile.id, request.jobId);
          else count = await this.importPasswords(profile.id);
          counts[item] = count;
          if (left) skipped[item] = left;
          onProgress({ jobId: request.jobId, item, state: 'completed', count, ...(left ? { skipped: left } : {}) });
        } catch (error) {
          if (error instanceof CookieImportError) counts[item] = error.imported;
          const message = cleanError(error);
          errors[item] = message;
          onProgress({ jobId: request.jobId, item, state: 'failed', count: counts[item], error: message });
        }
      }
      return { jobId: request.jobId, counts, ...(Object.keys(skipped).length ? { skipped } : {}), errors };
    } finally {
      this.activeJobId = '';
    }
  }

  /** One cookie import with no window: for the scheduler, which only calls it
   *  while Chrome is closed. It never launches the elevated helper (no UAC
   *  prompt) and records how it went for the settings page. */
  runAutomaticCookieImport(
    profileId: string,
    stillSelected: () => boolean = () => true
  ): Promise<AutoCookieImportOutcome> {
    return this.withCookieMutation(() => this.importCookiesAutomatically(profileId, stillSelected));
  }

  private async importCookiesAutomatically(
    profileId: string,
    stillSelected: () => boolean
  ): Promise<AutoCookieImportOutcome> {
    if (!stillSelected()) return { state: 'skipped', reason: 'selection-changed' };
    if (this.activeJobId) return { state: 'skipped', reason: 'busy' };
    this.activeJobId = AUTOMATIC_JOB_ID;
    try {
      const source = (await this.sources()).find((candidate) => candidate.id === CHROME_SOURCE_ID);
      // The bound profile only; there is no "first profile" fallback, which could change with a rename.
      if (!profileId || !source?.profiles.some((profile) => profile.id === profileId) || !source.supports.cookies) {
        throw new Error('The selected Chrome profile is no longer available for cookie import.');
      }
      // Same Cookies database as at the last successful import: nothing new to
      // read, and importing would only overwrite cookies the app refreshed since.
      const identity = await this.cookieStoreIdentity(profileId);
      if (identity !== undefined && (await this.autoState.read()).importedStores?.[profileId] === identity) {
        return { state: 'skipped', reason: 'unchanged' };
      }
      const outcome = await this.importCookies(profileId, stillSelected);
      if (!outcome) return { state: 'skipped', reason: 'selection-changed' };
      return { state: 'imported', count: outcome.imported };
    } catch (error) {
      return await this.recordAutomaticFailure(profileId, error);
    } finally {
      this.activeJobId = '';
      // Housekeeping only: a leftover snapshot is harmless and the next run prunes again.
      await this.pruneAutomaticBackups().catch(() => undefined);
    }
  }

  private async recordAutomaticFailure(profileId: string, error: unknown): Promise<AutoCookieImportOutcome> {
    if (error instanceof SavedKeyUnavailableError) {
      await this.autoState.updateProfile(profileId, { needsManualImport: true, lastError: undefined });
      return { state: 'needs-manual-import' };
    }
    // Chrome opened after the process check: not a failure, the next run retries.
    if (errorMessage(error) === NATIVE_FAILURE.chromeRunning) return { state: 'skipped', reason: 'chrome-running' };
    const message = cleanError(error);
    await this.autoState.updateProfile(profileId, { lastError: message });
    return { state: 'failed', error: message };
  }

  private async pruneAutomaticBackups(): Promise<void> {
    const directory = join(this.options.userDataDirectory, 'browser-import-backups');
    const names = (await readdir(directory).catch(() => [] as string[]))
      .filter((name) => /^cookies-auto-\d+-/.test(name))
      .sort();
    await Promise.all(
      names.slice(0, -AUTOMATIC_BACKUPS_KEPT).map((name) => rm(join(directory, name), { force: true }))
    );
  }

  /** Stat-only identity of the profile's Cookies database; undefined when it cannot be told. */
  private async cookieStoreIdentity(profileId: string): Promise<string | undefined> {
    try {
      return await cookieStoreIdentity(exactProfileDirectory(this.chromeUserData(), profileId));
    } catch {
      return undefined;
    }
  }

  private importCookies(profileId: string): Promise<CookieImportOutcome>;
  private importCookies(profileId: string, stillSelected: () => boolean): Promise<CookieImportOutcome | undefined>;
  private async importCookies(
    profileId: string,
    stillSelected?: () => boolean
  ): Promise<CookieImportOutcome | undefined> {
    const automatic = stillSelected !== undefined;
    const blocked = automatic ? signOutCookieMatcher(await this.signOutScopes.read()) : undefined;
    // Measured before the read: a change made while reading shows up at the next run.
    const identity = await this.cookieStoreIdentity(profileId);
    const report = parseBrowserCookieReport(await this.readCookieReport(profileId, automatic));
    if (stillSelected && !stillSelected()) return undefined;
    if (report.appBoundKey) {
      const grant = report.appBoundKey;
      // Drop the report's reference so the key text is not kept for the rest of the import.
      delete report.appBoundKey;
      await this.keepAppBoundKey(grant);
    }
    const encryption = this.options.keyEncryption ?? safeStorage;
    const cookieJar = typeof this.options.cookieJar === 'function' ? this.options.cookieJar() : this.options.cookieJar;
    const partitionSession =
      typeof this.options.partition === 'function' ? this.options.partition() : this.options.partition;
    const partition = { cookies: cookieJar || partitionSession.cookies };
    // Manual import is explicit consent for this run only. It does not
    // release the block for future automatic imports from any profile.
    const cookies = blocked ? report.cookies.filter((cookie) => !blocked(cookie.domain)) : report.cookies;
    const backup: Parameters<typeof importBrowserCookies>[2] = async (existing) => {
      if (!encryption.isEncryptionAvailable()) {
        throw new Error('Credential encryption is unavailable; cookie import was not started.');
      }
      const backupDirectory = join(this.options.userDataDirectory, 'browser-import-backups');
      await mkdir(backupDirectory, { recursive: true });
      await writeFile(
        join(backupDirectory, `cookies-${automatic ? 'auto-' : ''}${Date.now()}-${randomUUID()}.bin`),
        encryption.encryptString(JSON.stringify({ version: 1, cookies: existing })),
        { mode: 0o600, flag: 'wx' }
      );
    };
    const marks = await this.importedCookies.read();
    const brought: CookieScope[] = [];
    let outcome: CookieImportOutcome | undefined;
    try {
      outcome = stillSelected
        ? await importBrowserCookies(partition, cookies, backup, report.failures, stillSelected, marks, brought)
        : await importBrowserCookies(partition, cookies, backup, report.failures, undefined, marks, brought);
    } finally {
      // A partial import wrote cookies too; a mark that is lost only makes later automatic runs leave its cookie alone.
      await this.importedCookies.write(marks).catch(() => undefined);
      if (brought.length) this.options.onSignInsImported?.({ cookies: brought, automatic });
    }
    if (!outcome) return undefined;
    // Status for the settings page; failing to write it must not undo an import that worked.
    // Without the database's identity, the next automatic run comes back for the sites this one left alone.
    const storeIdentity = outcome.leftForNextRun ? undefined : identity;
    await this.autoState.recordImport(profileId, outcome, storeIdentity).catch(() => undefined);
    // Only a key that is saved now proves the next run can read this profile without a prompt.
    if ((await this.savedKeyStatus().catch(() => undefined))?.saved) {
      await this.autoState.markReady(profileId).catch(() => undefined);
    }
    return outcome;
  }

  private async readCookieReport(profileId: string, automatic: boolean): Promise<unknown> {
    const importer = await this.nativeImporter('cookies');
    if (!importer) throw new Error('The packaged native browser importer is not installed.');
    const read = (route: NativeCookieRoute): Promise<unknown> =>
      this.options.readNativeCookies
        ? this.options.readNativeCookies(profileId, route)
        : this.readNativeCookies(importer, profileId, route);
    if (!this.options.readNativeCookies && !(await this.importerReusesKeys(importer))) {
      // An importer built before key reuse always elevates, so it cannot run unattended.
      if (automatic) throw new Error('The installed browser importer cannot reuse a saved key; update the app.');
      return await read({ allowElevation: true, returnKey: false });
    }
    const blob = await this.currentKeyBinding();
    const saved = blob ? await this.keyStore.load(blob) : null;
    try {
      if (saved) {
        try {
          return await read({ savedKey: saved, allowElevation: false, returnKey: false });
        } catch (error) {
          if (errorMessage(error) !== NATIVE_FAILURE.savedKeyRejected) throw error;
          await this.keyStore.forget();
          if (automatic) throw new SavedKeyUnavailableError();
        }
      }
      return await read({ allowElevation: !automatic, returnKey: !automatic && this.keyStore.available() });
    } catch (error) {
      if (automatic && errorMessage(error) === NATIVE_FAILURE.savedKeyRequired) throw new SavedKeyUnavailableError();
      throw error;
    } finally {
      saved?.fill(0);
    }
  }

  /** Keep a key the elevated unwrap just produced and the importer proved correct. */
  private async keepAppBoundKey(grant: NativeAppBoundKey): Promise<void> {
    const key = Buffer.from(grant.key, 'base64');
    try {
      await this.keyStore.save(grant.blobSha256, key);
    } catch {
      // Only costs the next import another prompt; the cookies themselves were read.
    } finally {
      key.fill(0);
    }
  }

  private async importerReusesKeys(importer: NativeBrowserImporter): Promise<boolean> {
    const known = this.keyReuseSupport.get(importer.sha256);
    if (known !== undefined) return known;
    let supported: boolean;
    try {
      const { stdout } = await execFileAsync(importer.executable, ['capabilities'], {
        windowsHide: true,
        timeout: CAPABILITY_PROBE_TIMEOUT_MS,
        maxBuffer: 4096,
      });
      supported = (JSON.parse(stdout) as { savedAppBoundKey?: unknown }).savedAppBoundKey === 1;
    } catch (error) {
      const failure = error as { code?: unknown; killed?: unknown; signal?: unknown };
      if (typeof failure.code !== 'number' || failure.killed || failure.signal) throw error;
      supported = false;
    }
    this.keyReuseSupport.set(importer.sha256, supported);
    return supported;
  }

  private async readNativeCookies(
    importer: NativeBrowserImporter,
    profileId: string,
    route: NativeCookieRoute
  ): Promise<unknown> {
    const args = ['import-cookies', '--browser', 'chrome', '--profile', profileId, '--json'];
    if (route.savedKey) args.push('--v20-key-stdin');
    if (!route.allowElevation) args.push('--no-elevation');
    if (route.returnKey) args.push('--return-v20-key');
    return await readEncryptedChildJson(importer.executable, args, importer.sha256, undefined, route.savedKey);
  }

  private async importHistory(profileId: string, jobId: string): Promise<number> {
    const sourceProfile = exactProfileDirectory(this.chromeUserData(), profileId);
    const sourceHistory = join(sourceProfile, 'History');
    if (!existsSync(sourceHistory)) return 0;
    const jobRoot = exactTemporaryJob(this.options.temporaryDirectory, `${jobId}-history`);
    return await importChromeHistory(sourceHistory, jobRoot, this.historyFile);
  }

  private async importPasswords(profileId: string): Promise<number> {
    const nativeImporter = await this.nativeImporter('passwords');
    if (!nativeImporter) {
      throw new Error('The packaged native password importer is not installed.');
    }
    if (!safeStorage.isEncryptionAvailable()) {
      throw new Error('Credential encryption is unavailable.');
    }
    const output = this.options.readNativeCredentials
      ? await this.options.readNativeCredentials(profileId)
      : await readEncryptedChildJson(
          nativeImporter.executable,
          ['import-passwords', '--browser', 'chrome', '--profile', profileId, '--json'],
          nativeImporter.sha256
        );
    if (!Array.isArray(output)) throw new Error('Native password importer returned an invalid result.');
    if (output.length > 100_000) throw new Error('Native password importer returned too many credentials.');
    const entries = output
      .map((entry) => entry as NativeCredential)
      .filter(
        (entry) =>
          typeof entry.url === 'string' && typeof entry.username === 'string' && typeof entry.password === 'string'
      )
      .map((entry) => ({
        url: String(entry.url),
        username: String(entry.username),
        password: String(entry.password),
        note: typeof entry.note === 'string' ? entry.note : '',
        ...(typeof entry.lastUsedAt === 'number' && entry.lastUsedAt > 0 ? { lastUsedAt: entry.lastUsedAt } : {}),
      }));
    // Merge, never replace: a login Chrome no longer has stays, and a login
    // saved from a chat or 설정 keeps everything but its password.
    return await new CredentialVault({ userDataDirectory: this.options.userDataDirectory }).mergeImport(
      'chrome',
      entries
    );
  }
}

export function defaultNativeBrowserImporterPath(): string {
  return nativeBrowserImporterPath({
    isPackaged: app.isPackaged,
    platform: process.platform,
    resourcesPath: process.resourcesPath,
    cwd: process.cwd(),
  });
}
