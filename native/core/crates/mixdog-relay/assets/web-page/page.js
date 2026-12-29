// Runs before the scripts of every document of the PC's page (docs/remote-web-page.md, 6): what a page does that never reaches the
// worker goes to the parent, and what names the page's own address goes to the page host. ASCII only: in a document of another
// encoding than UTF-8 its hash would not match.
(() => {
  const MAIN = '__MAIN__';
  const ADDRESS = new URL('__ADDRESS__');
  const SOCKET_MESSAGE = 4_194_304;
  const UP_CREDIT = 262_144;
  const DOWN_QUARTER = 262_144;
  const PART_BYTES = 65_000;
  const PAINT_WAIT_MS = 100;

  document.currentScript?.remove();
  let root = window;
  while (root.parent !== top) root = root.parent;
  const isRoot = root === window;
  const post = top.postMessage.bind(top);
  const say = (t, more, ports = []) => post({ mx: 1, t, ...more }, MAIN, ports);
  const encoder = new TextEncoder();

  /** Where a URL of the page leads: `own` to the page's server, as the page host names it; another `port` of the PC; `outside`. */
  const place = (value) => {
    let url;
    try {
      url = new URL(value, document.baseURI);
    } catch {
      return {};
    }
    if (!/^(https?|wss?):$/u.test(url.protocol)) return {};
    const secure = /s:$/u.test(url.protocol);
    const here = location.origin + url.pathname + url.search + url.hash;
    // A page of an http server also puts `ws:` or `http:` before the host it is on.
    if (url.host === location.host) return { url, own: here, moved: !secure };
    if (!/^(localhost|127\.0\.0\.1|\[::1\])$/u.test(url.hostname)) return { url, outside: url.href };
    const port = url.port || (secure ? '443' : '80');
    const socket = url.protocol.startsWith('ws');
    if (port === (ADDRESS.port || '80') && (!secure || socket))
      return { url, own: here, moved: true };
    return { url, port: Number(port) };
  };
  /** Tells the parent of a place this frame cannot go to; whether it was one. */
  const elsewhere = ({ port, outside }) => {
    if (port !== undefined) say('other-port', { port });
    else if (outside) say('outside', { url: outside });
    return port !== undefined || outside !== undefined;
  };

  /** The live sockets and event streams: the parent does not see a document go. */
  const connections = new Set();
  addEventListener('pagehide', () => {
    for (const connection of connections) connection.leave();
  });
  addEventListener('pageshow', (event) => {
    if (event.persisted) for (const connection of [...connections]) connection.back();
  });
  const fire = (target, event) => {
    target[`on${event.type}`]?.call(target, event);
    target.dispatchEvent(event);
  };
  const constants = (type, values) => {
    for (const [name, value] of Object.entries(values))
      for (const on of [type, type.prototype]) Object.defineProperty(on, name, { value, enumerable: true });
  };

  const NativeWebSocket = window.WebSocket;
  class WebSocket extends EventTarget {
    #port;
    #origin;
    #state = 0;
    #protocol = '';
    #queue = [];
    #queued = 0;
    #credit = UP_CREDIT;
    #parts = [];
    #size = 0;
    #untold = 0;
    #connection = { leave: () => this.#tell({ t: 'close', code: 1001, reason: '' }), back: () => this.#end(1006, '') };
    binaryType = 'blob';
    extensions = '';
    onopen = null;
    onmessage = null;
    onerror = null;
    onclose = null;

    constructor(url, protocols = []) {
      const { url: to, own, port } = place(url);
      if (!own && port === undefined) {
        // biome-ignore lint/correctness/noConstructorReturn: a socket to another site is the browser's own.
        return new NativeWebSocket(url, protocols);
      }
      super();
      const asked = [protocols].flat().map(String);
      if (new Set(asked).size !== asked.length || !asked.every((one) => /^[!#$%&'*+.^_`|~\w-]+$/.test(one)))
        throw new DOMException('Invalid subprotocol.', 'SyntaxError');
      this.url = to.href.replace(/^http/u, 'ws').replace(/#.*$/u, '');
      this.#origin = new URL(this.url).origin;
      const { port1, port2 } = new MessageChannel();
      this.#port = port1;
      if (!own) {
        elsewhere({ port });
        setTimeout(() => this.#end(1006, ''));
        return;
      }
      port1.onmessage = ({ data }) => this.#hear(data);
      connections.add(this.#connection);
      say('socket', { path: to.pathname + to.search, protocols: asked, cookie: document.cookie }, [port2]);
    }
    get readyState() {
      return this.#state;
    }
    get protocol() {
      return this.#protocol;
    }
    get bufferedAmount() {
      return this.#queued;
    }
    send(data) {
      if (this.#state === 0) throw new DOMException('Still in CONNECTING state.', 'InvalidStateError');
      if (this.#state !== 1) return;
      let item;
      if (data instanceof Blob) {
        item = { text: false, size: data.size };
        data.arrayBuffer().then(
          (buffer) => {
            item.bytes = new Uint8Array(buffer);
            this.#pump();
          },
          () => this.#fail(1006)
        );
      } else {
        const view = ArrayBuffer.isView(data) ? new Uint8Array(data.buffer, data.byteOffset, data.byteLength) : null;
        const binary = view ?? (data instanceof ArrayBuffer ? new Uint8Array(data) : null);
        const bytes = binary?.slice() ?? encoder.encode(String(data));
        item = { text: !binary, size: bytes.byteLength, bytes };
      }
      if (item.size > SOCKET_MESSAGE) return this.#fail(1009);
      this.#queue.push(item);
      this.#queued += item.size;
      this.#pump();
    }
    close(code, reason = '') {
      if (code !== undefined && code !== 1000 && !(code >= 3000 && code <= 4999))
        throw new DOMException('Invalid close code.', 'InvalidAccessError');
      if (encoder.encode(reason).byteLength > 123) throw new DOMException('The reason is too long.', 'SyntaxError');
      if (this.#state > 1) return;
      this.#state = 2;
      this.#queue.push({ close: { t: 'close', code: code ?? 1000, reason } });
      this.#pump();
    }
    #tell(message, transfer = []) {
      this.#port.postMessage(message, transfer);
    }
    /** Sends what the credit allows; a message goes on as it is cut, never held whole by anyone between. */
    #pump() {
      for (let item = this.#queue[0]; item; item = this.#queue[0]) {
        if (item.close) {
          this.#queue.length = 0;
          return this.#tell(item.close);
        }
        if (!item.bytes || (this.#credit === 0 && item.size)) return;
        const size = Math.min(PART_BYTES, this.#credit, item.bytes.byteLength);
        const bytes = item.bytes.slice(0, size).buffer;
        item.bytes = item.bytes.subarray(size);
        const more = item.bytes.byteLength > 0;
        if (!more) this.#queue.shift();
        this.#credit -= size;
        this.#queued -= size;
        this.#tell({ t: 'data', text: item.text, more, bytes }, [bytes]);
      }
    }
    #hear(message) {
      if (message.t === 'credit') {
        this.#credit += message.bytes;
        this.#pump();
      } else if (message.t === 'open') {
        if (this.#state !== 0) return;
        this.#state = 1;
        this.#protocol = message.protocol;
        fire(this, new Event('open'));
      } else if (message.t === 'data') this.#take(message);
      else if (message.t === 'close') this.#end(message.code, message.reason);
    }
    #take({ text, more, bytes }) {
      this.#size += bytes.byteLength;
      this.#untold += bytes.byteLength;
      if (this.#size > SOCKET_MESSAGE) return this.#fail(1009);
      this.#parts.push(bytes);
      if (this.#untold && (!more || this.#untold >= DOWN_QUARTER)) {
        this.#tell({ t: 'credit', bytes: this.#untold });
        this.#untold = 0;
      }
      if (more) return;
      const parts = this.#parts;
      const size = this.#size;
      this.#parts = [];
      this.#size = 0;
      if (this.#state !== 1) return;
      let data;
      if (!text && this.binaryType === 'blob') data = new Blob(parts);
      else {
        const joined = new Uint8Array(size);
        let at = 0;
        for (const part of parts) {
          joined.set(new Uint8Array(part), at);
          at += part.byteLength;
        }
        data = text ? new TextDecoder('utf-8', { ignoreBOM: true }).decode(joined) : joined.buffer;
      }
      fire(this, new MessageEvent('message', { data, origin: this.#origin }));
    }
    #fail(code) {
      this.#state = 2;
      this.#tell({ t: 'close', code, reason: '' });
      setTimeout(() => this.#end(code, ''));
    }
    #end(code, reason) {
      if (this.#state === 3) return;
      this.#state = 3;
      connections.delete(this.#connection);
      this.#port.close();
      const wasClean = code !== 1006 && code !== 1009 && code !== 1013;
      if (!wasClean) fire(this, new Event('error'));
      fire(this, new CloseEvent('close', { code, reason, wasClean }));
    }
  }
  constants(WebSocket, { CONNECTING: 0, OPEN: 1, CLOSING: 2, CLOSED: 3 });
  window.WebSocket = WebSocket;
  // A socket opened in one is not ours: Vite waits there for its server to come back, and in the page where there is none.
  delete window.SharedWorker;

  // One that went through the worker would end whenever the browser stops the worker.
  const NativeEventSource = window.EventSource;
  class EventSource extends EventTarget {
    #port = null;
    #path;
    #lastEventId = '';
    #retryMs = 3000;
    #timer;
    #connection = { leave: () => this.#port?.postMessage({ t: 'close' }), back: () => this.#again() };
    readyState = 0;
    onopen = null;
    onmessage = null;
    onerror = null;

    constructor(url, init) {
      const { url: to, own, port } = place(url);
      if (!own && port === undefined) {
        // biome-ignore lint/correctness/noConstructorReturn: a stream of another site is the browser's own.
        return new NativeEventSource(url, init);
      }
      super();
      this.url = to.href;
      this.withCredentials = init?.withCredentials === true;
      this.#path = to.pathname + to.search;
      if (own) {
        connections.add(this.#connection);
        this.#open();
        return;
      }
      elsewhere({ port });
      this.readyState = 2;
      setTimeout(() => fire(this, new Event('error')));
    }
    close() {
      this.readyState = 2;
      connections.delete(this.#connection);
      clearTimeout(this.#timer);
      this.#port?.postMessage({ t: 'close' });
      this.#port?.close();
      this.#port = null;
    }
    #open() {
      const { port1, port2 } = new MessageChannel();
      this.#port = port1;
      const read = this.#reader();
      port1.onmessage = ({ data }) => {
        if (this.#port !== port1) return;
        if (data.t === 'head') {
          if (data.status !== 200 || !/^\s*text\/event-stream/iu.test(data.type)) {
            this.close();
            fire(this, new Event('error'));
          } else {
            this.readyState = 1;
            fire(this, new Event('open'));
          }
        } else if (data.t === 'data') {
          port1.postMessage({ t: 'credit', bytes: data.bytes.byteLength });
          read(data.bytes);
        } else if (data.t === 'end') this.#again();
      };
      say('events', { path: this.#path, lastEventId: this.#lastEventId, cookie: document.cookie }, [port2]);
    }
    #again() {
      if (this.readyState === 2) return;
      this.#port?.close();
      this.#port = null;
      this.readyState = 0;
      clearTimeout(this.#timer);
      this.#timer = setTimeout(() => this.#open(), this.#retryMs);
      fire(this, new Event('error'));
    }
    #reader() {
      const decoder = new TextDecoder();
      let rest = '';
      let data = [];
      let type = '';
      let id = this.#lastEventId;
      const line = (text) => {
        if (text === '') {
          this.#lastEventId = id;
          const event = data.length
            ? new MessageEvent(type || 'message', { data: data.join('\n'), lastEventId: id, origin: location.origin })
            : null;
          data = [];
          type = '';
          if (event && this.readyState === 1) fire(this, event);
          return;
        }
        const colon = text.indexOf(':');
        const field = colon < 0 ? text : text.slice(0, colon);
        const value = colon < 0 ? '' : text.slice(colon + 1).replace(/^ /u, '');
        if (field === 'data') data.push(value);
        else if (field === 'event') type = value;
        else if (field === 'id' && !value.includes('\0')) id = value;
        else if (field === 'retry' && /^\d+$/u.test(value)) this.#retryMs = Number(value);
      };
      return (bytes) => {
        rest += decoder.decode(bytes, { stream: true });
        const lines = rest.split(/\r\n|\n|\r(?!$)/u);
        rest = lines.pop();
        for (const text of lines) line(text);
      };
    }
  }
  constants(EventSource, { CONNECTING: 0, OPEN: 1, CLOSED: 2 });
  window.EventSource = EventSource;

  // WebKit refuses `http://localhost` before the worker sees it.
  const nativeFetch = window.fetch;
  const moved = async (request, to) => {
    const { method, headers, credentials, cache, redirect, integrity, keepalive, signal } = request;
    const body = /^(GET|HEAD)$/u.test(method) ? undefined : await request.arrayBuffer();
    return new Request(to, { method, headers, body, credentials, cache, redirect, integrity, keepalive, signal });
  };
  window.fetch = async function fetch(input, init) {
    const { own, moved: move, port } = place(input instanceof Request ? input.url : input);
    if (port !== undefined) elsewhere({ port });
    if (!move) return nativeFetch.call(window, input, init);
    return nativeFetch.call(window, input instanceof Request ? await moved(input, own) : own, init);
  };
  const nativeOpen = XMLHttpRequest.prototype.open;
  XMLHttpRequest.prototype.open = function open(method, url, ...rest) {
    const { own, moved: move, port } = place(url);
    if (port !== undefined) elsewhere({ port });
    return nativeOpen.call(this, method, move ? own : url, ...rest);
  };
  if (navigator.sendBeacon)
    Navigator.prototype.sendBeacon = (url, body) => {
      void window.fetch(url, { method: 'POST', body, keepalive: true, credentials: 'include' }).catch(() => undefined);
      return true;
    };

  /** The window a target names, of those a sandboxed frame reaches; a new window is the page itself. */
  const windowOf = (target) => {
    const name = target.toLowerCase();
    if (name === '' || name === '_self' || target === window.name) return window;
    if (name === '_parent') return isRoot ? window : parent;
    try {
      for (let index = 0; index < root.length; index += 1) if (root[index].name === target) return root[index];
    } catch {
      // A frame of another site keeps its name.
    }
    return root;
  };
  const save = async (url, name) => {
    const answer = await window.fetch(url);
    const given = /filename="?([^";]+)"?/iu.exec(answer.headers.get('content-disposition') ?? '')?.[1];
    const link = document.createElement('a');
    link.href = URL.createObjectURL(await answer.blob());
    link.download = name || given || new URL(url).pathname.split('/').at(-1) || 'download';
    link.click();
    setTimeout(() => URL.revokeObjectURL(link.href), 60_000);
  };
  const linkOf = (event) =>
    event.composedPath().find((node) => /^(a|area)$/u.test(node.localName ?? '') && typeof node.href === 'string' && node.href);

  addEventListener(
    'click',
    (event) => {
      const link = linkOf(event);
      const { own, moved: move } = link ? place(link.href) : {};
      if (move) link.href = own;
      if (own) link.relList.remove('noreferrer');
    },
    true
  );
  addEventListener('click', (event) => {
    const link = linkOf(event);
    if (!link || event.defaultPrevented) return;
    const to = place(link.href);
    if (elsewhere(to)) return event.preventDefault();
    if (!to.own) return;
    if (link.hasAttribute('download')) {
      event.preventDefault();
      void save(to.own, link.download).catch(() => undefined);
      return;
    }
    const target = windowOf(link.target);
    if (link.target && target !== window) {
      event.preventDefault();
      target.location.assign(to.own);
    } else if (link.target) link.target = '';
  });

  /** Readies a form for its way; false when it leads elsewhere. */
  const readyForm = (form, submitter) => {
    const by = submitter?.hasAttribute('formaction') ? [submitter, 'formaction'] : [form, 'action'];
    const to = place(by[0].getAttribute(by[1]) || document.URL);
    if ((submitter?.getAttribute('formmethod') ?? form.getAttribute('method') ?? '').toLowerCase() === 'dialog') return true;
    if (to.outside && (form.getAttribute('method') ?? 'get').toLowerCase() === 'get') {
      to.url.search = new URLSearchParams([...new FormData(form, submitter)].filter(([, value]) => typeof value === 'string'));
      to.outside = to.url.href;
    }
    if (elsewhere(to)) return false;
    if (to.moved) by[0].setAttribute(by[1], to.own);
    if (to.own) form.relList?.remove('noreferrer');
    const target = form.getAttribute('target');
    if (target && isRoot && windowOf(target) === window) form.setAttribute('target', '_self');
    return true;
  };
  addEventListener('submit', (event) => {
    if (!event.defaultPrevented && !readyForm(event.target, event.submitter)) event.preventDefault();
  });
  const nativeSubmit = HTMLFormElement.prototype.submit;
  HTMLFormElement.prototype.submit = function submit() {
    if (readyForm(this)) nativeSubmit.call(this);
  };

  window.open = (url = '', target = '_blank') => {
    const to = place(url);
    if (url === '' || elsewhere(to) || !to.own) return null;
    const into = windowOf(target);
    into.location.assign(to.own);
    return into;
  };
  const { navigation } = window;
  navigation.addEventListener('navigate', (event) => {
    if (!event.cancelable || typeof event.downloadRequest === 'string') return;
    const to = place(event.destination.url);
    if (elsewhere(to)) return event.preventDefault();
    if (!to.moved) return;
    event.preventDefault();
    const way = event.navigationType === 'replace' ? 'replace' : 'assign';
    setTimeout(() => location[way](to.own));
  });

  const cookies = Object.getOwnPropertyDescriptor(Document.prototype, 'cookie');
  Object.defineProperty(document, 'cookie', {
    configurable: true,
    enumerable: true,
    get: () => cookies.get.call(document),
    set: (value) => cookies.set.call(document, String(value).replace(/;\s*domain\s*=[^;]*/giu, '')),
  });

  // Pages that clean up old workers of theirs would remove the one that carries them.
  const workers = window.ServiceWorkerContainer?.prototype;
  const container = navigator.serviceWorker;
  const hear = workers?.addEventListener.bind(container);
  if (workers) {
    workers.register = async () => {
      throw new DOMException('This page is shown by a worker of its own.', 'SecurityError');
    };
    workers.getRegistrations = async () => [];
    workers.getRegistration = async () => undefined;
    Object.defineProperty(workers, 'controller', { configurable: true, get: () => null });
    const ready = new Promise(() => {});
    Object.defineProperty(workers, 'ready', { configurable: true, get: () => ready });
  }

  if (!isRoot) {
    mapHistory(() => undefined);
    return;
  }

  let told = '';
  const tellLocation = () => {
    const { pathname, search, hash } = location;
    const own = {
      path: pathname + search + hash,
      title: document.title,
      canGoBack: navigation.canGoBack,
      canGoForward: navigation.canGoForward,
    };
    const now = JSON.stringify(own);
    if (now === told) return;
    told = now;
    say('location', own);
  };
  function mapHistory(after) {
    for (const name of ['pushState', 'replaceState']) {
      const native = history[name];
      history[name] = function state(value, title, url) {
        const { own, moved: move } = url === undefined || url === null ? {} : place(url);
        native.call(history, value, title, move ? own : url);
        after();
      };
    }
  }
  mapHistory(tellLocation);
  addEventListener('popstate', tellLocation);
  addEventListener('hashchange', tellLocation);
  navigation.addEventListener('currententrychange', tellLocation);

  const loading = (on) => say('loading', { on });
  loading(true);
  addEventListener('beforeunload', () => loading(true));
  hear?.('message', ({ data }) => {
    if (data?.mx === 1 && data.t === 'stays') loading(false);
  });
  container?.startMessages();

  let painted = false;
  const paint = () => {
    if (!painted) say('painted');
    painted = true;
  };
  new PerformanceObserver((entries) => {
    if (entries.getEntriesByName('first-contentful-paint').length) paint();
  }).observe({ type: 'paint', buffered: true });
  addEventListener('DOMContentLoaded', () => {
    tellLocation();
    new MutationObserver(tellLocation).observe(document.head, { childList: true, subtree: true, characterData: true });
  });
  addEventListener('load', () => {
    loading(false);
    tellLocation();
    // An empty page never paints.
    setTimeout(paint, PAINT_WAIT_MS);
  });
  addEventListener('pageshow', ({ persisted }) => {
    if (!persisted) return;
    told = '';
    loading(false);
    tellLocation();
  });

  addEventListener('message', (event) => {
    if (event.source !== top || event.origin !== MAIN || event.data?.mx !== 1 || event.data.t !== 'go') return;
    event.stopImmediatePropagation();
    const { to } = event.data;
    if (to === 'reload') location.reload();
    else if (to === 'stop') {
      stop();
      loading(false);
    } else if (to === 'back' || to === 'forward') {
      if (to === 'back' ? !navigation.canGoBack : !navigation.canGoForward) return;
      const way = navigation[to]();
      way.finished.catch(() => undefined);
      // WebKit takes this for a navigation of the window above, which the sandbox forbids.
      way.committed.catch(({ name }) => {
        if (name === 'SecurityError') history[to]();
      });
    }
  });
})();
