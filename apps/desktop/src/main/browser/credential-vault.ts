/** The saved-login vault: one sealed file (`browser-password-vault.bin`) in the `{ version: 1, credentials }`
 *  format the Chrome import wrote, so older vaults keep opening; fields added since are optional. One login per
 *  HTTPS site (secureOrigin) and exact username. Passwords and authenticator keys never leave this process: listings
 *  carry only the site, the username and masked labels. */
import { createHash } from 'node:crypto';
import { existsSync } from 'node:fs';
import { join, resolve } from 'node:path';
import { app, safeStorage } from 'electron';
import { getDomain } from 'tldts';

import {
  addPendingPause,
  clearPendingPauses,
  readPendingPauses,
  readVaultFile,
  writeVaultFile,
} from './credential-vault-file';
import { parseTotpSecret, totpCode } from './totp';
import { noticeSecretStorageFailure, noticingSafeStorage } from './secret-storage-notice';

export const VAULT_FILE_NAME = 'browser-password-vault.bin';

export type VaultLoginSource = 'chat' | 'manual' | 'chrome' | 'csv';
const SOURCES: readonly VaultLoginSource[] = ['chat', 'manual', 'chrome', 'csv'];

export interface VaultLoginEntry {
  origin: string;
  username: string;
  password: string;
  source: VaultLoginSource;
  totpSecret?: string;
}

/** An account auto sign-in may use, with a masked label. `ambiguous`: the
 *  page's identifier fits this and other logins that differ only by username
 *  case, none exactly, so no one of them may be picked by guessing. */
export interface VaultSignInAccount {
  id: string;
  label: string;
  ambiguous?: true;
}

/** An import row (Chrome or a CSV file): the saved page address, the login,
 *  and optionally an authenticator key the export carried. */
export interface VaultImportEntry {
  url: string;
  username: string;
  password: string;
  note?: string;
  totpSecret?: string;
  /** When Chrome last used the login (ms since the Unix epoch; its last change
   *  or creation when it never used it); a re-import raises the stored date, never lowers it. */
  lastUsedAt?: number;
}

/** A saved login as listings show it: no password, no authenticator key. */
export interface VaultLoginSummary {
  id: string;
  origin: string;
  username: string;
  hasPassword: boolean;
  hasTotp: boolean;
  source: VaultLoginSource;
  note: string;
  /** False after the site was signed out here: the agent no longer signs in by itself. */
  autoSignIn: boolean;
}

/** An edit from 설정 › 인증 관리. A blank password keeps the saved one; a blank
 *  authenticator key removes it, an absent one keeps it. */
export interface VaultLoginUpdate {
  origin?: string;
  username?: string;
  password?: string;
  totpSecret?: string;
  note?: string;
}

interface StoredVaultLogin {
  id: string;
  /** The HTTPS address it was saved for (an origin, or a Chrome sign-in URL). */
  url: string;
  username: string;
  password: string;
  note: string;
  source: VaultLoginSource;
  totpSecret?: string;
  /** False once the site was signed out here; auto sign-in skips it until a save. */
  autoSignIn: boolean;
  /** When it was last saved or re-saved (ms); metadata, never the secret. */
  savedAt?: number;
  /** When auto sign-in or an explicit `savedAccount` fill last signed in with
   *  it (ms); metadata, never the secret. */
  lastUsedAt?: number;
  /** When Chrome last used it, from the import (ms); metadata, never the secret. */
  chromeUsedAt?: number;
}

/** When the login was last used or saved (ms): the latest of its own use, its
 *  save and Chrome's last use of it. 0 when none is known. */
function recency(login: StoredVaultLogin): number {
  return Math.max(login.lastUsedAt ?? 0, login.savedAt ?? 0, login.chromeUsedAt ?? 0);
}

/** `scheme://host[:port]` of an HTTPS URL with no credentials; '' otherwise. */
export function exactOrigin(value: string): string {
  try {
    const url = new URL(value);
    if (url.protocol !== 'https:' || url.username || url.password) return '';
    return url.origin;
  } catch {
    return '';
  }
}

/** The site whose saved logins an HTTPS page may use: its exact origin, with
 *  `www.` dropped in front of a registrable domain (public suffix list, private
 *  suffixes included), so `example.com` and `www.example.com` are one site. Only
 *  for matching logins: a page is bound and shown by exactOrigin. */
