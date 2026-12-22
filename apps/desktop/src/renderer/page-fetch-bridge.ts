import { withHeadScript } from '../shared/sandbox-storage-shim';
import type { VisualizeResourceFailure } from '../shared/visualize';
import { t } from './i18n';
import {
  currentRemoteConnectionState,
  isRemoteConnectionInterruptedError,
  REMOTE_CONNECTION_READY_EVENT,
} from './remote-connection-state';
import { RemoteFileChangedError, RemoteFileTooLargeError } from './remote-file-range';

export const PAGE_FETCH_REQUEST = 'mixdog-page-fetch';
export const PAGE_FETCH_RESPONSE = 'mixdog-page-fetch-result';
/** Requests one page may have outstanding; more wait for a slot. */
export const PAGE_FETCH_MAX_INFLIGHT = 16;
/** Blob addresses one page keeps for the media files it has read. */
export const PAGE_OBJECT_URL_LIMIT = 128;
const MAX_REFERENCE_LENGTH = 4096;
const EXTERNAL_REFERENCE = /^(?:[a-z][a-z0-9+.-]*:|\/\/|#)/i;

const FAKE_ORIGIN = 'https://mixdog-page.invalid';

/** Project-relative path of a page reference, or '' when it is external or
 *  would climb out of the project root. */
export function resolvePageReference(pagePath: string, reference: string): string {
  const raw = reference.trim();
  if (!raw || EXTERNAL_REFERENCE.test(raw)) return '';
  let path = raw.split(/[?#]/, 1)[0];
  try {
    path = decodeURIComponent(path);
  } catch {
    return '';
  }
  const segments: string[] = path.startsWith('/') ? [] : pagePath.split('/').slice(0, -1);
  for (const part of path.split('/')) {
    if (!part || part === '.') continue;
    if (part === '..') {
      if (!segments.length) return '';
      segments.pop();
    } else {
      segments.push(part);
    }
  }
  return segments.join('/');
}

/** Canonical project-relative reference for failure reporting and dedupe
 *  (`/site/a%20b.png` -> `site/a b.png`), falling back to trimmed text when
 *  external or outside the project root. */
function normalizeResourceReference(reference: string): string {
  return resolvePageReference('', reference) || reference.trim();
}

/** How a page asks for a picture or sound that loads once it is shown: by a number alone, in a scheme nothing loads from. Its
 *  path and version stay out of the page, whose script may put what it reads there into any address. */
const LATE_SCHEME = 'mixdog-late:';
export const lateReference = (id: number): string => `${LATE_SCHEME}${id}`;
export const isLateReference = (reference: string): boolean => reference.startsWith(LATE_SCHEME);

/** Such a picture is drawn meanwhile as an empty one of its size, which holds its number. */
const LATE_PICTURE = 'data:image/svg+xml;mixdog-late=';
/** The reference of a sound or video that loads once its page is shown. */
export const LATE_MEDIA_ATTRIBUTE = 'data-mixdog-late';
/** What a file of the page that cannot be read is shown as: its own address would be asked of the server the app came from. */
export const BROKEN_MEDIA = 'data:,';
/** The page has painted with every such picture in it (or refused). */
export const PAGE_MEDIA_SHOWN = 'mixdog-page-media-shown';

export const latePicture = (reference: string, width: number, height: number): string =>
  `${LATE_PICTURE}${reference.slice(LATE_SCHEME.length)},${encodeURIComponent(
    `<svg xmlns="http://www.w3.org/2000/svg" width="${width}" height="${height}"/>`
  )}`;

/** The in-page half (plain ES5, no `</script`). `page` is the page's path
 *  relative to its root: relative URLs resolve against it. */
export function pageFetchBridgeScript(page: string): string {
  const base = JSON.stringify(`${FAKE_ORIGIN}/${encodeURI(page)}`).replace(/</g, '\\u003c');
  return `(function () {
  var parentWindow = window.parent;
  if (!parentWindow || parentWindow === window) return;
  var ORIGIN = ${JSON.stringify(FAKE_ORIGIN)};
  var BASE = ${base};
  var docBase = String(document.baseURI || '');
  var docDir = docBase.slice(0, docBase.lastIndexOf('/') + 1);
  var MAX_INFLIGHT = ${PAGE_FETCH_MAX_INFLIGHT};
  var pending = Object.create(null);
  var active = 0;
  var waiting = [];
  var seq = 0;
  var LATE_SCHEME = ${JSON.stringify(LATE_SCHEME)};
  var LATE_PICTURE = ${JSON.stringify(LATE_PICTURE)};
  var BROKEN = ${JSON.stringify(BROKEN_MEDIA)};
  function lateReference(raw) {
    if (!raw || raw.slice(0, LATE_PICTURE.length) !== LATE_PICTURE) return null;
    return LATE_SCHEME + raw.slice(LATE_PICTURE.length, raw.indexOf(','));
  }
  function reference(raw) {
    var text = String(raw);
    var late = lateReference(text);
    if (late !== null) return late;
    if (text.slice(0, LATE_SCHEME.length) === LATE_SCHEME) return text;
    var url;
    try { url = new URL(text, BASE); } catch (error) { return null; }
    if (url.origin === ORIGIN) return url.pathname;
    // An absolute URL built from the document's own address (Request objects,
    // new URL(x, location.href)) names the page's folder.
    if (/^https?:/.test(docDir) && url.href.indexOf(docDir) === 0) {
      try { return new URL(url.href.slice(docDir.length), BASE).pathname; } catch (error) { return null; }
    }
    return null;
  }
  function abortReason(signal) {
    if (signal.reason !== undefined) return signal.reason;
    try { return new DOMException('The operation was aborted.', 'AbortError'); } catch (error) {
      var aborted = new Error('The operation was aborted.');
      aborted.name = 'AbortError';
      return aborted;
    }
  }
  function pump() {
    while (active < MAX_INFLIGHT && waiting.length) {
      var next = waiting.shift();
      if (!next.cancelled) next.send();
    }
  }
  function releaseSlot() {
    active -= 1;
    pump();
  }
  // The bridge protocol has no cancel message: queued requests drop before
  // posting, while in-flight requests keep their slot reserved until the
  // parent's late reply arrives so the page side never exceeds MAX_INFLIGHT.
  function cancel(handle) {
    if (!handle) return;
    if (handle.entry) {
      handle.entry.cancelled = true;
      handle.entry = null;
      return;
    }
    if (handle.id && pending[handle.id]) pending[handle.id] = function () {};
  }
  function request(ref, signal, handle) {
    return new Promise(function (resolve, reject) {
      if (signal && signal.aborted) { reject(abortReason(signal)); return; }
      var settled = false;
      var id = 0;
      var entry = { cancelled: false, send: null };
      if (handle) handle.entry = entry;
      var onAbort = function () {
        if (settled) return;
        settled = true;
        entry.cancelled = true;
        if (handle && handle.entry === entry) handle.entry = null;
        if (id && pending[id]) pending[id] = function () {};
        reject(abortReason(signal));
      };
      if (signal) signal.addEventListener('abort', onAbort);
      entry.send = function () {
        if (entry.cancelled || settled) return;
        if (handle && handle.entry === entry) handle.entry = null;
        seq += 1;
        id = seq;
        if (handle) handle.id = id;
        active += 1;
        pending[id] = function (data) {
          if (signal) signal.removeEventListener('abort', onAbort);
          if (settled) return;
          settled = true;
          resolve(data);
        };
        parentWindow.postMessage({ type: ${JSON.stringify(PAGE_FETCH_REQUEST)}, id: id, reference: ref }, '*');
      };
      if (active < MAX_INFLIGHT) entry.send();
      else waiting.push(entry);
    });
  }
  window.addEventListener('message', function (event) {
    if (event.source !== parentWindow) return;
    var data = event.data;
    if (!data || data.type !== ${JSON.stringify(PAGE_FETCH_RESPONSE)} || !pending[data.id]) return;
    var done = pending[data.id];
    delete pending[data.id];
    releaseSlot();
    done(data);
  });
  function readable(method) { method = String(method || 'GET').toUpperCase(); return method === 'GET' || method === 'HEAD'; }
  var realFetch = window.fetch;
  if (realFetch) {
    window.fetch = function (input, init) {
      var raw = input && typeof input === 'object' && 'url' in input ? input.url : input;
      var ref = reference(raw);
      if (ref === null) return realFetch.apply(this, arguments);
      var method = (init && init.method) || (input && typeof input === 'object' && input.method) || 'GET';
      if (!readable(method)) return Promise.resolve(new Response(null, { status: 405, statusText: 'Method Not Allowed' }));
      var signal = (init && init.signal) || (input && typeof input === 'object' && input.signal) || null;
      return request(ref, signal).then(function (reply) {
        if (!reply.ok) return new Response(null, { status: reply.status || 404, statusText: 'Not Found' });
        return new Response(String(method).toUpperCase() === 'HEAD' ? null : reply.body, { status: 200, headers: { 'Content-Type': reply.mime || 'application/octet-stream' } });
      });
    };
  }
  var XHR = window.XMLHttpRequest;
  if (XHR) {
    var open = XHR.prototype.open;
    var send = XHR.prototype.send;
    var setHeader = XHR.prototype.setRequestHeader;
    var define = function (target, values) {
      for (var key in values) Object.defineProperty(target, key, { value: values[key], configurable: true, writable: true });
    };
    var fire = function (target, type) {
      try { target.dispatchEvent(new ProgressEvent(type)); } catch (error) {}
    };
    var abort = XHR.prototype.abort;
    var generation = function (xhr) { return xhr.__mixdogGeneration || 0; };
    // Drops the request in flight, if any, and makes any reply to it stale.
    var retire = function (xhr) {
      var job = xhr.__mixdogJob;
      xhr.__mixdogGeneration = generation(xhr) + 1;
      if (job) cancel(job.handle);
    };
    XHR.prototype.open = function (method, url) {
      var ref = reference(url);
      retire(this);
      this.__mixdogJob = ref === null ? null : { ref: ref, method: String(method || 'GET').toUpperCase(), handle: {}, sent: false, done: false };
      if (ref === null) return open.apply(this, arguments);
      define(this, { readyState: 1, status: 0, statusText: '', response: '', responseText: '', responseURL: '' });
      delete this.getResponseHeader;
      delete this.getAllResponseHeaders;
      fire(this, 'readystatechange');
    };
    XHR.prototype.abort = function () {
      var job = this.__mixdogJob;
      if (!job) return abort.apply(this, arguments);
      var active = job.sent && !job.done;
      retire(this);
      job.done = true;
      if (active) {
        define(this, { readyState: 4 });
        fire(this, 'readystatechange');
        fire(this, 'abort');
        fire(this, 'loadend');
      }
      define(this, { readyState: 0, status: 0, statusText: '', response: '', responseText: '', responseURL: '' });
      delete this.getResponseHeader;
      delete this.getAllResponseHeaders;
    };
    XHR.prototype.setRequestHeader = function () {
      if (!this.__mixdogJob) return setHeader.apply(this, arguments);
    };
    XHR.prototype.send = function () {
      var xhr = this;
      var job = xhr.__mixdogJob;
      if (!job) return send.apply(this, arguments);
      job.sent = true;
      var current = generation(xhr);
      fire(xhr, 'loadstart');
      var answer = readable(job.method) ? request(job.ref, null, job.handle) : Promise.resolve({ ok: false, status: 405 });
      answer.then(function (reply) {
        if (generation(xhr) !== current) return;
        job.done = true;
        var ok = !!reply.ok;
        var body = ok && reply.body ? reply.body : new ArrayBuffer(0);
        var mime = ok ? reply.mime || '' : '';
        var type = xhr.responseType;
        var text = new TextDecoder().decode(body);
        var response = text;
        if (type === 'arraybuffer') response = body;
        else if (type === 'blob') response = new Blob([body], { type: mime });
        else if (type === 'json') { try { response = JSON.parse(text); } catch (error) { response = null; } }
        else if (type === 'document') response = null;
        define(xhr, {
          readyState: 4,
          status: ok ? 200 : reply.status || 404,
          statusText: ok ? 'OK' : 'Not Found',
          response: response,
          responseURL: ''
        });
        if (type === '' || type === 'text') define(xhr, { responseText: text });
        xhr.getResponseHeader = function (name) {
          return mime && String(name).toLowerCase() === 'content-type' ? mime : null;
        };
        xhr.getAllResponseHeaders = function () { return mime ? 'content-type: ' + mime + '\\r\\n' : ''; };
        fire(xhr, 'readystatechange');
        fire(xhr, ok ? 'load' : 'error');
        fire(xhr, 'loadend');
      });
    };
  }
  // Media reads take half of what the app serves at once and wait their turn
  // beyond it: a page of many images is never refused, and its own fetches
  // keep the other half.
  var MEDIA_INFLIGHT = ${Math.floor(PAGE_FETCH_MAX_INFLIGHT / 2)};
  var mediaActive = 0;
  var mediaWaiting = [];
  function mediaRequest(ref) {
    return new Promise(function (resolve) {
      var run = function () {
        mediaActive += 1;
        request(ref, null).then(function (reply) {
          mediaActive -= 1;
          var next = mediaWaiting.shift();
          if (next) next();
          resolve(reply);
        });
      };
      if (mediaActive < MEDIA_INFLIGHT) run();
      else mediaWaiting.push(run);
    });
  }
  // Files read, least recently used first; one still loading is not listed.
  // Past the limit an address goes unless an element is about to be given it
  // (claims) or a connected element shows it.
  var OBJECT_URL_LIMIT = ${PAGE_OBJECT_URL_LIMIT};
  var SHOWN_BLOBS = 'img[src^="blob:"],audio[src^="blob:"],video[src^="blob:"],source[src^="blob:"]';
  var objectUrls = Object.create(null);
  var settledUrls = [];
  function touchObjectUrl(ref) {
    var index = settledUrls.indexOf(ref);
    if (index !== -1) settledUrls.splice(index, 1);
    settledUrls.push(ref);
  }
  function trimObjectUrls() {
    if (settledUrls.length <= OBJECT_URL_LIMIT) return;
    var shown = Object.create(null);
    Array.prototype.forEach.call(document.querySelectorAll(SHOWN_BLOBS), function (element) {
      shown[element.getAttribute('src')] = true;
    });
    var index = 0;
    while (settledUrls.length > OBJECT_URL_LIMIT && index < settledUrls.length) {
      var key = settledUrls[index];
      var held = objectUrls[key];
      if (held.claims > 0 || (held.url && shown[held.url])) { index += 1; continue; }
      settledUrls.splice(index, 1);
      delete objectUrls[key];
      if (held.url) URL.revokeObjectURL(held.url);
    }
  }
  function objectUrl(ref) {
    var entry = objectUrls[ref];
    if (entry) {
      if (entry.settled) touchObjectUrl(ref);
      return entry;
    }
    entry = { settled: false, url: null, claims: 0, result: null };
    objectUrls[ref] = entry;
    entry.result = mediaRequest(ref).then(function (reply) {
      entry.settled = true;
      if (objectUrls[ref] !== entry) return { url: null };
      if (reply.ok) entry.url = URL.createObjectURL(new Blob([reply.body], { type: reply.mime || '' }));
      touchObjectUrl(ref);
      trimObjectUrls();
      return { url: entry.url };
    });
    return entry;
  }
  window.addEventListener('pagehide', function () {
    settledUrls.forEach(function (key) {
      var held = objectUrls[key];
      if (held.url) URL.revokeObjectURL(held.url);
    });
    objectUrls = Object.create(null);
    settledUrls = [];
  });
  // Until its bytes are here a late picture is, for the page, one that is still loading: its blank fires no load, it is not
  // complete, and the window's load waits for all of them, as it did when they were inside the page.
  var latePending = 0;
  var loadHeld = false;
  var parsed = false;
  var shownPosted = false;
  function lateSettled() {
    if (latePending || !parsed) return;
    if (loadHeld) {
      loadHeld = false;
      window.dispatchEvent(new Event('load'));
    }
    if (shownPosted) return;
    shownPosted = true;
    requestAnimationFrame(function () {
      requestAnimationFrame(function () {
        parentWindow.postMessage({ type: ${JSON.stringify(PAGE_MEDIA_SHOWN)} }, '*');
      });
    });
  }
  function isLate(element) { return lateReference(element.getAttribute('src')) !== null; }
  window.addEventListener('load', function (event) {
    if (!latePending || (event.target !== document && event.target !== window)) return;
    loadHeld = true;
    event.stopImmediatePropagation();
  }, true);
  // An element's load never reaches the window.
  document.addEventListener('load', function (event) {
    if (event.target.localName === 'img' && isLate(event.target)) event.stopImmediatePropagation();
  }, true);
  var ImagePrototype = window.HTMLImageElement && window.HTMLImageElement.prototype;
  var complete = ImagePrototype && Object.getOwnPropertyDescriptor(ImagePrototype, 'complete');
  if (complete && complete.get) {
    Object.defineProperty(ImagePrototype, 'complete', {
      configurable: true,
      enumerable: complete.enumerable,
      get: function () { return !isLate(this) && complete.get.call(this); }
    });
  }
  var decode = ImagePrototype && ImagePrototype.decode;
  if (decode) {
    ImagePrototype.decode = function () {
      var element = this;
      if (!isLate(element)) return decode.call(element);
      // One turn later: the same answer gives the element its address.
      return objectUrl(lateReference(element.getAttribute('src'))).result.then(function () {}).then(function () { return decode.call(element); });
    };
  }
  [window.HTMLImageElement, window.HTMLMediaElement, window.HTMLSourceElement].forEach(function (Element) {
    var property = Element && Object.getOwnPropertyDescriptor(Element.prototype, 'src');
    if (!property || !property.set) return;
    Object.defineProperty(Element.prototype, 'src', {
      configurable: true,
      enumerable: property.enumerable,
      get: property.get,
      set: function (value) {
        var ref = reference(value);
        if (ref === null) return property.set.call(this, value);
        var element = this;
        var late = lateReference(String(value));
        element.__mixdogSrc = value;
        if (late !== null) {
          latePending += 1;
          // The blank of a picture still loading, given to another element: it shows the blank too meanwhile.
          if (element.getAttribute('src') !== value) property.set.call(element, value);
        }
        var entry = objectUrl(ref);
        entry.claims += 1;
        entry.result.then(function (result) {
          entry.claims -= 1;
          var current = element.__mixdogSrc === value;
          if (late !== null) {
            var settled = false;
            var settle = function () {
              if (settled) return;
              settled = true;
              latePending -= 1;
              lateSettled();
            };
            // A lazy picture loads when it is scrolled to, and holds no page's load.
            if (current && element.loading !== 'lazy') {
              element.addEventListener('load', settle);
              element.addEventListener('error', settle);
            } else settle();
          }
          if (!current) return;
          element.__mixdogSrc = undefined;
          property.set.call(element, result.url || BROKEN);
          // A source already in a player is not read again on its own.
          var player = element.parentNode;
          if (result.url && window.HTMLSourceElement && element instanceof window.HTMLSourceElement && player && player.load) player.load();
        });
      }
    });
  });
  // Markup a script writes (innerHTML, setAttribute) sets the address without
  // the setter above: such an element is given its address again through it.
  var MEDIA = 'img[src],audio[src],video[src],source[src],[${LATE_MEDIA_ATTRIBUTE}]';
  function adopt(element) {
    var late = element.getAttribute('${LATE_MEDIA_ATTRIBUTE}');
    if (late) {
      element.removeAttribute('${LATE_MEDIA_ATTRIBUTE}');
      element.src = late;
      return;
    }
    var raw = element.getAttribute('src');
    if (!raw || element.__mixdogSrc === raw || reference(raw) === null) return;
    element.src = raw;
  }
  if (window.MutationObserver) {
    new MutationObserver(function (records) {
      records.forEach(function (record) {
        if (record.type === 'attributes') {
          if (record.target.matches(MEDIA)) adopt(record.target);
          return;
        }
        Array.prototype.forEach.call(record.addedNodes, function (node) {
          if (node.nodeType !== 1) return;
          if (node.matches(MEDIA)) adopt(node);
          Array.prototype.forEach.call(node.querySelectorAll(MEDIA), adopt);
        });
      });
    }).observe(document, { subtree: true, childList: true, attributes: true, attributeFilter: ['src'] });
  }
  document.addEventListener('DOMContentLoaded', function () {
    // A page written whole is parsed before the observer hears of any of it.
    Array.prototype.forEach.call(document.querySelectorAll(MEDIA), adopt);
    parsed = true;
    lateSettled();
  });
  // new Audio(src) sets its source natively; route it through the setter above.
  var NativeAudio = window.Audio;
  if (NativeAudio) {
    var BridgedAudio = function Audio(src) {
      var audio = new NativeAudio();
      if (arguments.length && src !== undefined) audio.src = src;
      return audio;
    };
    BridgedAudio.prototype = NativeAudio.prototype;
    window.Audio = BridgedAudio;
  }
})();`;
}

/** `html` with the bridge first in its head. */
export function withPageFetchBridge(html: string, page: string): string {
  return withHeadScript(html, pageFetchBridgeScript(page));
}

type PageFetcher = (reference: string) => Promise<{ bytes: Uint8Array; mime: string }>;

/** User-facing reason for a failed remote page resource. */
export function resourceFailureReason(error: unknown): string {
  if (error instanceof RemoteFileTooLargeError) {
    return t('This file is too large to preview over remote access.');
  }
  if (error instanceof RemoteFileChangedError) {
    return t('This file changed while it was being read.');
  }
  return error instanceof Error && error.message ? error.message : String(error || t('Resource failed to load.'));
}

/** `error` thrown again with the user-facing message of a too-large or changed remote file; any other error as it is. */
export function translateRangeError(error: unknown): never {
  if (error instanceof RemoteFileTooLargeError) {
    throw new RemoteFileTooLargeError(t('This file is too large to preview over remote access.'));
  }
  if (error instanceof RemoteFileChangedError) {
    throw new RemoteFileChangedError(t('This file changed while it was being read.'));
  }
  throw error;
}

/** Deduplicates resource failures at the source by `(reference, reason)`. */
export function createResourceFailureReporter(
  onFailure?: (failure: VisualizeResourceFailure) => void
): (reference: string, reason: string) => void {
  const reported = new Set<string>();
  return (reference, reason) => {
    if (!onFailure) return;
    const key = `${reference}\0${reason}`;
    if (reported.has(key)) return;
    reported.add(key);
    onFailure({ reference, reason });
  };
}

/** Answers `frame`'s bridge requests with `fetcher` (which resolves and
 *  contains the reference). Only messages from the frame's own window count.
 *  Calls `onFailure` whenever a request fails. Requests past the in-flight cap wait for a slot. A late picture or sound
 *  cut off with the connection is read again once that is back. Returns the cleanup. */
export function servePageFetches(
  frame: HTMLIFrameElement,
  fetcher: PageFetcher,
  onFailure?: (failure: VisualizeResourceFailure) => void
): () => void {
  const report = createResourceFailureReporter(onFailure);
  let inflight = 0;
  let stopped = false;
  const waiting: Array<() => void> = [];
  const cutOff: Array<() => void> = [];
  const connected = (): void => {
    for (const ask of cutOff.splice(0)) ask();
  };
  const onMessage = (event: MessageEvent): void => {
    const target = frame.contentWindow;
    if (!target || event.source !== target) return;
    const data = event.data as { type?: unknown; id?: unknown; reference?: unknown } | null;
    if (!data || typeof data !== 'object') return;
    if (data.type !== PAGE_FETCH_REQUEST || typeof data.id !== 'number') return;
    const id = data.id;
    const reply = (message: Record<string, unknown>, transfer: Transferable[] = []): void => {
      if (stopped) return;
      target.postMessage({ type: PAGE_FETCH_RESPONSE, id, ...message }, '*', transfer);
    };
    if (typeof data.reference !== 'string' || !data.reference || data.reference.length > MAX_REFERENCE_LENGTH) {
      reply({ ok: false, status: 400 });
      return;
    }
    const reference = data.reference;
    const start = (): void => {
      inflight += 1;
      const finish = (message: Record<string, unknown>, transfer: Transferable[] = []): void => {
        inflight -= 1;
        reply(message, transfer);
        if (!stopped) waiting.shift()?.();
      };
      const ask = (): void => {
        fetcher(reference).then(
          ({ bytes, mime }) => {
            const body =
              bytes.byteOffset === 0 &&
              bytes.byteLength === bytes.buffer.byteLength &&
              bytes.buffer instanceof ArrayBuffer
                ? bytes.buffer
                : (bytes.slice().buffer as ArrayBuffer);
            finish({ ok: true, status: 200, mime, body }, [body]);
          },
          (error) => {
            if (!stopped && isLateReference(reference) && isRemoteConnectionInterruptedError(error)) {
              cutOff.push(ask);
              // A newer connection may have synced before the interruption surfaced.
              if (currentRemoteConnectionState() === 'connected') connected();
              return;
            }
            if (!stopped) report(normalizeResourceReference(reference), resourceFailureReason(error));
            finish({ ok: false, status: 404 });
          }
        );
      };
      ask();
    };
    // A document that replaced the frame's earlier one may ask while that one's reads still hold the slots.
    if (inflight < PAGE_FETCH_MAX_INFLIGHT) start();
    else waiting.push(start);
  };
  window.addEventListener('message', onMessage);
  window.addEventListener(REMOTE_CONNECTION_READY_EVENT, connected);
  return () => {
    stopped = true;
    waiting.length = 0;
    cutOff.length = 0;
    window.removeEventListener('message', onMessage);
    window.removeEventListener(REMOTE_CONNECTION_READY_EVENT, connected);
  };
}
