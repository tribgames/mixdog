import type { WebContentsView, Cookie, CookiesSetDetails, Session } from 'electron';

import { registrableHost } from './linked-sign-in';

export interface BrowserCookiePartitionKey {
  topLevelSite: string;
  hasCrossSiteAncestor: boolean;
}

export interface BrowserCookie extends Cookie {
  partitionKey?: BrowserCookiePartitionKey;
}

export interface BrowserCookieSetDetails extends CookiesSetDetails {
  partitionKey?: BrowserCookiePartitionKey;
}

interface BrowserCookieFilter {
  url?: string;
  name?: string;
  /** null selects only unpartitioned cookies; omission selects every partition. */
  partitionKey?: BrowserCookiePartitionKey | null;
}

export interface BrowserCookieJar {
  readonly supportsPartitions?: boolean;
  get(filter: BrowserCookieFilter): Promise<BrowserCookie[]>;
  set(details: BrowserCookieSetDetails): Promise<void>;
  remove(url: string, name: string, partitionKey?: BrowserCookiePartitionKey): Promise<void>;
  removeExact?(cookie: BrowserCookie): Promise<void>;
  flushStore(): Promise<void>;
  /** Reports each new cookie value and each removal, made by a page or through
   *  this jar, until the returned function is called. */
  watch?(listener: (cookie: BrowserCookie, removed: boolean) => void): () => void;
}

/** One cookie-storage CDP command; past this the target is torn down and re-attached. */
const COOKIE_COMMAND_TIMEOUT_MS = 10_000;

const CHROME_SAME_SITE: Partial<Record<string, 'no_restriction' | 'lax' | 'strict'>> = {
  None: 'no_restriction',
  Lax: 'lax',
  Strict: 'strict',
};
const CDP_SAME_SITE: Partial<Record<string, 'None' | 'Lax'>> = { no_restriction: 'None', lax: 'Lax' };

export function storedCookieSetDetails(cookie: BrowserCookie): BrowserCookieSetDetails {
  if (!cookie.domain) throw new Error('Stored cookie has no domain.');
  const host = cookie.domain.replace(/^\./, '');
  return {
    url: `https://${host}${cookie.path || '/'}`,
    name: cookie.name,
    value: cookie.value,
    ...(!cookie.hostOnly ? { domain: cookie.domain } : {}),
    path: cookie.path || '/',
    secure: cookie.secure,
    httpOnly: cookie.httpOnly,
    sameSite: cookie.sameSite,
    ...(!cookie.session ? { expirationDate: cookie.expirationDate } : {}),
    ...(cookie.partitionKey ? { partitionKey: cookiePartitionKey(cookie.partitionKey) } : {}),
  };
}

function parseCookiePartition(value: unknown): { key: BrowserCookiePartitionKey; site: URL } | undefined {
  if (value === undefined) return undefined;
  if (!value || typeof value !== 'object' || Array.isArray(value)) {
    throw new Error('Cookie partition identity is invalid.');
  }
  const key = value as Partial<BrowserCookiePartitionKey>;
  if (typeof key.topLevelSite !== 'string' || typeof key.hasCrossSiteAncestor !== 'boolean') {
    throw new Error('Cookie partition identity is invalid.');
  }
  let site: URL;
  try {
    site = new URL(key.topLevelSite);
  } catch {
    throw new Error('Cookie partition identity is invalid.');
  }
  return {
    key: { topLevelSite: key.topLevelSite, hasCrossSiteAncestor: key.hasCrossSiteAncestor },
    site,
  };
}

/** Browser-internal UI state is not a portable web-site session. */
export function isBrowserInternalCookiePartition(value: unknown): boolean {
  const parsed = parseCookiePartition(value);
  if (!parsed) return false;
  const { key, site } = parsed;
  return (
    ['chrome:', 'chrome-untrusted:'].includes(site.protocol) &&
    Boolean(site.hostname) &&
    !site.username &&
    !site.password &&
    site.pathname === '' &&
    !site.search &&
    !site.hash &&
    key.topLevelSite === `${site.protocol}//${site.host}`
  );
}

/** Reject an unrepresentable key instead of widening it to an ordinary cookie. */
export function cookiePartitionKey(value: unknown): BrowserCookiePartitionKey | undefined {
  const parsed = parseCookiePartition(value);
  if (!parsed) return undefined;
  const { key, site } = parsed;
  if (!['https:', 'http:'].includes(site.protocol) || site.origin !== key.topLevelSite) {
    throw new Error('Cookie partition identity is invalid.');
  }
  return key;
}

