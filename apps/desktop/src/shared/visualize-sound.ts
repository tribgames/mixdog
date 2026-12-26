import { withHeadScript } from './sandbox-storage-shim';
import { VISUALIZE_FEEDBACK_TAG } from './visualize-feedback';

// First in the head of every framed page the core's page server answers: the sound script below is run from outside, after a
// short page has run, and could not find what that already plays with no element in its document. `early-sound.js` beside
// the core's page server is byte-identical (page-policy-parity.test.mjs).
const EARLY_SOUND_SOURCE = `(function () {
  if (window.parent === window) return;
  var contexts = [];
  var players = [];
  function alive() {
    return players.map(function (one) { return one.deref(); }).filter(Boolean);
  }
  function note(owner, method, keep) {
    var proto = window[owner] && window[owner].prototype;
    var original = proto && proto[method];
    if (typeof original !== 'function') return;
    proto[method] = function () {
      keep(this);
      return original.apply(this, arguments);
    };
  }
  function keepContext(node) {
    if (contexts.indexOf(node.context) < 0) contexts.push(node.context);
  }
  note('AudioNode', 'connect', keepContext);
  note('AudioScheduledSourceNode', 'start', keepContext);
  note('AudioBufferSourceNode', 'start', keepContext);
  note('HTMLMediaElement', 'play', function (player) {
    var known = alive();
    if (known.indexOf(player) >= 0) return;
    players = known.concat(player).map(function (one) { return new WeakRef(one); });
  });
  Object.defineProperty(window, '__mixdogVisualizeEarlySound', {
    value: function () { return { contexts: contexts.slice(), players: alive() }; }
  });
})();`;

export const earlySoundScript = (): string => EARLY_SOUND_SOURCE;

