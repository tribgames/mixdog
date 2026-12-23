import { stat } from 'node:fs/promises';
import { basename, dirname, join } from 'node:path';
import {
  cookiePartitionKey,
  CookieStorageError,
  isBrowserInternalCookiePartition,
  storedCookieSetDetails,
  type BrowserCookie,
  type BrowserCookieJar,
  type BrowserCookieSetDetails,
  type CookieScope,
} from './cookie-jar';
import { cookieKey, cookieMark, cookieSite, ownSignInGuard } from './profile-import-own-cookies';

/** Identity of the Cookies database the native importer reads for a profile
 *  (`Network/Cookies`, else the legacy `Cookies`), from file stats alone: size
 *  and modification time of the database and of a `-wal` or `-journal` beside
 *  it, which can hold changes the main file does not yet show. Undefined when
 *  the database is missing. */
export async function cookieStoreIdentity(profileDirectory: string): Promise<string | undefined> {
  const statsOf = (path: string): Promise<string | undefined> =>
    stat(path).then(
      (info) => `${info.mtimeMs}:${info.size}`,
      () => undefined
    );
  let database = join(profileDirectory, 'Network', 'Cookies');
  let main = await statsOf(database);
  if (main === undefined) {
    database = join(profileDirectory, 'Cookies');
    main = await statsOf(database);
  }
  if (main === undefined) return undefined;
  const [wal, journal] = await Promise.all([statsOf(`${database}-wal`), statsOf(`${database}-journal`)]);
  return [basename(dirname(database)), main, wal ?? '-', journal ?? '-'].join('|');
}

export interface BrowserImportCookie {
  name?: unknown;
  value?: unknown;
  domain?: unknown;
  path?: unknown;
  expires?: unknown;
  httpOnly?: unknown;
  secure?: unknown;
  session?: unknown;
  sameSite?: unknown;
  partitionKey?: unknown;
}

interface NativeCookieImportFailures {
  decryption: number;
  domainMismatch: number;
  invalidEncoding: number;
  invalidPartition: number;
}

/** A freshly unwrapped App-Bound key the importer was asked to hand back. */
export interface NativeAppBoundKey {
  key: string;
  blobSha256: string;
}

interface NativeCookieImportReport {
  version: 2;
  sourceCount: number;
  expired: number;
  cookies: BrowserImportCookie[];
  failures: NativeCookieImportFailures;
  appBoundKey?: NativeAppBoundKey;
}

const FAILURE_KEYS = ['decryption', 'domainMismatch', 'invalidEncoding', 'invalidPartition'] as const;
const MAX_COOKIES = 1_000_000;

function validAppBoundKey(value: unknown): value is NativeAppBoundKey {
  if (!value || typeof value !== 'object') return false;
  const { key, blobSha256 } = value as Partial<NativeAppBoundKey>;
  return (
    // Shape only (32 bytes = 43 base64 characters and one pad): decoding here
    // would make a key copy that nothing wipes. The one decode is keepAppBoundKey's.
    typeof key === 'string' &&
    /^[A-Za-z0-9+/]{43}=$/.test(key) &&
    typeof blobSha256 === 'string' &&
    /^[0-9a-f]{64}$/.test(blobSha256)
  );
}