function samePartition(left?: BrowserCookiePartitionKey, right?: BrowserCookiePartitionKey | null): boolean {
  return left?.topLevelSite === right?.topLevelSite && left?.hasCrossSiteAncestor === right?.hasCrossSiteAncestor;
}

/** Where a cookie is sent: nothing of what it holds. */
export type CookieScope = Pick<BrowserCookie, 'domain' | 'hostOnly' | 'path' | 'secure' | 'partitionKey'>;

function covers(cookie: CookieScope, rawUrl: string): boolean {
  const url = new URL(rawUrl);
  const domain = (cookie.domain || '').replace(/^\./, '');
  if (url.hostname !== domain && (cookie.hostOnly || !url.hostname.endsWith(`.${domain}`))) return false;
  if (cookie.secure && url.protocol !== 'https:') return false;
  const path = cookie.path || '/';
  return (
    url.pathname === path ||
    (url.pathname.startsWith(path) && (path.endsWith('/') || url.pathname[path.length] === '/'))
  );
}

/** Whether opening `rawUrl` as a page of its own sends the cookie: a
 *  partitioned one only where that page's site is its partition. No address
 *  (a window opened blank) sends none. */
export function sentToPage(cookie: CookieScope, rawUrl: string): boolean {
  if (!URL.canParse(rawUrl) || !covers(cookie, rawUrl)) return false;
  if (!cookie.partitionKey) return true;
  const { protocol, hostname } = new URL(rawUrl);
  const topLevelSite = `${protocol}//${registrableHost(hostname)}`;
  return samePartition(cookie.partitionKey, { topLevelSite, hasCrossSiteAncestor: false });
}

function matches(cookie: BrowserCookie, filter: BrowserCookieFilter): boolean {
  if (filter.name !== undefined && cookie.name !== filter.name) return false;
  if (filter.partitionKey !== undefined && !samePartition(cookie.partitionKey, filter.partitionKey)) return false;
  return !filter.url || covers(cookie, filter.url);
}

interface ProtocolCookie {
  name: string;
  value: string;
  domain: string;
  path: string;
  secure: boolean;
  httpOnly: boolean;
  session: boolean;
  expires: number;
  sameSite?: 'None' | 'Lax' | 'Strict';
  partitionKey?: BrowserCookiePartitionKey;
  partitionKeyOpaque?: boolean;
}

/** The cookie storage itself failed, whatever cookie was asked for. */
export class CookieStorageError extends Error {}

/** The protocol's answer to a cookie Chromium will not store; any other error is no verdict on the cookie. */
const COOKIE_REFUSED = 'Sanitizing cookie failed';

function fromProtocol(cookie: ProtocolCookie): BrowserCookie {
  const partitionKey = cookiePartitionKey(cookie.partitionKey);
  return {
    name: cookie.name,
    value: cookie.value,
    domain: cookie.domain,
    path: cookie.path,
    hostOnly: !cookie.domain.startsWith('.'),
    secure: cookie.secure,
    httpOnly: cookie.httpOnly,
    session: cookie.session,
    sameSite: CHROME_SAME_SITE[String(cookie.sameSite)] ?? 'unspecified',
    ...(!cookie.session ? { expirationDate: cookie.expires } : {}),
    ...(partitionKey ? { partitionKey } : {}),
  };
}

/**
 * The private, blank target is tied to the supplied Electron Session, never
 * the browser-wide default context or an external Chrome profile. CDP retains
 * partition identity that Electron's cookie API cannot represent.
 */