// Plain ES5, run in a page and, on the desktop, in every frame inside it: what cannot be seen makes no sound. `target` is
// the window above, whose word (`seen`) it takes and hands on to the frames below. `alone`: nothing runs this in the
// frames below, so one that may sound is emptied while unseen and loaded again when shown.
const SOUND_SOURCE = String.raw`(function (target, alone) {
  if (!target || target === window) return false;
  var TAG = '${VISUALIZE_FEEDBACK_TAG}';
  var TELL_MS = 500;
  var on = true;
  var players = [];
  var contexts = [];
  var roots = [document];
  var below = new WeakSet();
  var heldBelow = [];
  var pressed = [];
  var emptied = [];
  var lateBelow = new WeakSet();
  var early = window.__mixdogVisualizeEarlySound;
  // What this frame started before the script came may be out of its reach.
  var late = typeof early !== 'function' && (document.readyState !== 'loading' || document.scripts.length > 0);
  var places = null;
  var told = '[false,[]]';
  var tellTimer = 0;
  var Media = window.HTMLMediaElement && window.HTMLMediaElement.prototype;
  var play = Media && Media.play;
  var pause = Media && Media.pause;
  var Context = (window.AudioContext || {}).prototype;
  var suspend = Context && Context.suspend;
  var resume = Context && Context.resume;

  function send(to, message) {
    message[TAG] = 1;
    to.postMessage(message, '*');
  }
  function all(selector) {
    var out = [];
    for (var i = 0; i < roots.length; i++) out.push.apply(out, roots[i].querySelectorAll(selector));
    return out;
  }
  function without(list, item) { return list.filter(function (one) { return one !== item; }); }

  // A muted loop that starts by itself is decoration, and so is a clip without a sound track; a video the user started is not.
  function silent(node) {
    return node.muted || node.volume === 0 ||
      (node.currentTime > 0 && node.webkitVideoDecodedByteCount > 0 && node.webkitAudioDecodedByteCount === 0);
  }
  function matters(player) { return player.asked || !silent(player.node); }
  function playerOf(node) {
    for (var i = 0; i < players.length; i++) if (players[i].node === node) return players[i];
    return null;
  }
  function known(node) {
    var player = playerOf(node);
    if (player) return player;
    players = players.filter(function (one) { return one.node.isConnected || !one.node.paused || one.rested; });
    player = { node: node, asked: false, rested: false, place: null, started: false };
    players.push(player);
    var events = ['playing', 'volumechange', 'timeupdate', 'pause', 'ended', 'emptied'];
    for (var e = 0; e < events.length; e++) node.addEventListener(events[e], check);
    return player;
  }
  function pressedNow() { return Boolean(navigator.userActivation && navigator.userActivation.isActive); }
  function onPlay(node) {
    var player = known(node);
    if (on) player.rested = false;
    if (pressedNow()) player.asked = player.started = true;
    if (player.place !== null) stand(player);
    check({ type: 'play' });
  }
  function check(event) {
    for (var i = 0; !on && i < players.length; i++) {
      var player = players[i];
      if (player.node.paused || player.node.ended || !matters(player)) continue;
      player.rested = true;
      pause.call(player.node);
    }
    if (event && event.type === 'timeupdate') {
      if (!tellTimer) tellTimer = setTimeout(tell, TELL_MS);
    } else tell();
  }

  function noteContext(context) {
    // An offline one makes no sound.
    if (!context || typeof context.close !== 'function') return;
    for (var i = 0; i < contexts.length; i++) if (contexts[i].context === context) return;
    var entry = { context: context, rested: false };
    contexts.push(entry);
    context.addEventListener('statechange', function () {
      if (context.state === 'closed') contexts = without(contexts, entry);
      else restContext(entry);
      tell();
    });
    restContext(entry);
    tell();
  }
  function entryOf(context) {
    noteContext(context);
    for (var i = 0; i < contexts.length; i++) if (contexts[i].context === context) return contexts[i];
    return {};
  }
  function restContext(entry) {
    if (on || entry.context.state !== 'running') return;
    entry.rested = true;
    suspend.call(entry.context).catch(function () {});
  }

  // Where each player stands, by its place among the document's; and whether anything was stopped here.
  function tell() {
    clearTimeout(tellTimer);
    tellTimer = 0;
    var list = document.querySelectorAll('audio, video');
    var standing = [];
    for (var i = 0; i < list.length; i++) {
      var player = playerOf(list[i]);
      if (player && player.place !== null) standing.push({ at: i, time: player.place });
      else if (player && matters(player) && list[i].currentTime > 0 && !list[i].ended) standing.push({ at: i, time: list[i].currentTime });
    }
    var held = heldBelow.length > 0 ||
      contexts.some(function (entry) { return entry.rested; }) ||
      players.some(function (one) { return one.rested && one.node.paused && !one.node.ended; });
    var now = JSON.stringify([held, standing]);
    if (now === told) return;
    told = now;
    send(target, { type: 'media', held: held, places: standing });
  }

  function wrap(owner, name, make) {
    var original = owner && owner[name];
    if (typeof original === 'function') owner[name] = make(original);
  }
  // As for a page a browser does not let play yet: the promise waits.
  function never() { return new Promise(function () {}); }
  wrap(Media, 'play', function (original) {
    return function () {
      var player = known(this);
      if (places) place();
      if (player.place !== null && !pressedNow()) return never();
      if (!on && matters(player)) return never();
      var result = original.apply(this, arguments);
      onPlay(this);
      return result;
    };
  });
  wrap(Media, 'pause', function (original) {
    return function () {
      var player = playerOf(this);
      if (player) player.rested = false;
      return original.apply(this, arguments);
    };
  });
  wrap(Context, 'resume', function (original) {
    return function () {
      entryOf(this).rested = !on;
      return on ? original.apply(this, arguments) : never();
    };
  });
  wrap(Context, 'suspend', function (original) {
    return function () {
      entryOf(this).rested = false;
      return original.apply(this, arguments);
    };
  });
  // Nothing sounds that was not connected or started.
  function noting(original) {
    return function () {
      var result = original.apply(this, arguments);
      noteContext(this.context);
      return result;
    };
  }
  wrap(window.AudioNode && window.AudioNode.prototype, 'connect', noting);
  wrap(window.AudioScheduledSourceNode && window.AudioScheduledSourceNode.prototype, 'start', noting);
  wrap(window.AudioBufferSourceNode && window.AudioBufferSourceNode.prototype, 'start', noting);
  wrap(window.SpeechSynthesis && window.SpeechSynthesis.prototype, 'speak', function (original) {
    return function () { if (on) original.apply(this, arguments); };
  });
  wrap(window.Element.prototype, 'attachShadow', function (original) {
    return function () {
      var root = original.apply(this, arguments);
      roots.push(root);
      root.addEventListener('play', heardPlay, true);
      return root;
    };
  });
  function heardPlay(event) {
    if (!event.target || event.target.nodeType !== 1) return;
    if (places) place();
    onPlay(event.target);
  }
  addEventListener('play', heardPlay, true);

  function emptyFrame(frame) {
    if (emptied.indexOf(frame) >= 0 || (!frame.src && !frame.hasAttribute('srcdoc'))) return;
    emptied.push(frame);
    // Replaced, not navigated: an entry of history would take the phone's Back press.
    frame.contentWindow.location.replace('about:blank');
  }
  // Something still sounds: the frames below that this script came late to are loaded again when shown.
  function emptyLate() {
    if (on) return;
    all('iframe').forEach(function (frame) {
      if (lateBelow.has(frame.contentWindow)) emptyFrame(frame);
      else if (below.has(frame.contentWindow)) send(frame.contentWindow, { type: 'empty' });
    });
  }
  // A frame here that this script does not run in. Only one the user pressed, or one allowed to start by itself, can sound.
  function restOther(frame) {
    if (!alone || below.has(frame.contentWindow)) return;
    var src = frame.src || '';
    if (/^https:\/\/(www\.)?youtube(-nocookie)?\.com\/.*[?&]enablejsapi=1/.test(src)) {
      frame.contentWindow.postMessage('{"event":"command","func":"pauseVideo","args":""}', '*');
      return;
    }
    if (/^https:\/\/player\.vimeo\.com\//.test(src)) {
      frame.contentWindow.postMessage('{"method":"pause"}', '*');
      return;
    }
    if (pressed.indexOf(frame) < 0 && document.activeElement !== frame && !/autoplay/.test(frame.allow || '')) return;
    emptyFrame(frame);
  }
  function fillFrame(frame) {
    if (!frame.isConnected) return;
    if (frame.hasAttribute('srcdoc')) frame.srcdoc = frame.srcdoc;
    else frame.contentWindow.location.replace(frame.src);
  }
  addEventListener('blur', function () {
    setTimeout(function () {
      var node = document.activeElement;
      if (node && node.tagName === 'IFRAME' && pressed.indexOf(node) < 0) pressed.push(node);
    }, 0);
  });

  function seen(value) {
    if (on === value) return;
    on = value;
    var frames = all('iframe');
    var lateHere = false;
    for (var i = 0; i < frames.length; i++) {
      if (!frames[i].contentWindow) continue;
      send(frames[i].contentWindow, { type: 'seen', on: on });
      if (!on) restOther(frames[i]);
      if (!on && lateBelow.has(frames[i].contentWindow)) lateHere = true;
    }
    if (on) {
      var back = emptied;
      emptied = [];
      pressed = [];
      back.forEach(fillFrame);
      return;
    }
    if (window.speechSynthesis && window.speechSynthesis.speaking) window.speechSynthesis.cancel();
    noteStarted();
    contexts.forEach(restContext);
    check();
    if (lateHere) send(target, { type: 'late' });
  }

  // Shown again, a player waits for its own controls. What has none (Web Audio, an element outside the document) goes on
  // with the user's next press in the page, once the page's own handlers had their say.
  function onPress(event) {
    if (!on || !event.isTrusted) return;
    setTimeout(function () {
      if (!on) return;
      contexts.forEach(function (entry) {
        if (!entry.rested) return;
        entry.rested = false;
        resume.call(entry.context).catch(function () {});
      });
      players.forEach(function (player) {
        if (!player.rested || player.node.isConnected || !player.node.paused) return;
        player.rested = false;
        play.call(player.node).catch(function () {});
      });
      tell();
    }, 0);
  }
  addEventListener('click', onPress, true);
  addEventListener('keydown', onPress, true);

  // Players of a page that was let go stand where they were, and do not start by themselves.
  function place() {
    var list = document.querySelectorAll('audio, video');
    places = (places || []).filter(function (one) {
      var node = list[one.at];
      if (!node) return true;
      var player = known(node);
      if (player.asked) return false;
      player.place = one.time;
      var events = ['loadedmetadata', 'durationchange', 'progress', 'canplay'];
      for (var e = 0; e < events.length; e++) node.addEventListener(events[e], function () { stand(player); });
      stand(player);
      return false;
    });
  }
  // Its source may come late, and each new one lets autoplay start it again; before it is loaded, or where it cannot be
  // sought, the browser puts it back to 0. The place is kept until it took.
  function stand(player) {
    if (player.place === null) return;
    var node = player.node;
    if (!player.started) {
      pause.call(node);
      player.rested = true;
    }
    if (node.readyState < 1) return;
    var ranges = node.seekable;
    var to = isFinite(node.duration) ? Math.min(player.place, node.duration) : player.place;
    if (ranges.length && ranges.end(ranges.length - 1) >= to) {
      player.place = null;
      node.currentTime = to;
    } else if (player.started) player.place = null;
  }
  function noteStarted() {
    all('audio, video').forEach(function (node) { if (!node.paused && !playerOf(node)) onPlay(node); });
  }
  document.addEventListener('DOMContentLoaded', function () { place(); noteStarted(); tell(); });
  addEventListener('load', function () { place(); noteStarted(); places = null; tell(); });

  addEventListener('message', function (event) {
    var message = event.data;
    // Only the browser's own: a page cannot say to itself that it is seen.
    if (!event.isTrusted || !event.source || !message || message[TAG] !== 1) return;
    if (event.source === target) {
      if (message.type === 'seen') seen(message.on === true);
      else if (message.type === 'empty') emptyLate();
      else if (message.type === 'media-to' && Array.isArray(message.places)) {
        places = message.places;
        if (document.readyState !== 'loading') { place(); tell(); }
      }
      return;
    }
    if (message.type !== 'sounds' && message.type !== 'media' && message.type !== 'late') return;
    var mine = all('iframe').some(function (frame) { return frame.contentWindow === event.source; });
    if (!mine) return;
    if (message.type === 'late') { send(target, { type: 'late' }); return; }
    heldBelow = without(heldBelow, event.source);
    if (message.type === 'sounds') {
      below.add(event.source);
      if (message.late === true) lateBelow.add(event.source);
      else lateBelow.delete(event.source);
      if (!on && message.late === true) send(target, { type: 'late' });
      send(event.source, { type: 'seen', on: on });
    } else if (message.held === true) heldBelow.push(event.source);
    tell();
  }, true);
  if (typeof early === 'function') {
    var started = early();
    started.contexts.forEach(noteContext);
    started.players.forEach(function (node) { if (!node.paused) onPlay(node); });
  }
  noteStarted();
  send(target, late ? { type: 'sounds', late: true } : { type: 'sounds' });
  return true;
})`;

/** For a page's frame on the desktop and for each frame inside it (host-sound.ts). */
export function visualizeSoundScript(): string {
  return `(${SOUND_SOURCE})(window.parent, false)`;
}

/** The script for tests: told by, and telling, `targetExpression` instead. */
export function visualizeSoundScriptFor(targetExpression: string, alone = false): string {
  return `(${SOUND_SOURCE})(${targetExpression}, ${alone})`;
}

/** A remote pane's self-contained page with the script inlined first in its head. */
export function withVisualizeSoundScript(html: string): string {
  return withHeadScript(html, `(${SOUND_SOURCE})(window.parent, true)`);
}
