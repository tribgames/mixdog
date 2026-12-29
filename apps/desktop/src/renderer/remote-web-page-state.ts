// The states of a PC page on the phone and every way between them (docs/remote-web-page.md §5 "States").
import { WEB_PAGE_AWAY_LIMIT_MS, WEB_PAGE_START_LIMIT_MS, readWebPageUrl } from '../shared/remote-web-page';
import { isLoopbackWebUrl } from './remote-external-link';
import { currentDeviceId } from './remote-saved-pcs';
import {
  createWebPageClient,
  webPageLane,
  type WebPageClient,
  type WebPageClientEvent,
  type WebPageLane,
} from './remote-web-page-client';
import {
  createWebPageFrames,
  onWebPageReset,
  prepareWebPageHost,
  webPageHost,
  webPageHostMissing,
  webPageHostPath,
  type WebPageFrames,
  type WebPageGo,
} from './remote-web-page-frames';

export const WEB_PAGE_SLOW_MS = 5_000;
/** A page host that lost its worker is started again once; a second loss within this is not another accident. */
const UNSERVED_AGAIN_MS = 30_000;

export type WebPageViewState = 'picture' | 'starting' | 'shown' | 'lost' | 'off';

export interface WebPageView {
  view: WebPageViewState;
  /** `http://<host>:<port>` of the page, and where in it the page is. */
  address: string;
  url: string;
  title: string;
  loading: boolean;
  canGoBack: boolean;
  canGoForward: boolean;
  /** `starting` for longer than usual. */
  slow: boolean;
  /** `picture`, because the page could not open here. */
  notice: boolean;
  /** `notice`: the address the PC lets no page have, which its browser does not open either; '' for any other. */
  refused: string;
  /** An address of another port of the PC that the page asked for. */
  otherPort: string;
  /** An address outside the page that it went to without the person's tap. */
  outside: string;
  /** The address the PC's browser is to open now that the picture is back; '' when the page is over and nothing opens; null once it
   *  was taken, or when the page only stands aside. */
  handoff: string | null;
}

const PICTURE: WebPageView = {
  view: 'picture',
  address: '',
  url: '',
  title: '',
  loading: false,
  canGoBack: false,
  canGoForward: false,
  slow: false,
  notice: false,
  refused: '',
  otherPort: '',
  outside: '',
  handoff: null,
};

export type WebPageController = ReturnType<typeof createWebPageController>;

