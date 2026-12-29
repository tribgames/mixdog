import { withHeadScript, withSandboxStorageShim } from '../shared/sandbox-storage-shim';
import type { PageFileBytes, PageMediaPlace, VisualizePaneSource, VisualizeResourceFailure } from '../shared/visualize';
import { t } from './i18n';
import { PAGE_FETCH_CANCEL, PAGE_FRAME_SOURCE } from './page-frame-bridge';
import { PAGE_MEDIA_SOURCE } from './page-media-player';
import { PAGE_VIDEO_POSTER_SOURCE } from './webview-video-poster';
import { onceConnected } from './remote-connection-state';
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
/** Such a picture that is not asked for before it is near the screen. */
export const LATE_WAIT_ATTRIBUTE = 'data-mixdog-wait';
/** Attributes of an element other than its src, as JSON: their value once the late references in it are addresses. */
export const LATE_ATTRIBUTES_ATTRIBUTE = 'data-mixdog-late-for';
/** What a stylesheet names such a picture by, before its number. */
const LATE_VARIABLE = '--mixdog-late-';

export const latePicture = (reference: string, width: number, height: number): string =>
  `${LATE_PICTURE}${reference.slice(LATE_SCHEME.length)},${encodeURIComponent(
    `<svg xmlns="http://www.w3.org/2000/svg" width="${width}" height="${height}"/>`
  )}`;

/** Such a picture in a stylesheet: nothing is drawn meanwhile. */
export const lateStyle = (reference: string): string =>
  `var(${LATE_VARIABLE}${reference.slice(LATE_SCHEME.length)}, url("${BROKEN_MEDIA}"))`;

/** The in-page half (plain ES5, no `</script`). `page` is the page's path
 *  relative to its root: relative URLs resolve against it. `address`: what a frame of another page names it by, whose
 *  fragment it is shown at. */