export function secureOrigin(value: string): string {
  const origin = exactOrigin(value);
  if (!origin.startsWith('https://www.')) return origin;
  const bare = new URL(origin).hostname.slice('www.'.length);
  return getDomain(bare, { allowPrivateDomains: true }) === bare ? origin.replace('www.', '') : origin;
}

/** The logins of `origin`'s site. When a username is saved for both of the
 *  site's forms, only the one of the page's own form. */
function loginsFor(logins: readonly StoredVaultLogin[], origin: string): StoredVaultLogin[] {
  const site = secureOrigin(origin);
  if (!site) return [];
  const own = exactOrigin(origin);
  const onSite = logins.filter((login) => secureOrigin(login.url) === site);
  const ownNames = new Set(onSite.filter((login) => exactOrigin(login.url) === own).map((login) => login.username));
  return onSite.filter((login) => exactOrigin(login.url) === own || !ownNames.has(login.username));
}

/** A login's masked display label: the first and last visible character with
 *  the rest hidden, the host kept on an email. The agent never sees more. */
export function maskedCredentialLabel(username: string): string {
  const value = username.trim();
  if (!value) return '저장된 계정';
  const at = value.lastIndexOf('@');
  if (at > 0 && at < value.length - 1) {
    const local = value.slice(0, at);
    const masked = local.length < 3 ? `${local[0] || ''}•••` : `${local[0]}•••${local.at(-1)}`;
    return `${masked}@${value.slice(at + 1)}`;
  }
  if (value.length < 3) return '저장된 계정';
  return `${value[0]}•••${value.at(-1)}`;
}

function loginId(url: string, username: string): string {
  return createHash('sha256').update(`${url}\0${username}`).digest('hex').slice(0, 24);
}

/** A stored or entered text, verbatim: no length is imposed on a credential,
 *  so what was saved is exactly what is read back and written again. */
function field(value: unknown): string {
  return typeof value === 'string' ? value : '';
}

function parseSource(value: unknown): VaultLoginSource {
  return SOURCES.includes(value as VaultLoginSource) ? (value as VaultLoginSource) : 'chrome';
}

const unsealVault = noticingSafeStorage((sealed: Buffer): string => safeStorage.decryptString(sealed));

const vaultLocks = new Map<string, Promise<unknown>>();

function withVaultLock<T>(key: string, work: () => Promise<T>): Promise<T> {
  const previous = vaultLocks.get(key) ?? Promise.resolve();
  const result = previous.then(work, work);
  const tail = result.then(
    () => undefined,
    () => undefined
  );
  vaultLocks.set(key, tail);
  void tail.then(() => {
    if (vaultLocks.get(key) === tail) vaultLocks.delete(key);
  });
  return result;
}

type Seal = (plaintext: string) => Buffer;
type Unseal = (sealed: Buffer) => string;

export interface CredentialVaultOptions {
  userDataDirectory: string;
  /** Test seam: the keychain that seals and opens the file; safeStorage by default. */
  seal?: Seal;
  unseal?: Unseal;
}

export class CredentialVault {
  private readonly file: string;
  /** The per-path transaction queue key: the resolved absolute file path. */
  private readonly lockKey: string;
  private readonly seal: Seal;
  private readonly unseal: Unseal;
  /** The default keychain enforces OS encryption availability; a test seam does not. */
  private readonly usesSafeStorage: boolean;

  constructor(options: CredentialVaultOptions) {
    this.file = join(options.userDataDirectory, VAULT_FILE_NAME);
    this.lockKey = resolve(this.file);
    this.usesSafeStorage = !options.seal;
    this.seal = options.seal ?? noticingSafeStorage((plaintext: string) => safeStorage.encryptString(plaintext));
    this.unseal = options.unseal ?? unsealVault;
  }

  /** Run a transaction in this file's queue (shared across instances). */
  private transaction<T>(work: () => Promise<T>): Promise<T> {
    return withVaultLock(this.lockKey, work);
  }