export function createWebPageController({
  openExternal,
  lane = webPageLane,
  deviceId = currentDeviceId,
}: {
  openExternal(url: string): void;
  lane?: WebPageLane;
  deviceId?(): string;
}) {
  let state = PICTURE;
  const listeners = new Set<() => void>();
  const set = (change: Partial<WebPageView>): void => {
    state = { ...state, ...change };
    for (const listener of [...listeners]) listener();
  };

  let client: WebPageClient | null = null;
  let frames: WebPageFrames | null = null;
  let slot: HTMLElement | null = null;
  let run = 0;
  let opened: (() => void) | null = null;
  let stopWaiting: (() => void) | null = null;
  let unservedAt = Number.NEGATIVE_INFINITY;
  const otherPorts = new Set<number>();
  const timers = new Map<string, ReturnType<typeof setTimeout>>();
  const disarm = (...names: string[]): void => {
    for (const name of names) {
      clearTimeout(timers.get(name));
      timers.delete(name);
    }
  };
  const arm = (name: string, ms: number, then: () => void): void => {
    disarm(name);
    timers.set(name, setTimeout(then, ms));
  };

  /** To the picture stream. `handoff`: what the PC's browser opens, the address of the page when not given. */
  const leave = ({
    notice = false,
    refused = '',
    handoff = state.url,
  }: Partial<Pick<WebPageView, 'notice' | 'refused' | 'handoff'>> = {}): void => {
    if (state.view === 'picture') return;
    run += 1;
    opened = null;
    stopWaiting?.();
    disarm('start', 'slow', 'away');
    client?.dispose();
    client = null;
    frames?.dispose();
    frames = null;
    set({ ...PICTURE, notice, refused, handoff });
  };
  const fail = (): void => leave({ notice: true });
  const toOff = (): void => {
    run += 1;
    disarm('start', 'slow', 'away');
    client?.close();
    set({ view: 'off', loading: false, slow: false, otherPort: '', outside: '' });
  };
  const toLost = (): void => {
    arm('away', WEB_PAGE_AWAY_LIMIT_MS, () => leave());
    set({ view: 'lost' });
  };
  const toShown = (): void => {
    disarm('away');
    set({ view: 'shown' });
  };

  const fromPc = (event: WebPageClientEvent): void => {
    if (event.type === 'opened') {
      opened?.();
      if (state.view === 'lost') toShown();
    } else if (event.type === 'live') {
      if (!event.live && state.view === 'shown') toLost();
      else if (event.live && event.open && state.view === 'lost') toShown();
    } else if (event.type === 'off' || (event.type === 'refused' && event.word === 'off')) toOff();
    else if (event.type !== 'gone' && event.word === 'own')
      leave({ notice: true, refused: state.address, handoff: '' });
    else fail();
  };

  const otherPort = (port: number): void => {
    const own = new URL(state.address);
    if (String(port) === (own.port || '80') || otherPorts.has(port)) return;
    otherPorts.add(port);
    set({ otherPort: `${own.hostname}:${port}` });
  };

  /** Settles once a session says whether its PC shows pages. */
  const session = (): Promise<void> =>
    new Promise((resolve) => {
      const look = (): void => {
        if (lane.offered === null) return;
        stopWaiting?.();
        resolve();
      };
      const off = lane.subscribe({ changed: look, message: () => undefined, data: () => undefined });
      stopWaiting = () => {
        off();
        stopWaiting = null;
      };
      look();
    });

  const start = async (address: string, path: string): Promise<void> => {
    run += 1;
    const mine = run;
    const over = (): boolean => run !== mine;
    disarm('away');
    stopWaiting?.();
    // The page before is over on the PC too: nothing of it reaches this start.
    client?.dispose();
    client = null;
    otherPorts.clear();
    frames?.hide();
    arm('slow', WEB_PAGE_SLOW_MS, () => set({ slow: true }));
    set({ ...PICTURE, view: 'starting', address, url: `${address}${path}`, loading: true });
    arm('start', WEB_PAGE_START_LIMIT_MS, fail);
    const origin = await webPageHost(deviceId());
    if (over()) return;
    if (!origin) return leave();
    if (webPageHostPath(origin, path) === null) return fail();
    frames ??= createWebPageFrames(origin, {
      location: ({ path: at, ...rest }) => {
        if (state.view === 'off') return;
        frames?.name(rest.title);
        set({ ...rest, url: `${state.address}${at}` });
      },
      loading: (loading) => state.view !== 'off' && set({ loading }),
      painted() {
        if (state.view !== 'starting') return;
        disarm('slow');
        set({ slow: false });
        if (lane.live) toShown();
        else toLost();
      },
      outside(url) {
        if (state.view === 'starting') fail();
        else if (isLoopbackWebUrl(url)) {
          // This device and its PC are not the page's to choose from.
          const { port, protocol } = new URL(url);
          otherPort(Number(port || (protocol === 'https:' ? 443 : 80)));
        } else if (navigator.userActivation?.isActive) openExternal(url);
        else set({ outside: url });
      },
      otherPort,
      unserved(at) {
        if (state.view === 'off') return;
        if (Date.now() - unservedAt < UNSERVED_AGAIN_MS) return fail();
        unservedAt = Date.now();
        void start(state.address, at);
      },
      released: () => leave(),
    });
    if (slot && frames.place.parentElement !== slot) slot.append(frames.place);
    const locked = await frames.lock();
    if (over()) return;
    if (!locked) return fail();
    const ready = await prepareWebPageHost(frames, deviceId(), address);
    if (over()) return;
    if (!ready) return fail();
    if (lane.offered === null) {
      // How long the way to the PC takes is no matter of the page.
      disarm('start');
      await session();
      if (over()) return;
      arm('start', WEB_PAGE_START_LIMIT_MS, fail);
    }
    if (!lane.offered) return leave();
    client = createWebPageClient(fromPc, lane);
    const answered = new Promise<void>((resolve) => {
      opened = resolve;
    });
    client.open(address);
    await answered;
    opened = null;
    if (over()) return;
    await frames.link(address, client);
    if (over()) return;
    await frames.show(path);
    if (!over()) disarm('start');
  };

  const gone = (): void => leave({ handoff: null });
  const opens = (url: string): ReturnType<typeof readWebPageUrl> =>
    lane.offered === false || webPageHostMissing() ? null : readWebPageUrl(url);

  return {
    get: (): WebPageView => state,
    /** Whether `url` would open here, as far as is known. */
    opens: (url: string): boolean => opens(url) !== null,
    subscribe(listener: () => void): () => void {
      listeners.add(listener);
      return () => void listeners.delete(listener);
    },
    /** Opens `url` as a page here; false when it is not one to open, and nothing changed. An offer that is not known yet is waited
     *  for. */
    open(url: string): boolean {
      const target = opens(url);
      if (!target) return false;
      unservedAt = Number.NEGATIVE_INFINITY;
      void start(target.address, target.path);
      return true;
    },
    retry(): void {
      const target = readWebPageUrl(state.url);
      if (target) void start(target.address, target.path);
    },
    go(to: WebPageGo): void {
      frames?.go(to);
    },
    leave,
    /** `handoff`, once. */
    takeHandoff(): string | null {
      const { handoff } = state;
      if (handoff !== null) set({ handoff: null });
      return handoff;
    },
    dismiss: (line: 'notice' | 'otherPort' | 'outside'): void =>
      set(line === 'notice' ? { notice: false } : { [line]: '' }),
    openOutside(): void {
      const { outside } = state;
      set({ outside: '' });
      if (outside) openExternal(outside);
    },
    /** Where the page goes on screen. A page that is there is not moved, which would load it again. */
    mount(at: HTMLElement | null): void {
      slot = at;
      if (at && frames && !frames.place.isConnected) at.append(frames.place);
    },
    /** Follows the phone page's own end and that of its pairing; the returned call leaves the page for good. */
    connect(): () => void {
      window.addEventListener('pagehide', gone);
      const offReset = onWebPageReset(gone);
      return () => {
        window.removeEventListener('pagehide', gone);
        offReset();
        gone();
      };
    },
  };
}

let hostOffered = false;
const offerListeners = new Set<() => void>();
let stopOffer: (() => void) | null = null;
const tellOffer = (): void => {
  for (const listener of [...offerListeners]) listener();
};
const lookForOffer = (): void => {
  if (webPageLane.offered && !hostOffered)
    void webPageHost().then((origin) => {
      hostOffered = origin !== null;
      if (hostOffered) tellOffer();
    });
  tellOffer();
};
/** Whether both ends offer pages of the PC, as the menu asks before there is one. */
export const webPageOffer = {
  get: (): boolean => hostOffered && webPageLane.offered === true,
  subscribe(listener: () => void): () => void {
    offerListeners.add(listener);
    stopOffer ??= webPageLane.subscribe({ changed: lookForOffer, message: () => undefined, data: () => undefined });
    lookForOffer();
    return () => {
      offerListeners.delete(listener);
      if (offerListeners.size) return;
      stopOffer?.();
      stopOffer = null;
    };
  },
};
