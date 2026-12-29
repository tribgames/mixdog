// The phone's end of a PC page (docs/remote-web-page.md §3): the page opened on the PC, and its streams between the ports of the
// page host's worker and documents and the session to the PC.
import {
  WEB_PAGE_DATA_MORE,
  WEB_PAGE_DATA_TEXT,
  WEB_PAGE_DOWN_CREDIT,
  WEB_PAGE_LOST_LIMIT_MS,
  WEB_PAGE_MAX_EVENT_STREAMS,
  WEB_PAGE_MAX_REQUESTS,
  WEB_PAGE_MAX_SOCKETS,
  WEB_PAGE_SOCKET_MESSAGE_BYTES,
  WEB_PAGE_TYPE,
  WEB_PAGE_UP_CREDIT,
  isWebPageRequest,
  isWebPageSocket,
  readWebPageMessage,
  webPageDataRoom,
  webPageHeaderValue,
  webPageOpen,
  webPageRequestMessage,
  webPageSocketClose,
  webPageSocketMessage,
  type WebPageClosedWord,
  type WebPageCookie,
  type WebPageDesktopMessage,
  type WebPageErrorWord,
  type WebPageRefusedWord,
  type WebPageRequestFields,
} from '../shared/remote-web-page';

/** One session to the PC, as the relay session publishes it. */
export interface WebPageSession {
  send(message: unknown): Promise<unknown>;
  sendData(id: string, flags: number, bytes: Uint8Array): Promise<void>;
}

interface LaneListener {
  changed(): void;
  message(message: NonNullable<ReturnType<typeof readWebPageMessage>>): void;
  data(id: string, flags: number, bytes: Uint8Array): void;
}

/** Where the relay session and the page meet. A session stays here while it is kept without a relay leg: `live` is then false. */
export function createWebPageLane() {
  let session: WebPageSession | null = null;
  let offered = false;
  let live = false;
  const listeners = new Set<LaneListener>();
  const tell = (say: (listener: LaneListener) => void): void => {
    for (const listener of [...listeners]) say(listener);
  };
  const set = (next: WebPageSession | null, offer: boolean, carried: boolean): void => {
    if (session === next && offered === offer && live === carried) return;
    session = next;
    offered = offer;
    live = carried;
    tell((listener) => listener.changed());
  };
  return {
    get session() {
      return session;
    },
    /** The PC of this session shows pages; null while no session says. */
    get offered(): boolean | null {
      return session && offered;
    },
    get live() {
      return live;
    },
    opened: (next: WebPageSession, offer: boolean): void => set(next, offer, true),
    kept(of: WebPageSession): void {
      if (of === session) set(session, offered, false);
    },
    resumed(of: WebPageSession): void {
      if (of === session) set(session, offered, true);
    },
    ended(of: WebPageSession): void {
      if (of === session) set(null, false, false);
    },
    /** Whether `value` was a `web-page` message. */
    receive(of: WebPageSession, value: unknown): boolean {
      const message = readWebPageMessage(value);
      if (message && of === session) tell((listener) => listener.message(message));
      return message !== null;
    },
    receiveData(of: WebPageSession, id: string, flags: number, bytes: Uint8Array): void {
      if (of === session) tell((listener) => listener.data(id, flags, bytes));
    },
    subscribe(listener: LaneListener): () => void {
      listeners.add(listener);
      return () => void listeners.delete(listener);
    },
  };
}

export type WebPageLane = ReturnType<typeof createWebPageLane>;
export const webPageLane = createWebPageLane();

export type WebPageClientEvent =
  | { type: 'opened' }
  | { type: 'refused'; word: WebPageRefusedWord }
  | { type: 'closed'; word: WebPageClosedWord | 'own' }
  /** A relay leg carries the session again, or none does; `open`: the page is open on it. */
  | { type: 'live'; live: boolean; open: boolean }
  /** The PC of a new session shows no pages. */
  | { type: 'gone' }
  /** A document found nothing listening on the port. */
  | { type: 'off' };