  /** The stored logins, keeping every entry an older vault held. */
  private async load(): Promise<StoredVaultLogin[]> {
    if (!existsSync(this.file)) return [];
    if (this.usesSafeStorage && !safeStorage.isEncryptionAvailable()) {
      noticeSecretStorageFailure();
      throw new Error('Credential encryption is unavailable.');
    }
    let parsed: unknown;
    try {
      parsed = await readVaultFile(this.file, this.unseal);
    } catch {
      throw new Error('The stored browser credential vault could not be opened.');
    }
    // A document that is not the vault's shape must not read as an empty
    // vault: the next save would replace it.
    if (
      parsed !== null &&
      !(typeof parsed === 'object' && Array.isArray((parsed as { credentials?: unknown }).credentials))
    ) {
      throw new Error('The stored browser credential vault could not be opened.');
    }
    const entries = parsed ? (parsed as { credentials: unknown[] }).credentials : [];
    const logins = entries.flatMap((entry) => {
      if (!entry || typeof entry !== 'object') return [];
      const value = entry as Record<string, unknown>;
      const url = field(value.url);
      const username = field(value.username);
      const password = field(value.password);
      if (!/^[a-f0-9]{24}$/.test(String(value.id || '')) || !secureOrigin(url) || !username || !password) return [];
      return [
        {
          id: String(value.id),
          url,
          username,
          password,
          note: field(value.note),
          source: parseSource(value.source),
          ...(field(value.totpSecret) ? { totpSecret: field(value.totpSecret) } : {}),
          autoSignIn: value.autoSignIn !== false,
          ...(Number(value.savedAt) > 0 ? { savedAt: Number(value.savedAt) } : {}),
          ...(Number(value.lastUsedAt) > 0 ? { lastUsedAt: Number(value.lastUsedAt) } : {}),
          ...(Number(value.chromeUsedAt) > 0 ? { chromeUsedAt: Number(value.chromeUsedAt) } : {}),
        },
      ];
    });
    return this.foldPendingPauses(logins);
  }

  /** Applies the pauses recorded while the vault could not be opened to the
   *  logins just read, seals them into the vault and drops the record. */
  private async foldPendingPauses(logins: StoredVaultLogin[]): Promise<StoredVaultLogin[]> {
    const recorded = await readPendingPauses(this.file);
    // Which sites were signed out cannot be told: refuse, as for a damaged vault.
    // Clearing the imported data (the vault and this record) is the way out.
    if (!recorded) throw new Error('The stored browser credential vault could not be opened.');
    const pending = new Set(recorded.map(secureOrigin));
    if (!pending.size) return logins;
    let changed = false;
    for (const login of logins) {
      if (login.autoSignIn && pending.has(secureOrigin(login.url))) {
        login.autoSignIn = false;
        changed = true;
      }
    }
    if (changed) await this.save(logins);
    await clearPendingPauses(this.file);
    return logins;
  }

  private async save(logins: StoredVaultLogin[]): Promise<void> {
    const credentials = logins.map((login) => ({
      id: login.id,
      url: login.url,
      username: login.username,
      password: login.password,
      note: login.note,
      source: login.source,
      ...(login.totpSecret ? { totpSecret: login.totpSecret } : {}),
      ...(login.autoSignIn === false ? { autoSignIn: false } : {}),
      ...(login.savedAt ? { savedAt: login.savedAt } : {}),
      ...(login.lastUsedAt ? { lastUsedAt: login.lastUsedAt } : {}),
      ...(login.chromeUsedAt ? { chromeUsedAt: login.chromeUsedAt } : {}),
    }));
    await writeVaultFile(this.file, this.seal(JSON.stringify({ version: 1, credentials })), this.unseal);
  }

  private static summary(login: StoredVaultLogin): VaultLoginSummary {
    return {
      id: login.id,
      origin: exactOrigin(login.url),
      username: login.username,
      hasPassword: Boolean(login.password),
      hasTotp: Boolean(login.totpSecret),
      source: login.source,
      note: login.note,
      autoSignIn: login.autoSignIn,
    };
  }

  /** Every saved login, newest origins first, with no secrets. */
  list(): Promise<VaultLoginSummary[]> {
    return this.transaction(() => this.listCore());
  }

  private async listCore(): Promise<VaultLoginSummary[]> {
    return (await this.load())
      .map((login) => CredentialVault.summary(login))
      .sort((a, b) => a.origin.localeCompare(b.origin) || a.username.localeCompare(b.username));
  }

  /** The accounts auto sign-in may use for `origin`: masked labels, and only
   *  logins with a password that were not signed out here. */
  accountsFor(origin: string): Promise<Array<{ id: string; label: string }>> {
    return this.transaction(() => this.accountsForCore(origin));
  }

  private async accountsForCore(origin: string): Promise<Array<{ id: string; label: string }>> {
    return loginsFor(await this.load(), origin)
      .filter((login) => login.password && login.autoSignIn)
      .map((login) => ({ id: login.id, label: maskedCredentialLabel(login.username) }))
      .sort((a, b) => a.label.localeCompare(b.label));
  }