export function pageFetchBridgeScript(page: string, address = ''): string {
  const base = JSON.stringify(`${FAKE_ORIGIN}/${encodeURI(page)}`).replace(/</g, '\\u003c');
  return `(function () {
  var parentWindow = window.parent;
  if (!parentWindow || parentWindow === window) return;
  var ORIGIN = ${JSON.stringify(FAKE_ORIGIN)};
  var BASE = ${base};
  var HASH = new URL(${JSON.stringify(address).replace(/</g, '\\u003c')}, BASE).hash;
  var REQUEST = ${JSON.stringify(PAGE_FETCH_REQUEST)};
  var RESPONSE = ${JSON.stringify(PAGE_FETCH_RESPONSE)};
  var CANCEL = ${JSON.stringify(PAGE_FETCH_CANCEL)};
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
  // The address of a file of the page's project, or null for any other.
  function pageUrl(raw) {
    var url;
    try { url = new URL(String(raw), BASE); } catch (error) { return null; }
    if (url.origin === ORIGIN) return url;
    // An absolute URL built from the document's own address (Request objects,
    // new URL(x, location.href)) names the page's folder.
    if (/^https?:/.test(docDir) && url.href.indexOf(docDir) === 0) {
      try { return new URL(url.href.slice(docDir.length), BASE); } catch (error) { return null; }
    }
    return null;
  }
  function reference(raw) {
    var text = String(raw);
    var late = lateReference(text);
    if (late !== null) return late;
    if (text.slice(0, LATE_SCHEME.length) === LATE_SCHEME) return text;
    var url = pageUrl(text);
    return url && url.pathname;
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
  // Nobody waits for the answer any more. One not asked for yet is not, and the app ends what it is still building for one
  // that is; the promise is kept either way.
  function drop(handle) {
    if (handle.dropped) return;
    handle.dropped = true;
    if (handle.id && pending[handle.id]) parentWindow.postMessage({ type: CANCEL, id: handle.id }, '*');
  }
  function request(ref, signal, handle, as, at) {
    return new Promise(function (resolve, reject) {
      if (signal && signal.aborted) { reject(abortReason(signal)); return; }
      // A page is not shown inside itself.
      if (as === 'frame' && ref.split('#')[0] === SELF) { resolve({ ok: false, status: 404 }); return; }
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
        if (handle && handle.dropped) { settled = true; resolve({ ok: false, status: 0 }); return; }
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
        parentWindow.postMessage({ type: REQUEST, id: id, reference: ref, as: as, at: at }, '*');
      };
      if (active < MAX_INFLIGHT) entry.send();
      else waiting.push(entry);
    });
  }
  window.addEventListener('message', function (event) {
    if (event.source !== parentWindow) return;
    var data = event.data;
    if (!data || data.type !== RESPONSE || !pending[data.id]) return;
    var done = pending[data.id];
    delete pending[data.id];
    releaseSlot();
    done(data);
  });
  // Reads a file on whose first piece \`reply\` brought: each call the next piece, or null after the last.
  function piecesOf(ref, reply, signal, handle) {
    var next = reply.file === undefined ? null : reply.next;
    return function () {
      if (next === null) return Promise.resolve(null);
      return request(ref, signal, handle, 'piece', { file: reply.file, cursor: next }).then(function (piece) {
        if (!piece.ok) throw new TypeError('Failed to fetch');
        next = piece.next;
        return piece.body;
      });
    };
  }
  function streamOf(ref, reply, signal) {
    var nextPiece = piecesOf(ref, reply, signal);
    return new ReadableStream({
      start: function (stream) { stream.enqueue(new Uint8Array(reply.body)); },
      pull: function (stream) {
        return nextPiece().then(function (body) {
          if (body) stream.enqueue(new Uint8Array(body));
          else stream.close();
        });
      }
    });
  }
  // All of it, which the browser may put down as it comes; null when the rest cannot be read.
  function wholeOf(ref, reply, signal, handle) {
    var type = { type: reply.mime || '' };
    var pieces = [new Blob([reply.body], type)];
    var nextPiece = piecesOf(ref, reply, signal, handle);
    function more() {
      return nextPiece().then(function (body) {
        if (!body) return pieces.length > 1 ? new Blob(pieces, type) : pieces[0];
        pieces.push(new Blob([body]));
        return more();
      });
    }
    return more().catch(function () { return null; });
  }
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
        var headers = { 'Content-Type': reply.mime || 'application/octet-stream' };
        if (reply.file !== undefined) headers['Content-Length'] = String(reply.size);
        var body = reply.file === undefined ? reply.body : streamOf(ref, reply, signal);
        return new Response(String(method).toUpperCase() === 'HEAD' ? null : body, { status: 200, headers: headers });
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
        if (!reply.ok || reply.file === undefined) return reply;
        return wholeOf(job.ref, reply, null, job.handle).then(function (blob) {
          if (!blob) return { ok: false, status: 404 };
          if (xhr.responseType === 'blob') return { ok: true, mime: reply.mime, blob: blob };
          return blob.arrayBuffer().then(function (body) { return { ok: true, mime: reply.mime, body: body }; });
        });
      }).then(function (reply) {
        if (generation(xhr) !== current) return;
        job.done = true;
        var ok = !!reply.ok;
        var body = ok && reply.body ? reply.body : new ArrayBuffer(0);
        var mime = ok ? reply.mime || '' : '';
        var type = xhr.responseType;
        var text = type === 'arraybuffer' || type === 'blob' ? '' : new TextDecoder().decode(body);
        var response = text;
        if (type === 'arraybuffer') response = body;
        else if (type === 'blob') response = reply.blob || new Blob([body], { type: mime });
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
  // Media reads, and all a frame's page asks for, take half of what the app serves at once and wait their turn
  // beyond it: a page of many images is never refused, and its own fetches
  // keep the other half.
  var MEDIA_INFLIGHT = ${Math.floor(PAGE_FETCH_MAX_INFLIGHT / 2)};
  var mediaActive = 0;
  var mediaWaiting = [];
  function mediaRequest(ref, handle, as, at) {
    return new Promise(function (resolve) {
      var run = function () {
        mediaActive += 1;
        request(ref, null, handle, as, at).then(function (reply) {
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
  var OBJECT_BYTES_LIMIT = ${64 * 1024 * 1024};
  var objectBytes = 0;
  var SHOWN_BLOBS = 'img[src^="blob:"],audio[src^="blob:"],video[src^="blob:"],source[src^="blob:"]';
  var objectUrls = Object.create(null);
  var settledUrls = [];
  function touchObjectUrl(ref) {
    var index = settledUrls.indexOf(ref);
    if (index !== -1) settledUrls.splice(index, 1);
    settledUrls.push(ref);
  }
  // A sound may play without standing in the page.
  function isPlayed(held) { return !!held.player && !held.player.paused && held.player.currentSrc === held.url; }
  function trimObjectUrls() {
    var isFull = function () { return settledUrls.length > OBJECT_URL_LIMIT || objectBytes > OBJECT_BYTES_LIMIT; };
    if (!isFull()) return;
    var shown = Object.create(null);
    Array.prototype.forEach.call(document.querySelectorAll(SHOWN_BLOBS), function (element) {
      shown[element.getAttribute('src')] = true;
    });
    var index = 0;
    // The last one is just being given to who asked for it.
    while (isFull() && index < settledUrls.length - 1) {
      var key = settledUrls[index];
      var held = objectUrls[key];
      if (held.claims > 0 || (held.url && (shown[held.url] || isPlayed(held)))) { index += 1; continue; }
      settledUrls.splice(index, 1);
      delete objectUrls[key];
      objectBytes -= held.size;
      if (held.url) URL.revokeObjectURL(held.url);
    }
  }
  function objectUrl(ref) {
    var entry = objectUrls[ref];
    if (entry) {
      if (entry.settled) touchObjectUrl(ref);
      return entry;
    }
    entry = { settled: false, url: null, claims: 0, size: 0, player: null, result: null };
    objectUrls[ref] = entry;
    entry.result = mediaRequest(ref).then(function (reply) {
      return reply.ok ? wholeOf(ref, reply) : null;
    }).then(function (blob) {
      entry.settled = true;
      if (objectUrls[ref] !== entry) return { url: null };
      if (blob) {
        entry.url = URL.createObjectURL(blob);
        objectBytes += entry.size = blob.size;
      }
      touchObjectUrl(ref);
      trimObjectUrls();
      return { url: entry.url };
    });
    return entry;
  }
${PAGE_MEDIA_SOURCE}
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
      get: function () {
        if (!isLate(this)) return complete.get.call(this);
        // Asked by a script that waits for it.
        begin(this);
        return false;
      }
    });
  }
  var decode = ImagePrototype && ImagePrototype.decode;
  if (decode) {
    ImagePrototype.decode = function () {
      var element = this;
      if (!isLate(element)) return decode.call(element);
      begin(element);
      // One turn later: the same answer gives the element its address.
      return objectUrl(lateReference(element.getAttribute('src'))).result.then(function () {}).then(function () { return decode.call(element); });
    };
  }
  // The pictures past those read at once: each is read once it comes near the screen, or a script asks for it, and stays.
  var WAIT = '${LATE_WAIT_ATTRIBUTE}';
  var near = null;
  function waitFor(element) {
    // One with no place on the page never comes near: a script shows it elsewhere.
    if (element.onload || !element.getClientRects().length) { begin(element); return; }
    near = near || new IntersectionObserver(function (entries) {
      entries.forEach(function (entry) { if (entry.isIntersecting) begin(entry.target); });
    }, { root: document, rootMargin: '100%' });
    near.observe(element);
  }
  function begin(element) {
    if (!element.hasAttribute || !element.hasAttribute(WAIT)) return;
    if (near) near.unobserve(element);
    element.src = element.getAttribute('src');
  }
  var onload = window.HTMLElement && Object.getOwnPropertyDescriptor(window.HTMLElement.prototype, 'onload');
  if (ImagePrototype && onload && onload.set) {
    Object.defineProperty(ImagePrototype, 'onload', {
      configurable: true,
      enumerable: onload.enumerable,
      get: onload.get,
      set: function (value) { onload.set.call(this, value); begin(this); }
    });
    var listen = ImagePrototype.addEventListener;
    ImagePrototype.addEventListener = function (type) {
      listen.apply(this, arguments);
      if (type === 'load') begin(this);
    };
  }
  var ContextPrototype = window.CanvasRenderingContext2D && window.CanvasRenderingContext2D.prototype;
  var drawImage = ContextPrototype && ContextPrototype.drawImage;
  if (drawImage) {
    ContextPrototype.drawImage = function (picture) {
      begin(picture);
      return drawImage.apply(this, arguments);
    };
  }
  // Once \`element\` has loaded the address it was just given, has failed to, or is given another.
  function whenLoaded(element, done) {
    var watch = new MutationObserver(ended);
    function ended() {
      watch.disconnect();
      element.removeEventListener('load', ended);
      element.removeEventListener('error', ended);
      done();
    }
    element.addEventListener('load', ended);
    element.addEventListener('error', ended);
    watch.observe(element, { attributes: true, attributeFilter: ['src'] });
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
        element.removeAttribute(WAIT);
        if (late !== null) {
          latePending += 1;
          // The blank of a picture still loading, given to another element: it shows the blank too meanwhile.
          if (element.getAttribute('src') !== value) property.set.call(element, value);
        }
        var entry = MediaStreamSource && playerOf(element) ? playerUrl(ref, element) : objectUrl(ref);
        entry.claims += 1;
        entry.result.then(function (result) {
          entry.claims -= 1;
          var current = element.__mixdogSrc === value;
          if (current) {
            element.__mixdogSrc = undefined;
            property.set.call(element, result.url || BROKEN);
            var held = objectUrls[ref];
            if (held && held.url === result.url) held.player = playerOf(element);
          }
          if (late !== null) {
            var settle = function () {
              latePending -= 1;
              lateSettled();
            };
            // A lazy picture loads when it is scrolled to, and holds no page's load.
            if (current && element.localName === 'img' && element.loading !== 'lazy') whenLoaded(element, settle);
            else settle();
          }
          // A source already in a player is not read again on its own.
          var player = element.parentNode;
          if (current && result.url && window.HTMLSourceElement && element instanceof window.HTMLSourceElement && player && player.load) player.load();
        });
      }
    });
  });
  // Markup a script writes (innerHTML, setAttribute) sets the address without
  // the setter above: such an element is given its address again through it.
  var MEDIA = 'img[src],audio[src],video[src],source[src],[${LATE_MEDIA_ATTRIBUTE}],[${LATE_ATTRIBUTES_ATTRIBUTE}]';
  function adopt(element) {
    if (element.hasAttribute('${LATE_ATTRIBUTES_ATTRIBUTE}')) adoptAttributes(element);
    if (element.hasAttribute(WAIT)) { waitFor(element); return; }
    var late = element.getAttribute('${LATE_MEDIA_ATTRIBUTE}');
    if (late) {
      element.removeAttribute('${LATE_MEDIA_ATTRIBUTE}');
      element.src = late;
      return;
    }
    var raw = element.localName === 'image' ? null : element.getAttribute('src');
    if (!raw || element.__mixdogSrc === raw || reference(raw) === null) return;
    element.src = raw;
  }
  // Other attributes that name pictures: each is given once they are all here.
  function adoptAttributes(element) {
    var left = JSON.parse(element.getAttribute('${LATE_ATTRIBUTES_ATTRIBUTE}'));
    element.removeAttribute('${LATE_ATTRIBUTES_ATTRIBUTE}');
    Object.keys(left).forEach(function (name) {
      var urls = Object.create(null);
      latePending += 1;
      Promise.all((left[name].match(/mixdog-late:\\d+/g) || []).map(function (ref) {
        return keptUrl(ref).then(function (url) { urls[ref] = url; });
      })).then(function () {
        var value = left[name].replace(/mixdog-late:\\d+/g, function (ref) { return urls[ref] || BROKEN; });
        if (name === 'xlink:href') element.setAttributeNS('http://www.w3.org/1999/xlink', name, value);
        else element.setAttribute(name, value);
        // The element takes what the browser has loaded in the turn after this one.
        setTimeout(function () {
          latePending -= 1;
          lateSettled();
        });
      });
    });
  }
  // The address of a picture something other than a src shows, once the browser has loaded it: kept as long as the page.
  function keptUrl(ref) {
    var entry = objectUrl(ref);
    entry.claims += 1;
    return entry.result.then(function (result) {
      if (!result.url) return null;
      return new Promise(function (resolve) {
        var picture = new Image();
        picture.onload = picture.onerror = function () { resolve(result.url); };
        picture.src = result.url;
      });
    });
  }
  // Pictures of stylesheets: each is a variable there, given to the whole page once its picture is here.
  var LATE_VARIABLE = ${JSON.stringify(LATE_VARIABLE)};
  var styled = Object.create(null);
  var styleSheet = null;
  var styleRules = '';
  var newRules = 0;
  function wantStyle(css) {
    if (css.indexOf(LATE_VARIABLE) < 0) return;
    css.split(LATE_VARIABLE).slice(1).forEach(function (piece) {
      var id = parseInt(piece, 10);
      if (styled[id]) return;
      styled[id] = true;
      latePending += 1;
      keptUrl(LATE_SCHEME + id).then(function (url) {
        styleRules += LATE_VARIABLE + id + ':url("' + (url || BROKEN) + '");';
        newRules += 1;
        // Each change of it is a new style of every element.
        if (newRules === 1) setTimeout(giveStyles, 30);
      });
    });
  }
  function giveStyles() {
    if (!styleSheet) styleSheet = document.createElement('style');
    if (!styleSheet.isConnected) (document.head || document.documentElement).appendChild(styleSheet);
    styleSheet.textContent = ':root{' + styleRules + '}';
    latePending -= newRules;
    newRules = 0;
    lateSettled();
  }
  function wantStyles(root) {
    if (root.localName === 'style') wantStyle(root.textContent);
    if (root.style && root.hasAttribute('style')) wantStyle(root.getAttribute('style'));
    Array.prototype.forEach.call(root.querySelectorAll('style'), function (style) { wantStyle(style.textContent); });
    Array.prototype.forEach.call(root.querySelectorAll('[style*="' + LATE_VARIABLE + '"]'), function (element) {
      wantStyle(element.getAttribute('style'));
    });
  }
  if (window.MutationObserver) {
    new MutationObserver(function (records) {
      records.forEach(function (record) {
        if (record.type === 'attributes') {
          if (record.target.matches(MEDIA)) adopt(record.target);
          return;
        }
        if (record.target.localName === 'style' && record.target !== styleSheet) wantStyle(record.target.textContent);
        Array.prototype.forEach.call(record.addedNodes, function (node) {
          if (node.nodeType !== 1 || node === styleSheet) return;
          if (node.matches(MEDIA)) adopt(node);
          Array.prototype.forEach.call(node.querySelectorAll(MEDIA), adopt);
          wantStyles(node);
        });
      });
    }).observe(document, { subtree: true, childList: true, attributes: true, attributeFilter: ['src'] });
  }
  document.addEventListener('DOMContentLoaded', function () {
    // A page written whole is parsed before the observer hears of any of it. What is on the screen is asked for first.
    var media = Array.prototype.slice.call(document.querySelectorAll(MEDIA));
    media.filter(function (element) {
      var box = element.getBoundingClientRect();
      return box.width > 0 && box.bottom > 0 && box.top < window.innerHeight;
    }).forEach(adopt);
    wantStyles(document);
    media.forEach(adopt);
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
${PAGE_FRAME_SOURCE}${PAGE_VIDEO_POSTER_SOURCE}})();`;
}