export function createBrowserCookieJar(
  partition: Session,
  loadView: () => Promise<typeof WebContentsView> = async () => (await import('electron')).WebContentsView
): BrowserCookieJar & { dispose(): Promise<void> } {
  let view: WebContentsView | undefined;
  let ready: Promise<WebContentsView> | undefined;
  let chain: Promise<unknown> = Promise.resolve();
  let disposed = false;
  let generation = 0;

  function closeTarget() {
    generation += 1;
    if (view && !view.webContents.isDestroyed()) view.webContents.close({ waitForBeforeUnload: false });
    view = undefined;
    ready = undefined;
  }

  function target(): Promise<WebContentsView> {
    if (!ready) {
      const expectedGeneration = generation;
      ready = (async () => {
        const View = await loadView();
        if (disposed || generation !== expectedGeneration) throw new Error('Cookie target was closed.');
        const owner = new View({
          webPreferences: { session: partition, sandbox: true, contextIsolation: true, nodeIntegration: false },
        });
        view = owner;
        const contents = owner.webContents;
        if (contents.session !== partition) throw new CookieStorageError('Cookie context ownership mismatch.');
        contents.setWindowOpenHandler(() => ({ action: 'deny' }));
        contents.debugger.attach('1.3');
        await contents.loadURL('about:blank');
        return owner;
      })();
    }
    return ready;
  }

  function send<T>(method: string, params: Record<string, unknown> = {}): Promise<T> {
    const result = chain.then(async () => {
      if (disposed) throw new CookieStorageError('Cookie storage is closed.');
      let timer: NodeJS.Timeout | undefined;
      try {
        return await Promise.race([
          target().then((owner) => owner.webContents.debugger.sendCommand(method, params) as Promise<T>),
          new Promise<never>((_, reject) => {
            timer = setTimeout(
              () => reject(new CookieStorageError('Cookie storage command timed out.')),
              COOKIE_COMMAND_TIMEOUT_MS
            );
          }),
        ]);
      } catch (error) {
        closeTarget();
        if (error instanceof CookieStorageError) throw error;
        // Protocol errors can contain cookie values. Never forward their text.
        const message = `Cookie storage ${method} failed; no automatic retry was performed.`;
        throw (error as Error)?.message === COOKIE_REFUSED ? new Error(message) : new CookieStorageError(message);
      } finally {
        if (timer) clearTimeout(timer);
      }
    });
    const tail = result.then(
      () => undefined,
      () => undefined
    );
    chain = tail;
    void tail.then(() => {
      if (chain !== tail || !view || disposed) return;
      // Sequential cookie imports can reuse the target; an idle jar only needs its partition.
      setImmediate(() => {
        if (chain === tail && !disposed) closeTarget();
      });
    });
    return result;
  }

  async function get(filter: BrowserCookieFilter): Promise<BrowserCookie[]> {
    // Storage.getCookies resolves browser-managed contexts, not Electron's
    // Session contexts, and otherwise silently reads the default partition.
    // The target-scoped Network method retains the exact owning Session.
    const response = await send<{ cookies: ProtocolCookie[] }>('Network.getAllCookies');
    // An opaque partition ends with its page and has no identity to restore a cookie by.
    const cookies = response.cookies.filter((cookie) => !cookie.partitionKeyOpaque);
    return cookies.map(fromProtocol).filter((cookie) => matches(cookie, filter));
  }

  async function removeExact(cookie: BrowserCookie): Promise<void> {
    if (typeof cookie.path !== 'string' || !cookie.path.length) {
      throw new Error('Exact cookie removal requires a path.');
    }
    await send('Network.deleteCookies', {
      domain: cookie.domain,
      path: cookie.path,
      name: cookie.name,
      ...(cookie.partitionKey ? { partitionKey: cookie.partitionKey } : {}),
    });
  }

  return {
    supportsPartitions: true,
    get,
    async set(details) {
      if (disposed) throw new CookieStorageError('Cookie storage is closed.');
      const partitionKey = cookiePartitionKey(details.partitionKey);
      if (!partitionKey) {
        await partition.cookies.set(details);
        return;
      }
      if (details.secure !== true) throw new Error('Partitioned cookies require Secure.');
      const result = await send<{ success: boolean }>('Network.setCookie', {
        url: details.url,
        name: details.name || '',
        value: details.value || '',
        ...(details.domain ? { domain: details.domain } : {}),
        path: details.path || '/',
        secure: true,
        httpOnly: details.httpOnly === true,
        ...(details.expirationDate !== undefined ? { expires: details.expirationDate } : {}),
        ...(details.sameSite && details.sameSite !== 'unspecified'
          ? { sameSite: CDP_SAME_SITE[details.sameSite] ?? 'Strict' }
          : {}),
        partitionKey,
      });
      if (!result.success) throw new Error('Partitioned cookie was not accepted.');
    },
    async remove(url, name, partitionKey) {
      for (const cookie of await get({ url, name, partitionKey: partitionKey ?? null })) {
        await removeExact(cookie);
      }
    },
    removeExact,
    flushStore: () => partition.cookies.flushStore(),
    watch(listener) {
      const changed = (_event: unknown, cookie: Cookie, cause: string, removed: boolean) => {
        // A write over a cookie also reports the old one as removed ('overwrite').
        if (removed ? cause === 'explicit' || cause === 'expired-overwrite' : cause === 'inserted') {
          listener(cookie, removed);
        }
      };
      partition.cookies.on('changed', changed);
      return () => partition.cookies.removeListener('changed', changed);
    },
    async dispose() {
      disposed = true;
      await chain;
      closeTarget();
    },
  };
}
