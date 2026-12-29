/** A page asks for nothing of a request any more (`id`): what is still built for it ends. */
export const PAGE_FETCH_CANCEL = 'mixdog-page-fetch-cancel';
const FRAME_READY = 'mixdog-frame-ready';
const FRAME_DOCUMENT = 'mixdog-frame-document';

/** The srcdoc of a frame that shows a file of its page: it asks the page for the file its `src` names, which the frame itself
 *  never goes to, as that is an address of the server the app came from. It is written into markup: no `"` and no `&`. */
export const FRAME_LOADER = `<script>(function(){var page=window.parent;function take(event){if(event.source!==page)return;var data=event.data;if(!data||data.type!=='${FRAME_DOCUMENT}')return;window.removeEventListener('message',take);document.open();document.write(new TextDecoder().decode(data.body));document.close()}window.addEventListener('message',take);window.addEventListener('load',function(){page.postMessage({type:'${FRAME_READY}'},'*')})})()</script>`;
/** Marks a frame whose srcdoc was built with its page, from the file its `src` still names. */
export const FRAME_BUILT_ATTRIBUTE = 'data-mixdog-frame';

/** A hash no empty file has: a refused script or stylesheet reports an error, as one that cannot be reached does. */
export const REFUSED_INTEGRITY = `sha256-${'A'.repeat(43)}=`;

const inPage = (value: string): string => JSON.stringify(value).replace(/</g, '\\u003c');

/** The part of the page fetch bridge (its functions are in scope; plain ES5, no `</script`) for what a script adds to the page
 *  by address: frames, and the scripts and stylesheets no fetch of the page answers. */