/** `html` with the bridge first in its head. */
export function withPageFetchBridge(html: string, page: string): string {
  return withHeadScript(html, pageFetchBridgeScript(page));
}

/** `html`, a file another page shows in a frame by `address`, with what it needs to be read there: the storages its opaque origin lacks, and
 *  the bridge, which asks the page around it. */
export function withFramedPageBridge(html: string, page: string, address: string): string {
  return withSandboxStorageShim(withHeadScript(html, pageFetchBridgeScript(page, address)));
}

type PageFetcher = (reference: string) => Promise<PageFileBytes>;

/** What the page's scripts add to it by address: how it is built, and who hears of a frame that is not whole. */
interface PageBuilds {
  build?: VisualizePaneSource['build'];
  stream?: VisualizePaneSource['stream'];
  onFrameFailure?: (failure: VisualizeResourceFailure) => void;
}

const escapeText = (text: string): string => text.replace(/&/g, '&amp;').replace(/</g, '&lt;');

/** What a frame shows whose file cannot be read. The page can read it, so it hears no more than of a failed fetch: not why. */
const frameNotice = (reference: string): Uint8Array =>
  new TextEncoder().encode(
    `<!doctype html><meta name="color-scheme" content="light dark"><style>html{background:Canvas;color:CanvasText}body{margin:0;padding:12px;font:13px/1.5 system-ui,sans-serif;overflow-wrap:anywhere}</style><b>${escapeText(reference)}</b><br>${escapeText(t('Resource failed to load.'))}`
  );