type Kind = 'request' | 'events' | 'socket';
const LIMITS: Record<Kind, number> = {
  request: WEB_PAGE_MAX_REQUESTS,
  events: WEB_PAGE_MAX_EVENT_STREAMS,
  socket: WEB_PAGE_MAX_SOCKETS,
};
const DOCUMENTS = new Set(['document', 'iframe', 'frame']);

type Down =
  | Extract<WebPageDesktopMessage, { op: 'head' | 'socket-open' }>
  | { op: 'data'; flags: number; bytes: Uint8Array }
  | { op: 'credit'; bytes: number }
  | { op: 'end' }
  | { op: 'error'; word: WebPageErrorWord | 'lost' }
  | { op: 'socket-close'; code: number; reason: string };

interface Stream {
  readonly id: string;
  readonly kind: Kind;
  readonly dest: string;
  /** Tells the port. */
  readonly tell: (down: Down) => void;
  /** Sends the stream's first message. */
  readonly begin: (stream: Stream) => void;
  /** The body bytes given before it could begin. */
  held: Array<{ flags: number; bytes: Uint8Array } | 'end'>;
  begun: boolean;
  headed: boolean;
  /** Bytes that came and the reader has not taken; bytes sent and the PC has not taken. */
  down: number;
  up: number;
  /** The body bytes a request still announced; the bytes and the kind of a socket's unfinished message. */
  left: number;
  message: { bytes: number; text: number } | null;
  /** The last data record given to the session; null once it went. */
  sending: Promise<void> | null;
  closing: boolean;
  timer: ReturnType<typeof setTimeout> | undefined;
}

export interface WebPageWorkerLink {
  /** The worker serves `ticket` once (as `path`, when it names one); resolves once the worker said so. */
  allow(ticket: string, path?: string): Promise<void>;
  /** Settles once a frame came to the worker with `ticket`. */
  entered(ticket: string): Promise<void>;
  /** The worker lost this port, or another takes its place. */
  close(): void;
}

type Message = Record<string, unknown>;
const messageOf = (event: MessageEvent): Message =>
  typeof event.data === 'object' && event.data !== null ? (event.data as Message) : {};
const bytesOf = (value: unknown): Uint8Array | null => (value instanceof ArrayBuffer ? new Uint8Array(value) : null);
/** Bytes a port takes for itself: what came is a view of its whole record. */
const owned = (bytes: Uint8Array): ArrayBuffer => bytes.slice().buffer as ArrayBuffer;

let minted = 0;

export type WebPageClient = ReturnType<typeof createWebPageClient>;

