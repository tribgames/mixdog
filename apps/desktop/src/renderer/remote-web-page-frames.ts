// The page host's two frames in the phone page and all that is said to them (docs/remote-web-page.md §5): the relay's offer, the lock
// that lets one tab at a time have the page host, the boot frame, the page frame and its tickets.
import { FRAME_TAKES_NO_FOCUS } from '../shared/frame-focus';
import type { WebPageCookie } from '../shared/remote-web-page';
import { currentDeviceId } from './remote-saved-pcs';
import type { WebPageClient, WebPageWorkerLink } from './remote-web-page-client';

const LOCK = 'mixdog-web-page';
const LOCK_WAIT_MS = 2_000;
const ADDRESS_KEY = 'mixdog.web-page-address';
const COOKIES_KEY = 'mixdog.web-page-cookies';
/** Chrome keeps no more of one site. */
const MAX_PLACED_COOKIES = 180;
const PAGE_SANDBOX = 'allow-scripts allow-same-origin allow-forms allow-modals allow-downloads';
const PAGE_ALLOW = `autoplay; fullscreen; clipboard-write; ${FRAME_TAKES_NO_FOCUS}`;
const MAX_DEPTH = 64;

interface Offer {
  device: string;
  origin: Promise<string | null>;
  /** The relay answered that it has none. */
  missing: boolean;
}
let offer: Offer | null = null;

/** The page host's origin, when this page's relay offers one. Asked once for each PC of this page, whose cookies the relay then
 *  sets apart; an answer that never came is asked for again. */
export function webPageHost(device = currentDeviceId()): Promise<string | null> {
  if (offer?.device === device) return offer.origin;
  const mine: Offer = {
    device,
    missing: false,
    origin: askOffer(device).then(
      (origin) => {
        mine.missing = origin === null;
        return origin;
      },
      () => {
        if (offer === mine) offer = null;
        return null;
      }
    ),
  };
  offer = mine;
  return mine.origin;
}
export const webPageHostMissing = (): boolean => offer?.missing === true;

async function askOffer(device: string): Promise<string | null> {
  const response = await fetch(`/web-page${device && `?device=${encodeURIComponent(device)}`}`, { cache: 'no-store' });
  if (response.status >= 500) throw new Error(`The relay did not answer (${response.status}).`);
  if (!response.ok) return null;
  const told = (await response.json().catch(() => null)) as { v?: unknown; host?: unknown } | null;
  const host = `page.${location.hostname}`;
  return told?.v === 1 && told.host === host
    ? `${location.protocol}//${host}${location.port && `:${location.port}`}`
    : null;
}

/** A path of the page as its host has it; null for one that leads elsewhere or to the page host's own files. */
export function webPageHostPath(origin: string, path: unknown): string | null {
  if (typeof path !== 'string') return null;
  try {
    const url = new URL(path, `${origin}/`);
    if (url.origin !== origin || /^\/+__mx(?:\/|$)/iu.test(plainPath(url.pathname))) return null;
    return `${url.pathname}${url.search}${url.hash}`;
  } catch {
    return null;
  }
}

function plainPath(path: string): string {
  try {
    return decodeURIComponent(path);
  } catch {
    return path;
  }
}

const mintTicket = (): string =>
  Array.from(crypto.getRandomValues(new Uint8Array(16)), (byte) => byte.toString(16).padStart(2, '0')).join('');

export type WebPageGo = 'back' | 'forward' | 'reload' | 'stop';

/** What the page host's frames say to the phone page, as far as it is not settled here. */
interface WebPageFrameEvents {
  location(at: { path: string; title: string; canGoBack: boolean; canGoForward: boolean }): void;
  loading(on: boolean): void;
  painted(): void;
  outside(url: string): void;
  otherPort(port: number): void;
  unserved(path: string): void;
  /** Another tab of this browser takes the page host. */
  released(): void;
}

type Message = Record<string, unknown> & { t?: unknown };

export type WebPageFrames = ReturnType<typeof createWebPageFrames>;