  /** The accounts auto sign-in may use for `origin`, the one to use first:
   *  the account whose username is the identifier `prefilled` on the page
   *  (exact first; case-insensitive for an email), then the one used or saved
   *  most recently — the latest of its auto sign-in or `savedAccount` use, its
   *  save and Chrome's own last use of an imported login (a later entry of the
   *  file ties). When no username is exactly the identifier and two or more distinct usernames
   *  equal it ignoring case (any identifier, email or not), those accounts
   *  come first, marked `ambiguous`: the page does not say which one, and the
   *  caller must not pick. Masked labels only. */
  preferredAccountsFor(origin: string, prefilled = ''): Promise<VaultSignInAccount[]> {
    return this.transaction(async () => {
      const typed = prefilled.trim();
      const folded = (username: string) =>
        Boolean(typed) && username !== typed && username.toLowerCase() === typed.toLowerCase();
      const accounts = loginsFor(await this.load(), origin)
        .map((login, index) => ({ login, index }))
        .filter(({ login }) => login.password && login.autoSignIn);
      const variants = new Set(
        accounts.filter(({ login }) => folded(login.username)).map(({ login }) => login.username)
      );
      const ambiguous = variants.size > 1 && !accounts.some(({ login }) => login.username === typed);
      // The exact username first; an email also matches ignoring case, after it.
      const sameness = (username: string) => {
        if (!typed) return 0;
        if (username === typed) return 2;
        return folded(username) && (ambiguous || typed.includes('@')) ? 1 : 0;
      };
      return accounts
        .map((account) => ({ ...account, match: sameness(account.login.username) }))
        .sort((a, b) => b.match - a.match || recency(b.login) - recency(a.login) || b.index - a.index)
        .map(({ login, match }) => ({
          id: login.id,
          label: maskedCredentialLabel(login.username),
          ...(ambiguous && match === 1 ? { ambiguous: true as const } : {}),
        }));
    });
  }

  /** The current one-time code of login `id` on `origin`'s site from its stored
   *  authenticator key; '' without a key, for another site, or a bad key.
   *  Made here and handed to the host's fill only. */
  totpCodeFor(id: string, origin: string, nowMs: number = Date.now()): Promise<string> {
    return this.transaction(async () => {
      const wanted = secureOrigin(origin);
      const login = (await this.load()).find((candidate) => candidate.id === id);
      if (!wanted || !login?.totpSecret || secureOrigin(login.url) !== wanted) return '';
      try {
        return totpCode(parseTotpSecret(login.totpSecret), nowMs);
      } catch {
        return '';
      }
    });
  }

  /** Record that login `id` just signed in: auto sign-in, or an explicit
   *  `savedAccount` fill the form took. */
  markUsed(id: string): Promise<void> {
    return this.transaction(async () => {
      const logins = await this.load();
      const login = logins.find((candidate) => candidate.id === id);
      if (!login) return;
      login.lastUsedAt = Date.now();
      await this.save(logins);
    });
  }

  /** Save one login (site+username, exactly, is one entry): its password,
   *  source and authenticator key are replaced, note kept unless the entry is
   *  new, and the auto sign-in pause is cleared. */
  upsert(entry: VaultLoginEntry): Promise<void> {
    return this.transaction(() => this.upsertCore(entry));
  }

  private async upsertCore(entry: VaultLoginEntry): Promise<void> {
    const logins = await this.load();
    upsertInto(logins, entry);
    await this.save(logins);
  }

  /** Merge an import (Chrome or CSV) into the vault: the same site+username
   *  (exactly) has its password and note replaced, takes Chrome's last-use date
   *  when the import carries a newer one than is stored, and keeps everything else; new logins are
   *  added. A row of the site's other form that Chrome used before the login was last used or saved
   *  leaves its password alone. The vault is never wiped first. Returns how many
   *  were stored. */
  mergeImport(source: VaultLoginSource, entries: readonly VaultImportEntry[]): Promise<number> {
    return this.transaction(() => this.mergeImportCore(source, entries));
  }