/** Require source accounting: an old array-only helper cannot prove completeness. */
export function parseBrowserCookieReport(output: unknown): NativeCookieImportReport {
  if (Array.isArray(output)) {
    throw new Error('The native cookie importer must be updated; its report cannot account for skipped cookies.');
  }
  if (!output || typeof output !== 'object') {
    throw new Error('Native cookie importer returned an invalid report.');
  }
  const report = output as Partial<NativeCookieImportReport>;
  const { failures } = report;
  const count = (value: unknown): value is number =>
    typeof value === 'number' && Number.isSafeInteger(value) && value >= 0 && value <= MAX_COOKIES;
  if (
    report.version !== 2 ||
    !count(report.sourceCount) ||
    !count(report.expired) ||
    !Array.isArray(report.cookies) ||
    report.cookies.length > MAX_COOKIES ||
    !failures ||
    typeof failures !== 'object' ||
    !FAILURE_KEYS.every((key) => count(failures[key])) ||
    report.cookies.some((cookie) => !cookie || typeof cookie !== 'object' || Array.isArray(cookie)) ||
    (report.appBoundKey !== undefined && !validAppBoundKey(report.appBoundKey))
  ) {
    throw new Error('Native cookie importer returned an invalid report.');
  }
  const failed = FAILURE_KEYS.reduce((sum, key) => sum + failures[key], 0);
  if (report.sourceCount !== report.cookies.length + failed + report.expired) {
    throw new Error('Native cookie importer returned inconsistent source counts.');
  }
  return report as NativeCookieImportReport;
}

/** Why a cookie that Chrome's database gave up intact is not in the built-in
 *  browser: its value is not text, its partition has no form here, the row is
 *  malformed, or the browser refused to set it. */
export type CookieSkipReason = 'encoding' | 'partition' | 'malformed' | 'refused';

export interface CookieImportOutcome {
  imported: number;
  skipped: Record<CookieSkipReason, number>;
  /** Set when an automatic import left a site alone only because it changed here meanwhile. */
  leftForNextRun?: true;
}

export function skippedCookies(skipped: CookieImportOutcome['skipped']): number {
  return Object.values(skipped).reduce((sum, count) => sum + count, 0);
}

/** Cookies that should have come over were lost: Chrome's data did not decrypt
 *  or verify, or the destination's storage failed. */
export class CookieImportError extends Error {
  constructor(
    readonly imported: number,
    readonly failed: number,
    readonly skipped: number,
    sourceFailures?: NativeCookieImportFailures
  ) {
    const detail = sourceFailures
      ? ` Source failures: ${sourceFailures.decryption} decryption, ${sourceFailures.domainMismatch} domain integrity.`
      : '';
    super(
      `Cookie import incomplete: ${imported} imported, ${failed} failed, ${skipped} skipped.${detail} Existing cookies were not cleared. Sign-in has not been verified.`
    );
  }
}

function sameSite(value: unknown): Electron.CookiesSetDetails['sameSite'] {
  switch (String(value || '').toLowerCase()) {
    case 'strict':
      return 'strict';
    case 'lax':
      return 'lax';
    case 'none':
    case 'no_restriction':
      return 'no_restriction';
    default:
      return 'unspecified';
  }
}

/** A source cookie the jar can be asked to store, under the domain Chrome keeps it by. */
type StorableCookie = Required<Pick<BrowserCookieSetDetails, 'url' | 'name' | 'value' | 'path' | 'httpOnly'>> &
  BrowserCookieSetDetails & { storedDomain: string };

/** `url` with its host exactly as given, or '' for a host that is no plain host name. */
function cookieUrl(host: string, path: string): string {
  const url = `https://${host}${path}`;
  return URL.canParse(url) && new URL(url).hostname === host.toLowerCase() ? url : '';
}

