import { createHash } from 'node:crypto';
import { readFile, rm } from 'node:fs/promises';
import { writeFileAtomicAsync } from '../../../../../src/runtime/shared/atomic-file.mjs';
import type { BrowserCookie } from './cookie-jar';
import { cookieHost } from './cookie-sign-out-scopes';
import { registrableHost } from './linked-sign-in';
import type { KeyEncryption } from './profile-import-key';

type CookieRow = Pick<BrowserCookie, 'domain' | 'name' | 'path' | 'partitionKey'>;
type CookieValueRow = CookieRow & Pick<BrowserCookie, 'value' | 'httpOnly'>;

export function cookieKey({ domain, name, path, partitionKey }: CookieRow): string {
  return JSON.stringify([domain, name, path || '/', partitionKey?.topLevelSite, partitionKey?.hasCrossSiteAncestor]);
}

/** One cookie with the value it holds now, as a digest. */
export function cookieMark(cookie: CookieRow & Pick<BrowserCookie, 'value'>): string {
  return createHash('sha256')
    .update(`${cookieKey(cookie)}\0${cookie.value}`)
    .digest('base64url')
    .slice(0, 22);
}

/** The marks of the cookies here whose value an import wrote, sealed by the OS.
 *  A cookie here without its mark came from a page. */
export class ImportedCookieMarks {
  constructor(
    private readonly file: string,
    private readonly encryption: KeyEncryption
  ) {}

  /** Unreadable marks read as none: every cookie then counts as a page's and is kept. */
  async read(): Promise<Set<string>> {
    try {
      const marks: unknown = JSON.parse(this.encryption.decryptString(await readFile(this.file)));
      return new Set(Array.isArray(marks) ? marks.filter((mark): mark is string => typeof mark === 'string') : []);
    } catch {
      return new Set();
    }
  }

  async write(marks: ReadonlySet<string>): Promise<void> {
    await writeFileAtomicAsync(this.file, this.encryption.encryptString(JSON.stringify([...marks])), { secret: true });
  }

  clear(): Promise<void> {
    return rm(this.file, { force: true });
  }
}

const within = (host: string, parent: string) => host === parent || host.endsWith(`.${parent}`);

export const cookieSite = (cookie: Pick<BrowserCookie, 'domain'>) => registrableHost(cookieHost(cookie.domain));

/**
 * Which of Chrome's cookies an automatic import leaves out, so that it never
 * replaces a sign-in made here. No cookie is judged by its name: a cookie here
 * is this browser's own when no import wrote its value and Chrome's differs.
 *
 * - An own cookie is never overwritten or doubled.
 * - A site with an own HttpOnly cookie that Chrome holds too keeps every cookie
 *   it has, so no session is mixed from two browsers.
 * - Chrome's other cookies still come in when an HttpOnly one is missing here.
 *   A tracking cookie therefore holds only its own place: with it alone, the
 *   sign-in cookies are missing. With none missing the whole site is left out.
 */
export function ownSignInGuard(
  existing: readonly CookieValueRow[],
  source: readonly CookieValueRow[],
  marks: ReadonlySet<string>
): (cookie: CookieValueRow) => boolean {
  const nameKey = (cookie: CookieRow) => cookieKey({ ...cookie, domain: '', path: '' });
  const rows = new Map<string, CookieValueRow[]>();
  for (const cookie of existing) {
    const same = rows.get(nameKey(cookie));
    if (same) same.push(cookie);
    else rows.set(nameKey(cookie), [cookie]);
  }
  const held = (cookie: CookieValueRow): CookieValueRow[] => {
    const host = cookieHost(cookie.domain);
    return (rows.get(nameKey(cookie)) ?? []).filter((row) => {
      const other = cookieHost(row.domain);
      return within(host, other) || within(other, host);
    });
  };
  const own = (cookie: CookieValueRow) =>
    held(cookie).some((row) => row.value !== cookie.value && !marks.has(cookieMark(row)));
  const signedIn = new Set<string>();
  const missing = new Set<string>();
  for (const cookie of source) {
    if (cookie.httpOnly !== true) continue;
    if (own(cookie)) signedIn.add(cookieSite(cookie));
    else if (!held(cookie).length) missing.add(cookieSite(cookie));
  }
  return (cookie) => {
    if (own(cookie)) return true;
    const site = cookieSite(cookie);
    return signedIn.has(site) && (!missing.has(site) || held(cookie).length > 0);
  };
}