export function createWebPageFrames(origin: string, on: WebPageFrameEvents) {
  /** Where the page frame lives. The view puts it on screen; the frame inside is never moved, which would load it again. */
  const place = document.createElement('div');
  place.className = 'remote-web-page-place';
  let boot: { host: HTMLElement; frame: HTMLIFrameElement } | null = null;
  let view: HTMLIFrameElement | null = null;
  let client: WebPageClient | null = null;
  let address = '';
  let link: WebPageWorkerLink | null = null;
  let entered = '/';
  let unlock: (() => void) | null = null;
  /** Ends the wait for the lock. */
  const patience = new AbortController();
  let disposed = false;
  let channel: BroadcastChannel | null = null;
  /** What the boot frame is waited on for. */
  let waiting: { t: string; resolve(message: Message): void } | null = null;

  const answer = (t: string): Promise<Message> =>
    new Promise((resolve) => {
      waiting = { t, resolve };
    });
  const say = (window: Window | null | undefined, message: Message, transfer: Transferable[] = []): void =>
    window?.postMessage({ mx: 1, ...message }, origin, transfer);

  /** Whether `source` is the page frame's window or one under it. */
  const below = (source: Window): boolean => {
    const top = view?.contentWindow;
    let at: Window | null = source;
    for (let depth = 0; top && at && depth < MAX_DEPTH; depth += 1) {
      if (at === top) return true;
      if (at === at.parent) return false;
      at = at.parent;
    }
    return false;
  };

  const otherPort = (port: unknown): void => {
    if (view && Number.isInteger(port) && (port as number) >= 1 && (port as number) <= 65_535)
      on.otherPort(port as number);
  };
  const outside = (value: unknown): void => {
    if (!view || typeof value !== 'string') return;
    try {
      const url = new URL(value);
      if (url.protocol === 'http:' || url.protocol === 'https:') on.outside(url.href);
    } catch {
      // Not an address: nothing to open.
    }
  };

  const giveLink = (): void => {
    link?.close();
    const { port1, port2 } = new MessageChannel();
    link = (client as WebPageClient).serveWorker(port1, { outside, otherPort, cookies: placedCookies.keep });
    say(boot?.frame.contentWindow, { t: 'link', address }, [port2]);
  };

  const fromBoot = (message: Message): void => {
    if (message.t === 'need' && link) giveLink();
    else if (waiting && message.t === waiting.t) {
      const { resolve } = waiting;
      waiting = null;
      resolve(message);
    }
  };
  const gate = (source: Window, ticket: unknown): void => {
    const through = link;
    if (!through || typeof ticket !== 'string' || !/^[A-Za-z0-9_-]{16,64}$/u.test(ticket)) return;
    void through.allow(ticket).then(() => {
      if (link === through && below(source)) say(source, { t: 'pass', ticket });
    });
  };
  const fromPageFrame = (message: Message): void => {
    switch (message.t) {
      case 'location': {
        const path = webPageHostPath(origin, message.path);
        if (path === null) return;
        const title = typeof message.title === 'string' ? message.title.slice(0, 300) : '';
        on.location({
          path,
          title,
          canGoBack: message.canGoBack === true,
          canGoForward: message.canGoForward === true,
        });
        return;
      }
      case 'loading':
        on.loading(message.on === true);
        return;
      case 'painted':
        on.painted();
        return;
      case 'outside':
        outside(message.url);
        return;
      case 'unserved': {
        const path = message.path === undefined ? entered : webPageHostPath(origin, message.path);
        if (path !== null) on.unserved(path);
      }
    }
  };
  const onMessage = (event: MessageEvent): void => {
    const message = event.data as Message | null;
    if (event.origin !== origin || typeof message !== 'object' || message?.mx !== 1 || !event.source) return;
    const source = event.source as Window;
    if (boot && source === boot.frame.contentWindow) {
      fromBoot(message);
      return;
    }
    if (!below(source)) return;
    const [port] = event.ports;
    if (message.t === 'gate') gate(source, message.ticket);
    else if (message.t === 'other-port') otherPort(message.port);
    else if (message.t === 'socket' && port) client?.serveSocket(port, message);
    else if (message.t === 'events' && port) client?.serveEvents(port, message);
    else if (source === view?.contentWindow) fromPageFrame(message);
  };
  window.addEventListener('message', onMessage);

  const removeView = (): void => {
    view?.remove();
    view = null;
  };
  const removeBoot = (): void => {
    waiting = null;
    link?.close();
    link = null;
    boot?.host.remove();
    boot = null;
  };

  let locking: Promise<boolean> | null = null;
  const takeLock = async (): Promise<boolean> => {
    if (!navigator.locks || typeof BroadcastChannel !== 'function') return false;
    const talk = new BroadcastChannel(LOCK);
    const take = (options: LockOptions): Promise<boolean> =>
      new Promise((resolve) => {
        navigator.locks
          .request(LOCK, options, (lock) => {
            if (!lock || disposed) return resolve(false);
            return new Promise<void>((release) => {
              unlock = release;
              resolve(true);
            });
          })
          .catch(() => resolve(false));
      });
    let held = await take({ ifAvailable: true });
    if (!held && !disposed) {
      const timer = setTimeout(() => patience.abort(), LOCK_WAIT_MS);
      const taking = take({ signal: patience.signal });
      talk.postMessage('release');
      held = await taking;
      clearTimeout(timer);
    }
    if (!held || disposed) {
      talk.close();
      return false;
    }
    channel = talk;
    talk.onmessage = (event) => event.data === 'release' && on.released();
    return true;
  };

  return {
    place,
    /** Takes the lock of the page host, asking another tab for it. False when it is not free in time. */
    lock(): Promise<boolean> {
      locking ??= takeLock();
      return locking;
    },
    /** A fresh boot frame, and through it the worker; `clear` empties the origin first, `session` this tab's session storage. False
     *  when the browser cannot. */
    async prepare(clear: boolean, session: boolean): Promise<boolean> {
      removeView();
      removeBoot();
      const host = document.createElement('div');
      host.hidden = true;
      const frame = document.createElement('iframe');
      frame.src = `${origin}/__mx/boot.html`;
      // Closed: `window.frames` does not list the frame, so the page cannot reach it.
      host.attachShadow({ mode: 'closed' }).append(frame);
      boot = { host, frame };
      const hello = answer('hello');
      document.body.append(host);
      await hello;
      const prepared = answer('prepared');
      say(frame.contentWindow, { t: 'prepare', clear, session, ...(clear ? { cookies: placedCookies.read() } : {}) });
      const ok = (await prepared).ok === true;
      if (ok && clear) placedCookies.forget();
      return ok;
    },
    /** Gives the worker its port to `to`, the page open on the PC. */
    async link(at: string, to: WebPageClient): Promise<void> {
      address = at;
      client = to;
      const linked = answer('linked');
      giveLink();
      await linked;
    },
    /** The page frame, at `path` of the page; settles once the frame's own navigation met the worker. */
    async show(path: string): Promise<void> {
      const through = link;
      const ticket = mintTicket();
      const [plain, hash = ''] = path.split(/(?=#)/u, 2);
      entered = path;
      await through?.allow(ticket, plain);
      if (!through || link !== through) return;
      const frame = document.createElement('iframe');
      frame.className = 'remote-web-page-frame';
      frame.setAttribute('sandbox', PAGE_SANDBOX);
      frame.referrerPolicy = 'no-referrer';
      frame.allow = PAGE_ALLOW;
      frame.src = `${origin}/__mx/enter/${ticket}${hash}`;
      view = frame;
      const entry = through.entered(ticket);
      place.append(frame);
      await entry;
    },
    /** The page frame goes, and with it all it still says. */
    hide: removeView,
    name(title: string): void {
      if (view) view.title = title;
    },
    go: (to: WebPageGo): void => say(view?.contentWindow, { t: 'go', to }),
    /** Both frames, the lock and every listener go. */
    dispose(): void {
      disposed = true;
      patience.abort();
      window.removeEventListener('message', onMessage);
      removeView();
      removeBoot();
      channel?.close();
      channel = null;
      unlock?.();
      unlock = null;
    },
  };
}

/** The PC and address whose page storage of this kind is of. */
const addressRecord = (storage: () => Storage) => ({
  is(value: string): boolean {
    try {
      return storage().getItem(ADDRESS_KEY) === value;
    } catch {
      return false;
    }
  },
  forget(): void {
    try {
      storage().removeItem(ADDRESS_KEY);
    } catch {
      // Nothing is kept: the next start clears.
    }
  },
  keep(value: string): void {
    try {
      storage().setItem(ADDRESS_KEY, value);
    } catch {
      // Nothing is kept: the next start clears.
    }
  },
});
const lastAddress = addressRecord(() => localStorage);
/** Session storage is each tab's own, and so is the record of it. */
const tabAddress = addressRecord(() => sessionStorage);

/** The cookies the worker was handed that have a path of their own: the boot frame cannot see them, so it is told them. */
const placedCookies = {
  read(): Array<Pick<WebPageCookie, 'name' | 'path'>> {
    try {
      return JSON.parse(localStorage.getItem(COOKIES_KEY) ?? '[]');
    } catch {
      return [];
    }
  },
  keep(set: WebPageCookie[]): void {
    const placed = set.filter(({ path }) => path !== '/');
    if (!placed.length) return;
    const all = new Map(placedCookies.read().map(({ name, path }) => [`${path} ${name}`, { name, path }]));
    for (const { name, path, expires } of placed) {
      all.delete(`${path} ${name}`);
      if (expires === null || expires > Date.now()) all.set(`${path} ${name}`, { name, path });
    }
    try {
      localStorage.setItem(COOKIES_KEY, JSON.stringify([...all.values()].slice(-MAX_PLACED_COOKIES)));
    } catch {
      // No room: they stay behind, as those a script sets do.
    }
  },
  forget(): void {
    try {
      localStorage.removeItem(COOKIES_KEY);
    } catch {
      // Named again at the next clear.
    }
  },
};

/** Readies the page host for `address` of the PC `deviceId`: it is emptied first unless it held that very address last, and this
 *  tab's session storage unless it is of that address. */
export async function prepareWebPageHost(frames: WebPageFrames, deviceId: string, address: string): Promise<boolean> {
  const value = `${deviceId} ${address}`;
  const clear = !lastAddress.is(value);
  const session = clear || !tabAddress.is(value);
  if (clear) lastAddress.forget();
  if (session) tabAddress.forget();
  const ok = await frames.prepare(clear, session);
  if (ok && clear) lastAddress.keep(value);
  if (ok && session) tabAddress.keep(value);
  return ok;
}

const resetListeners = new Set<() => void>();
/** Told when a pairing ends or is made: no page of the PC before it may stay. */
export function onWebPageReset(listener: () => void): () => void {
  resetListeners.add(listener);
  return () => void resetListeners.delete(listener);
}

/** A pairing was made: what the page host keeps is of another. */
export function forgetWebPageAddress(): void {
  lastAddress.forget();
  tabAddress.forget();
  for (const listener of [...resetListeners]) listener();
}

const CLEAR_LIMIT_MS = 10_000;

/** A pairing ended: the page host is emptied now, if the relay answers, and before the next page in any case. */
export async function clearWebPageHost(): Promise<void> {
  forgetWebPageAddress();
  const origin = await webPageHost();
  if (!origin || !document.body) return;
  const nothing = (): void => undefined;
  const frames = createWebPageFrames(origin, {
    location: nothing,
    loading: nothing,
    painted: nothing,
    outside: nothing,
    otherPort: nothing,
    unserved: nothing,
    released: nothing,
  });
  const limit = setTimeout(() => frames.dispose(), CLEAR_LIMIT_MS);
  if (await frames.lock()) await frames.prepare(true, true);
  clearTimeout(limit);
  frames.dispose();
}