/** The cookie to store, why it cannot be, or nothing for one that is left out as a matter of course. */
function storableCookie(
  cookie: BrowserImportCookie,
  supportsPartitions: boolean
): StorableCookie | CookieSkipReason | undefined {
  const { name = '', value, domain, path = '/', expires } = cookie;
  if (typeof name !== 'string' || typeof value !== 'string' || typeof domain !== 'string') return 'malformed';
  if (typeof path !== 'string' || !path.startsWith('/')) return 'malformed';
  // Import is a privileged local operation, not an HTTP response. Use a
  // trustworthy registration URL even for non-Secure cookies; otherwise
  // Chromium refuses valid overlapping Secure/non-Secure source cookies.
  // The cookie's own Secure attribute remains unchanged.
  const url = cookieUrl(domain.replace(/^\./, ''), path);
  if (!url) return 'malformed';
  const isSession = cookie.session === true || (cookie.session === undefined && expires === undefined);
  if (!isSession) {
    if (typeof expires !== 'number' || !Number.isFinite(expires)) return 'malformed';
    // Expired cookies cannot authenticate and must not become session cookies.
    if (expires <= Date.now() / 1000) return undefined;
  }
  let partitionKey: ReturnType<typeof cookiePartitionKey>;
  try {
    // These cookies belong to Chrome's own UI, not to a web browsing
    // context in this app. Exclude normally without widening their scope.
    if (isBrowserInternalCookiePartition(cookie.partitionKey)) return undefined;
    partitionKey = cookiePartitionKey(cookie.partitionKey);
  } catch {
    return 'partition';
  }
  if (partitionKey && !supportsPartitions) return 'partition';
  return {
    storedDomain: domain,
    url,
    name,
    value,
    // Supplying domain, even without a leading dot, makes a domain cookie.
    ...(domain.startsWith('.') ? { domain } : {}),
    path,
    secure: cookie.secure === true,
    httpOnly: cookie.httpOnly === true,
    sameSite: sameSite(cookie.sameSite),
    ...(!isSession ? { expirationDate: expires as number } : {}),
    ...(partitionKey ? { partitionKey } : {}),
  };
}

const sourceRow = ({ storedDomain, ...cookie }: StorableCookie) => ({ ...cookie, domain: storedDomain });

const cookieScope = ({ domain, path, secure, partitionKey }: ReturnType<typeof sourceRow>): CookieScope => ({
  domain,
  hostOnly: !domain.startsWith('.'),
  path,
  secure,
  partitionKey,
});

/** The sites whose cookies change here from now on. The import's own writes are
 *  reported too, known by Chrome's value: a page storing that same value changes
 *  nothing either. */
function watchChangedSites(jar: BrowserCookieJar, source: readonly StorableCookie[]) {
  const valueKey = ({ domain, name, value }: Pick<BrowserCookie, 'domain' | 'name' | 'value'>) =>
    JSON.stringify([domain, name, value]);
  const sites = new Set<string>();
  const written = new Set(source.map((cookie) => valueKey(sourceRow(cookie))));
  const stop = jar.watch?.((cookie, removed) => {
    if (removed || !written.has(valueKey(cookie))) sites.add(cookieSite(cookie));
  });
  return { sites, stop };
}

/** The old importer widened host-only cookies to .host. Electron's URL/name
 *  removal can also remove other matching paths or parents: the exact live
 *  cookies are kept in memory and restored. */
async function removeWidenedHostCookie(
  jar: BrowserCookieJar,
  target: { url: string; name: string; partitionKey: ReturnType<typeof cookiePartitionKey> },
  widenedKey: string
): Promise<void> {
  const { url, name, partitionKey } = target;
  const matching = await jar.get({ url, name, partitionKey: partitionKey ?? null });
  try {
    await jar.remove(url, name, partitionKey);
    for (const entry of matching) {
      if (cookieKey(entry) !== widenedKey) await jar.set(storedCookieSetDetails(entry));
    }
  } catch (error) {
    for (const entry of matching) await jar.set(storedCookieSetDetails(entry));
    throw error;
  }
}

export function importBrowserCookies(
  partition: { cookies: BrowserCookieJar },
  cookies: BrowserImportCookie[],
  backup: (cookies: BrowserCookie[]) => Promise<void>,
  sourceFailures?: NativeCookieImportFailures,
  stillSelected?: undefined,
  marks?: Set<string>,
  brought?: CookieScope[]
): Promise<CookieImportOutcome>;
export function importBrowserCookies(
  partition: { cookies: BrowserCookieJar },
  cookies: BrowserImportCookie[],
  backup: (cookies: BrowserCookie[]) => Promise<void>,
  sourceFailures: NativeCookieImportFailures,
  stillSelected: () => boolean,
  marks?: Set<string>,
  brought?: CookieScope[]
): Promise<CookieImportOutcome | undefined>;
/** Preserve host-only identity, including Chromium's mandatory __Host- rules.
 * With a source lease (an automatic import), only write while selected, leave
 * every sign-in made here alone, before the run (ownSignInGuard) or during it
 * (watchChangedSites), and never run legacy cleanup: an existing domain cookie
 * may have been restored deliberately. `marks` (the cookies here that an import
 * wrote) is brought up to date in place; `brought` gains where each stored
 * cookie is sent, however the import ends: for an automatic import only one
 * that was new or had another value. */