export const PAGE_FRAME_SOURCE = `
  var LOADER = ${inPage(FRAME_LOADER)};
  var BUILT = ${inPage(FRAME_BUILT_ATTRIBUTE)};
  var SELF = new URL(BASE).pathname;
  var setNative = window.Element.prototype.setAttribute;
  var FramePrototype = window.HTMLIFrameElement.prototype;
  var frameSrc = Object.getOwnPropertyDescriptor(FramePrototype, 'src');
  function fileUrl(raw) { return raw && raw.trim() ? pageUrl(raw) : null; }
  function keyOf(url) { return url.pathname + url.search; }
  function isLoader(frame) { return frame.getAttribute('srcdoc') === LOADER; }
  function isOurs(frame) { return isLoader(frame) || frame.hasAttribute(BUILT); }
  // shown: the file the frame shows; null while it is still to be shown. ready: its loader waits for it. job: the read of it.
  // asked: what the page in the frame waits for, by its own numbers. built: the address the frame was built with its page from.
  function stateOf(frame) {
    var state = frame.__mixdogFrame;
    if (state) return state;
    var built = frame.hasAttribute(BUILT) ? fileUrl(frame.getAttribute('src')) : null;
    state = frame.__mixdogFrame = { shown: built && keyOf(built), ready: false, job: null, asked: Object.create(null), built: built && built.href };
    return state;
  }
  // Frames something is read for.
  var busy = [];
  function reads(frame) { if (busy.indexOf(frame) < 0) busy.push(frame); }
  function stop(state) {
    if (state.job) drop(state.job);
    state.job = null;
    for (var id in state.asked) drop(state.asked[id]);
    state.asked = Object.create(null);
  }
  if (window.MutationObserver) {
    new MutationObserver(function () {
      if (!busy.length) return;
      busy = busy.filter(function (frame) {
        var state = stateOf(frame);
        if (frame.isConnected) return state.job || Object.keys(state.asked).length > 0;
        stop(state);
        return false;
      });
    }).observe(document, { subtree: true, childList: true });
  }
  function readFrame(frame) {
    var state = stateOf(frame);
    stop(state);
    state.shown = null;
    state.ready = true;
    var url = fileUrl(frame.getAttribute('src'));
    if (!url) { frame.removeAttribute('srcdoc'); return; }
    var handle = state.job = {};
    reads(frame);
    request(url.pathname + url.hash, null, handle, 'frame').then(function (reply) {
      if (state.job !== handle || !frame.contentWindow) return;
      state.job = null;
      state.ready = false;
      state.shown = keyOf(url);
      var body = reply.body || new ArrayBuffer(0);
      frame.contentWindow.postMessage({ type: ${inPage(FRAME_DOCUMENT)}, body: body }, '*', [body]);
    });
  }
  function showInFrame(frame, raw) {
    var url = fileUrl(raw);
    if (!isOurs(frame)) {
      // A srcdoc of the page's own goes before the address.
      if (url && !frame.hasAttribute('srcdoc')) setNative.call(frame, 'srcdoc', LOADER);
      frameSrc.set.call(frame, raw);
      return;
    }
    var state = stateOf(frame);
    var inner = frame.contentWindow;
    // While there is a srcdoc, the address alone goes nowhere.
    frameSrc.set.call(frame, raw);
    if (inner && url && url.hash && state.shown === keyOf(url)) {
      inner.location.replace('about:srcdoc' + url.hash);
      return;
    }
    stop(state);
    if (inner && /^\\s*about:blank/i.test(raw)) {
      // Replaced, not pushed, here and below: an entry of the frame's would take the phone's next Back press.
      state.shown = 'about:';
      state.ready = false;
      inner.location.replace(raw.trim());
      return;
    }
    if (!url) {
      state.shown = state.built = null;
      frame.removeAttribute(BUILT);
      frame.removeAttribute('srcdoc');
      return;
    }
    if (inner && state.ready) { readFrame(frame); return; }
    var wasShown = state.shown !== null;
    state.shown = url.href === state.built ? keyOf(url) : null;
    if (frame.hasAttribute(BUILT) && !state.shown) {
      state.built = null;
      frame.removeAttribute(BUILT);
      setNative.call(frame, 'srcdoc', LOADER);
    } else if (inner && wasShown) inner.location.replace('about:srcdoc');
  }
  // The frame has loaded once its file has, not the loader before it.
  function holdLoad(event) {
    var frame = event.target;
    if (frame.localName === 'iframe' && isLoader(frame) && stateOf(frame).shown === null) event.stopImmediatePropagation();
  }
  document.addEventListener('load', holdLoad, true);
  Object.defineProperty(FramePrototype, 'src', {
    configurable: true,
    enumerable: frameSrc.enumerable,
    get: function () {
      // The document resolves it elsewhere than the page's file lies.
      var url = isOurs(this) ? fileUrl(this.getAttribute('src')) : null;
      return url ? url.href : frameSrc.get.call(this);
    },
    set: function (value) { showInFrame(this, String(value)); }
  });
  FramePrototype.setAttribute = function (name, value) {
    if (String(name).toLowerCase() === 'src') showInFrame(this, String(value));
    else setNative.apply(this, arguments);
  };

  // A frame written as markup gets its loader in the markup: the browser goes to its address as soon as it stands in the page.
  var elementHtml = Object.getOwnPropertyDescriptor(window.Element.prototype, 'innerHTML');
  function giveLoaders(root) {
    var given = false;
    Array.prototype.forEach.call(root.querySelectorAll('iframe[src]:not([srcdoc]), template'), function (element) {
      if (element.content) given = giveLoaders(element.content) || given;
      // What stands in a noscript is text here.
      else if (element.localName === 'iframe' && !element.closest('noscript') && fileUrl(element.getAttribute('src'))) {
        setNative.call(element, 'srcdoc', LOADER);
        given = true;
      }
    });
    return given;
  }
  // Parsed where nothing loads, as it will be in the page.
  function withLoaders(context, value) {
    if (!/<iframe/i.test(value)) return value;
    var inert = document.implementation.createHTMLDocument('').importNode(context, false);
    elementHtml.set.call(inert, value);
    return giveLoaders(inert.content || inert) ? elementHtml.get.call(inert) : value;
  }
  Object.defineProperty(window.Element.prototype, 'innerHTML', {
    configurable: true,
    enumerable: elementHtml.enumerable,
    get: elementHtml.get,
    set: function (value) { elementHtml.set.call(this, withLoaders(this, value)); }
  });
  var insertNative = window.Element.prototype.insertAdjacentHTML;
  window.Element.prototype.insertAdjacentHTML = function (place, value) {
    var isBeside = /^(?:beforebegin|afterend)$/i.test(place);
    insertNative.call(this, place, withLoaders(isBeside ? this.parentElement || document.createElement('body') : this, value));
  };

  // A frame's page asks its page, which asks the app: what it may read is what this page may.
  function frameOf(source) {
    var frames = document.querySelectorAll('iframe');
    for (var index = 0; index < frames.length; index += 1) if (frames[index].contentWindow === source) return frames[index];
    return null;
  }
  function relay(frame, source, data) {
    var state = stateOf(frame);
    var asked = state.asked;
    var handle = asked[data.id] = {};
    reads(frame);
    mediaRequest(data.reference, handle, data.as, data.at).then(function (reply) {
      if (asked[data.id] === handle) delete asked[data.id];
      if (handle.dropped) return;
      var message = { type: RESPONSE, id: data.id, ok: reply.ok, status: reply.status, mime: reply.mime, body: reply.body };
      if (data.as === 'media') { message.duration = reply.duration; message.next = reply.next; message.to = reply.to; }
      source.postMessage(message, '*', reply.body ? [reply.body] : []);
    });
  }
  window.addEventListener('message', function (event) {
    var data = event.data;
    if (!data || event.source === parentWindow || !event.source) return;
    if (data.type !== REQUEST && data.type !== CANCEL && data.type !== ${inPage(FRAME_READY)}) return;
    var frame = frameOf(event.source);
    if (!frame) return;
    event.stopImmediatePropagation();
    if (data.type === REQUEST) relay(frame, event.source, data);
    else if (data.type === CANCEL) { if (stateOf(frame).asked[data.id]) drop(stateOf(frame).asked[data.id]); }
    else if (isLoader(frame)) readFrame(frame);
  });

  // A script or stylesheet given an address of the page's: read, then given as one the browser runs.
  function byAddress(Type, name, read) {
    var property = Type && Object.getOwnPropertyDescriptor(Type.prototype, name);
    if (!property || !property.set) return;
    function set(element, value) {
      var url = fileUrl(value);
      var file = element.__mixdogFile = url && { address: url.href };
      if (!url) { property.set.call(element, value); return; }
      function give(address) {
        if (element.__mixdogFile !== file) return;
        if (address === null) element.integrity = ${inPage(REFUSED_INTEGRITY)};
        property.set.call(element, address === null ? BROKEN : address);
      }
      // What it is (type, rel, async) may be said after its address.
      Promise.resolve().then(function () { if (element.__mixdogFile === file) read(element, url, give, value); });
    }
    Object.defineProperty(Type.prototype, name, {
      configurable: true,
      enumerable: property.enumerable,
      get: function () { return this.__mixdogFile ? this.__mixdogFile.address : property.get.call(this); },
      set: function (value) { set(this, String(value)); }
    });
    Type.prototype.setAttribute = function (attribute, value) {
      if (String(attribute).toLowerCase() === name) set(this, String(value));
      else setNative.apply(this, arguments);
    };
  }
  var inOrder = Promise.resolve();
  byAddress(window.HTMLScriptElement, 'src', function (script, url, give) {
    var isModule = String(script.type).trim().toLowerCase() === 'module';
    var read = request(url.pathname, null, null, isModule ? 'module' : undefined).then(function (reply) {
      if (!reply.ok) return null;
      var address = URL.createObjectURL(new Blob([reply.body], { type: 'text/javascript' }));
      function release() { URL.revokeObjectURL(address); }
      script.addEventListener('load', release);
      script.addEventListener('error', release);
      return address;
    });
    if (script.async) { read.then(give); return; }
    inOrder = Promise.all([read, inOrder]).then(function (done) { give(done[0]); });
  });
  byAddress(window.HTMLLinkElement, 'href', function (link, url, give, raw) {
    if (!/(?:^|\\s)stylesheet(?:\\s|$)/i.test(link.rel)) { give(raw); return; }
    request(url.pathname, null, null, 'style').then(function (reply) {
      if (!reply.ok) { give(null); return; }
      var reader = new FileReader();
      reader.onload = function () { give(reader.result); };
      reader.readAsDataURL(new Blob([reply.body], { type: 'text/css' }));
    });
  });

  // This page is in a frame itself, its address given as the frame's was.
  if (HASH) {
    window.addEventListener('hashchange', function arrived(event) {
      window.removeEventListener('hashchange', arrived, true);
      event.stopImmediatePropagation();
    }, true);
    window.location.replace('about:srcdoc' + HASH);
  }
`;