  private async mergeImportCore(source: VaultLoginSource, entries: readonly VaultImportEntry[]): Promise<number> {
    const logins = await this.load();
    const index = new Map<string, StoredVaultLogin>();
    const add = (login: StoredVaultLogin) => {
      index.set(`${exactOrigin(login.url)}\0${login.username}`, login);
      const siteKey = `${secureOrigin(login.url)}\0${login.username}`;
      if (!index.has(siteKey)) index.set(siteKey, login);
    };
    logins.forEach(add);
    let stored = 0;
    for (const entry of entries) {
      const origin = exactOrigin(entry.url);
      const username = field(entry.username).trim();
      const password = field(entry.password);
      if (!origin || !username || !password) continue;
      const totpSecret = entry.totpSecret ? normalizeTotpSecret(entry.totpSecret) : undefined;
      const usedAt = Math.max(0, Number(entry.lastUsedAt ?? 0));
      let login = index.get(`${origin}\0${username}`) ?? index.get(`${secureOrigin(origin)}\0${username}`);
      if (!login) {
        login = {
          id: loginId(entry.url, username),
          url: entry.url,
          username,
          password,
          note: field(entry.note),
          source,
          ...(totpSecret ? { totpSecret } : {}),
          autoSignIn: true,
        };
        logins.push(login);
        add(login);
      } else if (exactOrigin(login.url) === origin || !usedAt || usedAt >= recency(login)) {
        login.password = password;
        login.note = field(entry.note) || login.note;
        login.source = source;
        if (totpSecret) login.totpSecret = totpSecret;
      }
      // Chrome keeps one row per sign-in URL, so one login may arrive twice: the later date wins.
      if (usedAt) login.chromeUsedAt = Math.max(login.chromeUsedAt ?? 0, usedAt);
      stored += 1;
    }
    await this.save(logins);
    return stored;
  }

  /** Edit a saved login. A blank password keeps the stored one; a blank
   *  authenticator key removes it, an absent one keeps it. */
  update(id: string, patch: VaultLoginUpdate): Promise<void> {
    return this.transaction(() => this.updateCore(id, patch));
  }

  private async updateCore(id: string, patch: VaultLoginUpdate): Promise<void> {
    const logins = await this.load();
    const login = logins.find((candidate) => candidate.id === id);
    if (!login) throw new Error('The saved login no longer exists.');
    const saved = exactOrigin(login.url);
    const origin = patch.origin !== undefined ? exactOrigin(patch.origin) : saved;
    if (!origin) throw new Error('A saved login needs an HTTPS site.');
    const username = patch.username !== undefined ? field(patch.username).trim() : login.username;
    if (!username) throw new Error('A saved login needs a username.');
    const moved = origin !== saved || username !== login.username;
    const credentialResaved = patch.password !== undefined && patch.password.trim() !== '';
    if (credentialResaved) login.password = field(patch.password);
    if (!login.password) throw new Error('A saved login needs a password.');
    if (patch.note !== undefined) login.note = field(patch.note);
    if (patch.totpSecret !== undefined) {
      const totpSecret = patch.totpSecret ? normalizeTotpSecret(patch.totpSecret) : '';
      if (totpSecret) login.totpSecret = totpSecret;
      else delete login.totpSecret;
    }
    login.url = origin;
    login.username = username;
    const nextId = loginId(origin, username);
    const taken = (candidate: StoredVaultLogin) =>
      (nextId !== login.id && candidate.id === nextId) ||
      (moved && candidate.username === username && secureOrigin(candidate.url) === secureOrigin(origin));
    if (logins.some((candidate) => candidate !== login && taken(candidate))) {
      throw new Error('A login for that site and username already exists.');
    }
    login.id = nextId;
    // Re-saving the credential (a new password) is an explicit intent to use
    // it, so it re-enables auto sign-in; a note-only edit leaves the sign-out
    // pause as it is.
    if (credentialResaved) {
      login.autoSignIn = true;
      login.savedAt = Date.now();
    }
    await this.save(logins);
  }

  /** 설정 › 인증 관리's add/edit: an id edits in place (a blank password keeps
   *  the saved one), no id creates a 직접 추가 login with its optional note. */
  saveManual(input: {
    id?: string;
    origin: string;
    username: string;
    password?: string;
    totpSecret?: string;
    note?: string;
  }): Promise<void> {
    return this.transaction(() => this.saveManualCore(input));
  }