export async function importBrowserCookies(
  partition: { cookies: BrowserCookieJar },
  cookies: BrowserImportCookie[],
  backup: (cookies: BrowserCookie[]) => Promise<void>,
  sourceFailures?: NativeCookieImportFailures,
  stillSelected?: () => boolean,
  marks: Set<string> = new Set(),
  brought: CookieScope[] = []
): Promise<CookieImportOutcome | undefined> {
  const skipped: CookieImportOutcome['skipped'] = {
    encoding: sourceFailures?.invalidEncoding ?? 0,
    partition: sourceFailures?.invalidPartition ?? 0,
    malformed: 0,
    refused: 0,
  };
  const storable: StorableCookie[] = [];
  for (const cookie of cookies) {
    const plan = storableCookie(cookie, partition.cookies.supportsPartitions === true);
    if (typeof plan === 'string') skipped[plan] += 1;
    else if (plan) storable.push(plan);
  }
  const changed = stillSelected ? watchChangedSites(partition.cookies, storable) : undefined;
  try {
    const existing = await partition.cookies.get({});
    // Persist an OS-encrypted recovery snapshot before any changes.
    await backup(existing);
    if (stillSelected && !stillSelected()) return undefined;
    const held = new Set(existing.map(cookieMark));
    for (const mark of marks) if (!held.has(mark)) marks.delete(mark);
    const values = new Map(existing.map((cookie) => [cookieKey(cookie), cookie.value]));
    const existingKeys = new Set(values.keys());
    const sourceKeys = new Set(storable.map((cookie) => cookieKey(sourceRow(cookie))));
    const keepsOwn = stillSelected ? ownSignInGuard(existing, storable.map(sourceRow), marks) : () => false;
    let imported = 0;
    let failed = (sourceFailures?.decryption ?? 0) + (sourceFailures?.domainMismatch ?? 0);
    let leftForNextRun = false;
    for (const cookie of storable) {
      if (stillSelected && !stillSelected()) {
        if (imported) await partition.cookies.flushStore();
        return undefined;
      }
      const row = sourceRow(cookie);
      if (keepsOwn(row)) continue;
      if (changed?.sites.has(cookieSite(row))) {
        leftForNextRun = true;
        continue;
      }
      const { storedDomain, ...details } = cookie;
      let asked = false;
      try {
        if (!stillSelected && details.domain === undefined) {
          const wrongDomainKey = cookieKey({ ...row, domain: `.${storedDomain}` });
          if (!sourceKeys.has(wrongDomainKey) && existingKeys.has(wrongDomainKey)) {
            const { url, name, partitionKey } = details;
            await removeWidenedHostCookie(partition.cookies, { url, name, partitionKey }, wrongDomainKey);
          }
        }
        asked = true;
        await partition.cookies.set(details);
        marks.add(cookieMark(row));
        if (!stillSelected || values.get(cookieKey(row)) !== row.value) brought.push(cookieScope(row));
        imported += 1;
      } catch (error) {
        // Raw Chromium errors may contain cookie values; report only counts.
        // Only an answer about this very cookie makes it a skipped one.
        if (asked && !(error instanceof CookieStorageError)) skipped.refused += 1;
        else failed += 1;
      }
    }
    await partition.cookies.flushStore();
    if (failed) throw new CookieImportError(imported, failed, skippedCookies(skipped), sourceFailures);
    return { imported, skipped, ...(leftForNextRun ? { leftForNextRun } : {}) };
  } finally {
    changed?.stop?.();
  }
}