/** Where a page's player asks its stream to go on; null: it opens it. */
function mediaPlace(value: unknown): PageMediaPlace | null {
  const { cursor, time } = (value ?? {}) as { cursor?: unknown; time?: unknown };
  if (typeof cursor === 'number' && Number.isSafeInteger(cursor) && cursor >= 0) return { cursor };
  return typeof time === 'number' && time >= 0 ? { time } : null;
}

/** Which piece of which opened file a page asks for. */
function piecePlace(value: unknown): { file: number; cursor: number } | null {
  const { file, cursor } = (value ?? {}) as { file?: unknown; cursor?: unknown };
  return typeof file === 'number' && typeof cursor === 'number' && Number.isSafeInteger(cursor) && cursor >= 0
    ? { file, cursor }
    : null;
}

/** The buffer that is `bytes` and no more, to be transferred. */
const wholeBuffer = (bytes: Uint8Array): ArrayBuffer =>
  bytes.byteOffset === 0 && bytes.byteLength === bytes.buffer.byteLength && bytes.buffer instanceof ArrayBuffer
    ? bytes.buffer
    : (bytes.slice().buffer as ArrayBuffer);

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
 *  cut off with the connection is read again once that is back. `builds` answers for what the page's scripts add to it by
 *  address; a frame it refuses says so itself. Returns the cleanup. */