export function createWebPageClient(on: (event: WebPageClientEvent) => void, lane: WebPageLane = webPageLane) {
  const streams = new Map<string, Stream>();
  let page: { id: string; address: string; open: boolean; session: WebPageSession | null } | null = null;
  let wasLive = lane.live;

  const send = (message: Message): void => {
    void page?.session?.send(message).catch(() => undefined);
  };
  const sendFor = (op: string, id: string, rest: Message = {}): void => send({ type: WEB_PAGE_TYPE, op, id, ...rest });

  const drop = (stream: Stream): void => {
    clearTimeout(stream.timer);
    streams.delete(stream.id);
  };
  const finish = (stream: Stream, down: Down): void => {
    drop(stream);
    stream.tell(down);
  };
  const lose = (stream: Stream): void =>
    finish(
      stream,
      stream.kind === 'socket' ? { op: 'socket-close', code: 1_006, reason: '' } : { op: 'error', word: 'lost' }
    );
  const loseAll = (): void => {
    for (const stream of [...streams.values()]) lose(stream);
  };

  const requestPage = (address: string): void => {
    page = { id: `p${++minted}`, address, open: false, session: lane.session };
    send(webPageOpen(page.id, address, { userAgent: navigator.userAgent, languages: navigator.languages }));
  };
  const close = (reason?: 'protocol'): void => {
    if (!page) return;
    send({ type: WEB_PAGE_TYPE, op: 'close', page: page.id, ...(reason ? { reason } : {}) });
    page = null;
    loseAll();
  };
  const fault = (): void => {
    if (!page) return;
    close('protocol');
    on({ type: 'closed', word: 'protocol' });
  };

  const transmit = (stream: Stream, item: Stream['held'][number]): void => {
    if (item === 'end') {
      const last = stream.sending;
      if (!last) sendFor('end', stream.id);
      else void last.then(() => streams.get(stream.id) === stream && sendFor('end', stream.id));
      return;
    }
    const session = page?.session;
    if (!session) return;
    const room = webPageDataRoom(stream.id);
    let at = 0;
    do {
      const part = item.bytes.subarray(at, at + room);
      at += room;
      const flags = at < item.bytes.byteLength ? item.flags | WEB_PAGE_DATA_MORE : item.flags;
      const sent = session.sendData(stream.id, stream.kind === 'socket' ? flags : 0, part).catch(() => undefined);
      stream.sending = sent;
      void sent.then(() => {
        if (stream.sending === sent) stream.sending = null;
      });
    } while (at < item.bytes.byteLength);
  };
  /** Whether `item` keeps the rules of its stream, which on the PC would end the whole page. */
  const keepsRules = (stream: Stream, item: Stream['held'][number]): boolean => {
    if (item === 'end') return stream.left === 0;
    const size = item.bytes.byteLength;
    stream.up += size;
    if (stream.up > WEB_PAGE_UP_CREDIT) return false;
    if (stream.kind !== 'socket') {
      stream.left -= size;
      return stream.left >= 0;
    }
    const text = item.flags & WEB_PAGE_DATA_TEXT;
    const bytes = (stream.message?.bytes ?? 0) + size;
    if ((stream.message?.text ?? text) !== text || bytes > WEB_PAGE_SOCKET_MESSAGE_BYTES) return false;
    stream.message = item.flags & WEB_PAGE_DATA_MORE ? { bytes, text } : null;
    return true;
  };
  const give = (stream: Stream, item: Stream['held'][number]): void => {
    if (!keepsRules(stream, item)) {
      breakOff(stream);
      return;
    }
    if (stream.begun) transmit(stream, item);
    else stream.held.push(item);
  };
  /** The page side broke the rules of its own stream: that stream ends, the page goes on. */
  const breakOff = (stream: Stream): void => {
    if (stream.begun && stream.kind === 'socket') send(webPageSocketClose(stream.id, 0, ''));
    else if (stream.begun) sendFor('cancel', stream.id);
    lose(stream);
  };

  const begin = (stream: Stream): void => {
    if (stream.begun || !page?.open || !lane.live) return;
    clearTimeout(stream.timer);
    stream.begun = true;
    stream.begin(stream);
    for (const item of stream.held.splice(0)) if (streams.get(stream.id) === stream) transmit(stream, item);
  };
  /** A new stream, sent at once or when the PC is back; null when there are as many as there may be. */
  const add = (kind: Kind, dest: string, tell: Stream['tell'], start: Stream['begin']): Stream | null => {
    let count = 0;
    for (const stream of streams.values()) if (stream.kind === kind) count += 1;
    if (!page || count >= LIMITS[kind]) return null;
    const stream: Stream = {
      id: `w${++minted}`,
      kind,
      dest,
      tell,
      begin: start,
      held: [],
      begun: false,
      headed: false,
      down: 0,
      up: 0,
      left: 0,
      message: null,
      sending: null,
      closing: false,
      timer: undefined,
    };
    stream.timer = setTimeout(() => lose(stream), WEB_PAGE_LOST_LIMIT_MS);
    streams.set(stream.id, stream);
    begin(stream);
    return stream;
  };
  const cancel = (stream: Stream): void => {
    if (streams.get(stream.id) !== stream) return;
    drop(stream);
    if (stream.begun) sendFor('cancel', stream.id);
  };
  const taken = (stream: Stream, bytes: unknown): void => {
    if (streams.get(stream.id) !== stream || !Number.isSafeInteger(bytes)) return;
    const count = bytes as number;
    if (count < 1 || count > stream.down) return;
    stream.down -= count;
    sendFor('credit', stream.id, { bytes: count });
  };

  /** Body bytes of the PC count against the stream's credit; false once the page ended for it. */
  const arrived = (stream: Stream, bytes: number): boolean => {
    stream.down += bytes;
    if (stream.down <= WEB_PAGE_DOWN_CREDIT) return true;
    fault();
    return false;
  };
  const pageMessage = (message: Extract<WebPageDesktopMessage, { page: string }>): void => {
    if (!page || message.page !== page.id) return;
    if (message.op === 'opened') {
      page.open = true;
      for (const stream of [...streams.values()]) begin(stream);
      on({ type: 'opened' });
      return;
    }
    page = null;
    loseAll();
    if (message.op === 'refused') on({ type: 'refused', word: message.word });
    else on({ type: 'closed', word: message.word ?? 'replaced' });
  };
  const streamMessage = (message: Exclude<WebPageDesktopMessage, { page: string }>): void => {
    const stream = streams.get(message.id);
    if (!stream) return;
    const socket = stream.kind === 'socket';
    switch (message.op) {
      case 'credit': {
        const bytes = Math.min(message.bytes, stream.up);
        stream.up -= bytes;
        if (bytes) stream.tell({ op: 'credit', bytes });
        return;
      }
      case 'error': {
        if (socket) {
          fault();
          return;
        }
        finish(stream, message);
        if (message.word === 'own') {
          close();
          on({ type: 'closed', word: 'own' });
        } else if (message.word === 'off' && DOCUMENTS.has(stream.dest)) on({ type: 'off' });
        return;
      }
      case 'head':
        if (socket || stream.headed) {
          fault();
          return;
        }
        if (message.body && !arrived(stream, message.body.byteLength)) return;
        stream.headed = true;
        if (message.end) drop(stream);
        stream.tell(message);
        return;
      case 'end':
        if (socket || !stream.headed) fault();
        else finish(stream, message);
        return;
      case 'socket-open':
        if (!socket || stream.headed) {
          fault();
          return;
        }
        stream.headed = true;
        stream.tell(message);
        return;
      case 'socket-close':
        if (!socket) {
          fault();
          return;
        }
        if (!stream.closing) send(webPageSocketClose(stream.id, message.code, message.reason));
        finish(stream, message);
        return;
    }
  };

  const unsubscribe = lane.subscribe({
    changed() {
      if (page && lane.session !== page.session) {
        const { address } = page;
        page.session = null;
        for (const stream of [...streams.values()]) if (stream.begun) lose(stream);
        if (lane.session && !lane.offered) {
          page = null;
          loseAll();
          on({ type: 'gone' });
        } else if (lane.session) requestPage(address);
        else page.open = false;
      } else if (lane.live) for (const stream of [...streams.values()]) begin(stream);
      if (wasLive === lane.live) return;
      wasLive = lane.live;
      on({ type: 'live', live: wasLive, open: page?.open === true });
    },
    message(message) {
      if (message.op === 'fault') {
        const over = (message.id && !streams.has(message.id)) || (message.page && message.page !== page?.id);
        if (!over) fault();
      } else if ('page' in message) pageMessage(message);
      else streamMessage(message);
    },
    data(id, flags, bytes) {
      const stream = streams.get(id);
      if (!stream) return;
      const known = stream.kind === 'socket' ? WEB_PAGE_DATA_TEXT | WEB_PAGE_DATA_MORE : 0;
      if (!stream.headed || flags & ~known) return fault();
      if (arrived(stream, bytes.byteLength)) stream.tell({ op: 'data', flags, bytes });
    },
  });

  const sendRequest =
    (fields: WebPageRequestFields, first: Uint8Array, ended: boolean) =>
    (stream: Stream): void => {
      const built = webPageRequestMessage((page as NonNullable<typeof page>).id, stream.id, fields, first, ended);
      if (!built) {
        finish(stream, { op: 'error', word: 'failed' });
        return;
      }
      send(built.message);
      const rest = first.subarray(built.taken);
      if (!rest.byteLength) return;
      transmit(stream, { flags: 0, bytes: rest });
      if (ended) transmit(stream, 'end');
    };

  /** Serves the worker's port (docs §5 "Worker port"). */
  const serveWorker = (
    port: MessagePort,
    asked: { outside(url: unknown): void; otherPort(port: unknown): void; cookies(set: WebPageCookie[]): void }
  ): WebPageWorkerLink => {
    const own = new Map<unknown, Stream>();
    const waiting = new Map<string, () => void>();
    const told = (word: 'allowed' | 'entered', ticket: string): Promise<void> =>
      new Promise((resolve) => {
        waiting.set(`${word} ${ticket}`, resolve);
      });
    const request = (message: Message): void => {
      const id = message.id;
      const body = message.body as { bytes?: unknown } | undefined;
      const first = body === undefined ? new Uint8Array(0) : bytesOf(body?.bytes);
      const refuse = (): void => port.postMessage({ t: 'error', id, word: 'failed' });
      if (!Number.isSafeInteger(id) || own.has(id)) return;
      const ended = message.end === true;
      if (
        !first ||
        first.byteLength > WEB_PAGE_UP_CREDIT ||
        !isWebPageRequest(message) ||
        (ended ? first.byteLength !== message.length : first.byteLength > message.length)
      ) {
        refuse();
        return;
      }
      const tell = (down: Down): void => {
        if (down.op === 'end' || down.op === 'error' || (down.op === 'head' && down.end)) own.delete(id);
        if (down.op === 'data') {
          const bytes = owned(down.bytes);
          port.postMessage({ t: 'data', id, bytes }, [bytes]);
        } else if (down.op === 'head') {
          const { status, statusText, headers, cookies, end } = down;
          asked.cookies(cookies);
          const bytes = down.body && owned(down.body);
          const head = { t: 'head', id, status, statusText, headers, cookies, end };
          if (bytes) port.postMessage({ ...head, body: { bytes } }, [bytes]);
          else port.postMessage(head);
        } else if (down.op === 'error') port.postMessage({ t: 'error', id, word: down.word });
        else if (down.op === 'credit') port.postMessage({ t: 'credit', id, bytes: down.bytes });
        else port.postMessage({ t: 'end', id });
      };
      const stream = add('request', message.dest, tell, sendRequest(message, first, ended));
      if (!stream) {
        refuse();
        return;
      }
      if (streams.get(stream.id) !== stream) return;
      stream.up += first.byteLength;
      stream.left = message.length - first.byteLength;
      own.set(id, stream);
    };
    port.onmessage = (event: MessageEvent) => {
      const message = messageOf(event);
      if (message.t === 'request') return request(message);
      if (message.t === 'allowed' || message.t === 'entered') {
        const key = `${message.t} ${message.ticket}`;
        waiting.get(key)?.();
        waiting.delete(key);
        return;
      }
      if (message.t === 'outside') return asked.outside(message.url);
      if (message.t === 'other-port') return asked.otherPort(message.port);
      const stream = own.get(message.id);
      if (!stream) return;
      if (message.t === 'credit') taken(stream, message.bytes);
      else if (message.t === 'end') give(stream, 'end');
      else if (message.t === 'data') {
        const bytes = bytesOf(message.bytes);
        if (bytes?.byteLength) give(stream, { flags: 0, bytes });
      } else if (message.t === 'cancel') {
        own.delete(message.id);
        cancel(stream);
      }
    };
    return {
      allow(ticket, path) {
        const allowed = told('allowed', ticket);
        port.postMessage(path === undefined ? { t: 'allow', ticket } : { t: 'allow', ticket, path });
        return allowed;
      },
      entered: (ticket) => told('entered', ticket),
      close() {
        port.onmessage = null;
        port.close();
        for (const stream of own.values()) cancel(stream);
        own.clear();
      },
    };
  };

  /** A WebSocket of a document of the page, over the port it gave. */
  const serveSocket = (port: MessagePort, asked: Message): void => {
    const end = (code: number, reason: string): void => {
      port.postMessage({ t: 'close', code, reason });
      port.onmessage = null;
      port.close();
    };
    const tell = (down: Down): void => {
      if (down.op === 'socket-open') port.postMessage({ t: 'open', protocol: down.protocol });
      else if (down.op === 'credit') port.postMessage({ t: 'credit', bytes: down.bytes });
      else if (down.op === 'socket-close') end(down.code, down.reason);
      else if (down.op === 'data') {
        const bytes = owned(down.bytes);
        const text = (down.flags & WEB_PAGE_DATA_TEXT) !== 0;
        port.postMessage({ t: 'data', text, more: (down.flags & WEB_PAGE_DATA_MORE) !== 0, bytes }, [bytes]);
      }
    };
    if (!isWebPageSocket(asked)) {
      end(1_006, '');
      return;
    }
    const stream = add('socket', '', tell, (begun) => {
      const message = webPageSocketMessage((page as NonNullable<typeof page>).id, begun.id, asked);
      if (message) send(message);
      else lose(begun);
    });
    if (!stream) {
      end(1_013, '');
      return;
    }
    port.onmessage = (event: MessageEvent) => {
      const message = messageOf(event);
      if (streams.get(stream.id) !== stream) return;
      if (message.t === 'credit') return taken(stream, message.bytes);
      if (stream.closing) return;
      if (message.t === 'data') {
        const bytes = bytesOf(message.bytes);
        const flags =
          (message.text === true ? WEB_PAGE_DATA_TEXT : 0) | (message.more === true ? WEB_PAGE_DATA_MORE : 0);
        if (bytes) give(stream, { flags, bytes });
      } else if (message.t === 'close') {
        if (!stream.begun) return lose(stream);
        stream.closing = true;
        const closed = (): void => send(webPageSocketClose(stream.id, message.code, message.reason));
        if (stream.sending) void stream.sending.then(() => streams.get(stream.id) === stream && closed());
        else closed();
      }
    };
  };

  /** An event stream of a document of the page, over the port it gave. */
  const serveEvents = (port: MessagePort, asked: Message): void => {
    const end = (): void => {
      port.postMessage({ t: 'end' });
      port.onmessage = null;
      port.close();
    };
    const tell = (down: Down): void => {
      const body = down.op === 'head' ? down.body : down.op === 'data' ? down.bytes : null;
      if (down.op === 'head') {
        const type = down.headers.find(([name]) => name === 'content-type')?.[1] ?? '';
        port.postMessage({ t: 'head', status: down.status, type });
      }
      if (body) {
        const bytes = owned(body);
        port.postMessage({ t: 'data', bytes }, [bytes]);
      }
      if (down.op === 'end' || down.op === 'error' || (down.op === 'head' && down.end)) end();
    };
    const last = typeof asked.lastEventId === 'string' ? asked.lastEventId : '';
    const fields = {
      method: 'GET',
      path: asked.path as string,
      headers: [
        ['accept', 'text/event-stream'],
        ['cache-control', 'no-cache'],
        ...(last ? [['last-event-id', webPageHeaderValue(last)]] : []),
      ],
      dest: 'empty',
      mode: 'cors',
      referer: '',
      cookie: asked.cookie as string,
      length: 0,
    } as WebPageRequestFields;
    const stream = isWebPageRequest(fields)
      ? add('events', 'empty', tell, sendRequest(fields, new Uint8Array(0), true))
      : null;
    if (!stream) {
      end();
      return;
    }
    port.onmessage = (event: MessageEvent) => {
      const message = messageOf(event);
      if (message.t === 'credit') taken(stream, message.bytes);
      else if (message.t === 'close') {
        cancel(stream);
        port.onmessage = null;
        port.close();
      }
    };
  };

  return {
    /** Opens `address`, in place of the page that is open. The answer comes as an event, and again after a new session. */
    open(address: string): void {
      page = null;
      loseAll();
      requestPage(address);
    },
    close: (): void => close(),
    serveWorker,
    serveSocket,
    serveEvents,
    /** The streams under way. */
    streams: (): number => streams.size,
    dispose(): void {
      close();
      unsubscribe();
    },
  };
}