  private async saveManualCore(input: {
    id?: string;
    origin: string;
    username: string;
    password?: string;
    totpSecret?: string;
    note?: string;
  }): Promise<void> {
    if (input.id) {
      await this.updateCore(input.id, {
        origin: input.origin,
        username: input.username,
        password: input.password,
        totpSecret: input.totpSecret,
        note: input.note,
      });
      return;
    }
    if (!input.password) throw new Error('A saved login needs a password.');
    // The password and the note go into the login the upsert produced (an
    // imported one keeps its URL-derived id) and are written together.
    const logins = await this.load();
    const login = upsertInto(logins, {
      origin: input.origin,
      username: input.username,
      password: input.password,
      source: 'manual',
      ...(input.totpSecret ? { totpSecret: input.totpSecret } : {}),
    });
    if (input.note) login.note = field(input.note);
    await this.save(logins);
  }

  /** Delete a saved login by id; true when one was removed. */
  remove(id: string): Promise<boolean> {
    return this.transaction(() => this.removeCore(id));
  }

  private async removeCore(id: string): Promise<boolean> {
    const logins = await this.load();
    const next = logins.filter((login) => login.id !== id);
    if (next.length === logins.length) return false;
    await this.save(next);
    return true;
  }

  /** Stop auto sign-in for every login of `origin`'s site (a sign-out here): the
   *  password stays, but the agent no longer signs straight back in. */
  pauseOrigin(origin: string): Promise<void> {
    return this.transaction(() => this.pauseOriginCore(origin));
  }

  private async pauseOriginCore(origin: string): Promise<void> {
    const wanted = secureOrigin(origin) || secureOrigin(`https://${String(origin).trim()}`);
    if (!wanted) return;
    // Without OS encryption the vault cannot be opened (so auto sign-in cannot
    // use it now), but it may be later: record the pause, origin only, and fold
    // it in when the vault next opens. A missing vault has nothing to pause.
    if (this.usesSafeStorage && !safeStorage.isEncryptionAvailable()) {
      noticeSecretStorageFailure();
      if (existsSync(this.file)) await addPendingPause(this.file, wanted);
      return;
    }
    const logins = await this.load();
    let changed = false;
    for (const login of logins) {
      if (secureOrigin(login.url) === wanted && login.autoSignIn) {
        login.autoSignIn = false;
        changed = true;
      }
    }
    if (changed) await this.save(logins);
  }
}

function upsertInto(logins: StoredVaultLogin[], entry: VaultLoginEntry): StoredVaultLogin {
  const origin = exactOrigin(entry.origin);
  if (!origin) throw new Error('A saved login needs an HTTPS site.');
  const username = field(entry.username).trim();
  const password = field(entry.password);
  if (!username || !password) throw new Error('A saved login needs a username and a password.');
  if (!SOURCES.includes(entry.source)) throw new Error('A saved login needs a known source.');
  const totpSecret = entry.totpSecret ? normalizeTotpSecret(entry.totpSecret) : undefined;
  const existing = loginsFor(logins, origin).find((login) => login.username === username);
  if (existing) {
    existing.password = password;
    existing.source = entry.source;
    existing.autoSignIn = true;
    existing.savedAt = Date.now();
    if (entry.totpSecret !== undefined) {
      if (totpSecret) existing.totpSecret = totpSecret;
      else delete existing.totpSecret;
    }
    return existing;
  }
  const login: StoredVaultLogin = {
    id: loginId(origin, username),
    url: origin,
    username,
    password,
    note: '',
    source: entry.source,
    ...(totpSecret ? { totpSecret } : {}),
    autoSignIn: true,
    savedAt: Date.now(),
  };
  logins.push(login);
  return login;
}

/** Reject a saved authenticator key that is neither valid base32 nor a usable
 *  otpauth:// address, so a bad key never lands in the vault. */
function normalizeTotpSecret(value: string): string {
  const text = String(value).trim();
  if (!text) return '';
  parseTotpSecret(text);
  return text;
}

let defaultVault: CredentialVault | null = null;
function vault(): CredentialVault {
  if (!defaultVault) defaultVault = new CredentialVault({ userDataDirectory: app.getPath('userData') });
  return defaultVault;
}

// The contract other agents call. Passwords and authenticator keys go in here
// and never come back out: only masked labels and the no-secret summary do.

export function upsertVaultLogin(entry: VaultLoginEntry): Promise<void> {
  return vault().upsert(entry);
}

export function vaultAutoSignInAccounts(origin: string, prefilled = ''): Promise<VaultSignInAccount[]> {
  return vault().preferredAccountsFor(origin, prefilled);
}

export function vaultTotpCode(id: string, origin: string): Promise<string> {
  return vault().totpCodeFor(id, origin);
}

export function markVaultLoginUsed(id: string): Promise<void> {
  return vault().markUsed(id);
}