export function servePageFetches(
  frame: HTMLIFrameElement,
  fetcher: PageFetcher,
  onFailure?: (failure: VisualizeResourceFailure) => void,
  builds?: PageBuilds
): () => void {
  const report = createResourceFailureReporter(onFailure);
  const reportFrame = createResourceFailureReporter(builds?.onFrameFailure);
  let inflight = 0;
  let stopped = false;
  const waiting: Array<() => void> = [];
  /** What is asked for, by the page's number for it: a document that replaced another counts from the start again. */
  const asked = new Map<AbortController, number>();
  /** The files the page was handed the first piece of, by the number it asks for the others with. */
  const files = new Map<number, NonNullable<PageFileBytes['rest']>>();
  let opens = 0;
  const opened = (rest: NonNullable<PageFileBytes['rest']>, next: number) => {
    opens += 1;
    files.set(opens, rest);
    return { file: opens, size: rest.size, next };
  };
  const onMessage = (event: MessageEvent): void => {
    const target = frame.contentWindow;
    if (!target || event.source !== target) return;
    const data = event.data as { type?: unknown; id?: unknown; reference?: unknown; as?: unknown; at?: unknown } | null;
    if (!data || typeof data !== 'object') return;
    if (typeof data.id !== 'number') return;
    if (data.type === PAGE_FETCH_CANCEL) for (const [stop, id] of asked) if (id === data.id) stop.abort();
    if (data.type !== PAGE_FETCH_REQUEST) return;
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
    const stop = new AbortController();
    asked.set(stop, id);
    // A document that replaced the frame's earlier one may ask while that one's reads still hold the slots.
    const inTurn = (start: () => void): void => {
      if (inflight < PAGE_FETCH_MAX_INFLIGHT) start();
      else waiting.push(start);
    };
    const done = (): void => {
      inflight -= 1;
      asked.delete(stop);
      if (!stopped) waiting.shift()?.();
    };
    if (data.as === 'media' || data.as === 'piece') {
      const media = data.as === 'media' ? mediaPlace(data.at) : null;
      const piece = data.as === 'piece' ? piecePlace(data.at) : null;
      const answer = async (): Promise<[Record<string, unknown>, Uint8Array]> => {
        if (data.as === 'piece') {
          const rest = piece && files.get(piece.file);
          if (!rest || piece.cursor >= rest.size) throw new Error('No such piece.');
          const bytes = await rest.read(piece.cursor, stop.signal);
          const next = piece.cursor + bytes.length;
          if (next >= rest.size) files.delete(piece.file);
          return [{ next: next < rest.size ? next : null }, bytes];
        }
        const stream = await builds?.stream?.(reference);
        if (!stream) throw new Error('This file is read whole.');
        if (!media)
          return [{ mime: stream.mime, duration: stream.duration }, (stream.init ?? new Uint8Array()).slice()];
        const { bytes, ...place } = await stream.segment(media, stop.signal);
        return [place, bytes];
      };
      inTurn(() => {
        inflight += 1;
        void onceConnected(answer, stop.signal)
          .then(
            ([message, bytes]) => {
              const body = wholeBuffer(bytes);
              reply({ ok: true, status: 200, ...message, body }, [body]);
            },
            (error) => {
              if (piece) files.delete(piece.file);
              if ((media || piece) && !stop.signal.aborted)
                report(normalizeResourceReference(reference), resourceFailureReason(error));
              reply({ ok: false, status: 404 });
            }
          )
          .finally(done);
      });
      return;
    }
    const as = data.as === 'frame' || data.as === 'style' || data.as === 'module' ? data.as : null;
    const reportAs = as === 'frame' ? reportFrame : report;
    const read = async (): Promise<PageFileBytes> => {
      if (!as) return fetcher(reference);
      if (!builds?.build) throw new Error(t('The page may only read its own project files.'));
      const { failures, ...built } = await builds.build(reference, as, stop.signal);
      if (!stopped) for (const failure of failures) reportAs(failure.reference, failure.reason);
      return built;
    };
    const start = (): void => {
      inflight += 1;
      const finish = (message: Record<string, unknown>, transfer: Transferable[] = []): void => {
        reply(message, transfer);
        done();
      };
      (isLateReference(reference) ? onceConnected(read, stop.signal) : read()).then(
        ({ bytes, mime, rest }) => {
          const body = wholeBuffer(bytes);
          finish({ ok: true, status: 200, mime, body, ...(rest ? opened(rest, body.byteLength) : {}) }, [body]);
        },
        (error) => {
          if (stop.signal.aborted) {
            finish({ ok: false, status: 404 });
            return;
          }
          const name = normalizeResourceReference(reference);
          reportAs(name, resourceFailureReason(error));
          const body = as === 'frame' ? wholeBuffer(frameNotice(name)) : undefined;
          finish({ ok: false, status: 404, ...(body ? { mime: 'text/html', body } : {}) }, body ? [body] : []);
        }
      );
    };
    inTurn(start);
  };
  window.addEventListener('message', onMessage);
  return () => {
    stopped = true;
    waiting.length = 0;
    for (const stop of asked.keys()) stop.abort();
    window.removeEventListener('message', onMessage);
  };
}
