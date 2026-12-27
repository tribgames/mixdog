import assert from 'node:assert/strict';
import test from 'node:test';
import { runInNewContext } from 'node:vm';

import { CHROME_LIKENESS_SCRIPT } from './chrome-likeness.ts';

/** A frame's world as the script meets it: the engine says `denied` for
 *  every permission nobody granted. */
function frame({
  secure = true,
  top = 'self',
  engineState = 'denied',
  chrome = {},
  refused = [],
  hostAnswers = true,
} = {}) {
  /** The host's side of the state question: `prompt` unless a person refused. */
  class XMLHttpRequest {
    open(_method, url) {
      this.url = new URL(url);
    }
    send() {
      if (!hostAnswers) throw new Error('blocked by the page CSP');
      const prompt = !refused.includes(this.url.searchParams.get('name'));
      this.responseText = JSON.stringify({ prompt });
    }
  }
  class PermissionStatus {
    constructor(name) {
      this._name = name;
    }
    get name() {
      return this._name;
    }
    get state() {
      return engineState;
    }
  }
  const Notification = function Notification() {};
  Object.defineProperty(Notification, 'permission', { get: () => engineState, configurable: true });
  const window = {
    isSecureContext: secure,
    location: { origin: 'https://site.test', href: 'https://site.test/app' },
    chrome,
    PermissionStatus,
    Notification,
    performance: {
      timeOrigin: 1_000_000,
      now: () => 42,
      getEntriesByType: () => [
        {
          type: 'navigate',
          responseStart: 100,
          domContentLoadedEventEnd: 300,
          loadEventEnd: 500,
          nextHopProtocol: 'h2',
        },
      ],
      getEntriesByName: () => [{ startTime: 200 }],
    },
  };
  window.top = top === 'self' ? window : top;
  runInNewContext(CHROME_LIKENESS_SCRIPT, { window, setTimeout, XMLHttpRequest, URL, URLSearchParams });
  return window;
}

test('a permission a person refused stays denied; only undecided ones read as prompt', () => {
  const read = (window, name) =>
    Reflect.get(window.PermissionStatus.prototype, 'state', new window.PermissionStatus(name));
  const page = frame({ refused: ['notifications', 'video_capture'] });
  assert.equal(read(page, 'notifications'), 'denied');
  assert.equal(page.Notification.permission, 'denied');
  assert.equal(read(page, 'video_capture'), 'denied');
  assert.equal(read(page, 'geolocation'), 'prompt', 'an undecided one still reads as prompt');
  const unanswered = frame({ hostAnswers: false });
  assert.equal(read(unanswered, 'geolocation'), 'denied', 'without the host the engine answer stands');
});
