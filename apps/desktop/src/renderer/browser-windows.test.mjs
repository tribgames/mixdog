import assert from 'node:assert/strict';
import test from 'node:test';

import { installTestDom } from './test-support/test-dom.mjs';

const { window } = installTestDom(null, { expose: ['navigator'] });
Object.defineProperty(window.navigator, 'userAgent', { configurable: true, value: 'Electron' });

let hear;
let told = [];
window.BroadcastChannel = class {
  set onmessage(listener) {
    hear = (data) => listener({ data });
  }
  postMessage(note) {
    told.push(note);
  }
  close() {}
};
let happen;
window.mixdogDesktop = {
  separate: {
    on(listener) {
      happen = listener;
      return () => {};
    },
  },
};

const { onBrowserPageAddressRequested, requestBrowserPage } = await import('./browser-page-request.ts');
const { resetBrowserWindows } = await import('./browser-windows.ts');
resetBrowserWindows();

const settled = () => new Promise((resolve) => setImmediate(resolve));

for (const [type, kind] of [
  ['closed', 'browser'],
  ['closed', 'conversation'],
  ['putBack', 'conversation'],
  ['moved', 'browser'],
]) {
  test(`a link opens here once the window of the ${kind} ended (${type})`, async () => {
    const sessionId = `${kind}-${type}`;
    const part = { kind, sessionId };
    const key = `${kind}:${sessionId}`;
    const here = [];
    const stop = onBrowserPageAddressRequested(sessionId, (url) => here.push(url));
    hear({ type: 'stands', part, on: true });
    told = [];
    requestBrowserPage(sessionId, 'https://example.com/there');
    await settled();
    assert.deepEqual([told.at(-1).type, told.at(-1).key, here], ['asked', key, []]);
    // Main destroys the window: its page has no time to say that it leaves.
    happen({ type, key, part });
    assert.deepEqual(told.at(-1), { type: 'stands', part, on: false }, 'the other windows hear it too');
    requestBrowserPage(sessionId, 'https://example.com/here');
    assert.deepEqual(here, ['https://example.com/here']);
    stop();
  });
}
