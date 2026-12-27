import { test } from 'node:test';
import assert from 'node:assert/strict';
import { JSDOM } from 'jsdom';

import { REMOTE_BROWSER_FALLBACKS } from './remote-browser-fallbacks.ts';
import { onBrowserPageRevealRequested } from './browser-page-request.ts';

async function withPhoneShell(answer, run) {
  const previousWindow = globalThis.window;
  globalThis.window = new JSDOM('', { url: 'https://relay.test/' }).window;
  const opened = [];
  const calls = [];
  window.open = (url) => {
    opened.push(url);
    return null;
  };
  window.mixdogNative = {
    platform: 'ios',
    version: '1.0.0',
    call: async (method, args) => {
      calls.push([method, args]);
      return answer(method, args);
    },
  };
  try {
    await run({ opened, calls });
  } finally {
    globalThis.window = previousWindow;
  }
}

test('the phone app opens web pages natively, the PC’s loopback pages still in its panel', async () => {
  const { createRemoteApi } = await import('./remote-shim-api.ts');
  await withPhoneShell(
    (method) => (method === 'getNativeCapabilities' ? { fileSave: 1, openExternal: 1 } : true),
    async ({ opened, calls }) => {
      const revealed = [];
      const stop = onBrowserPageRevealRequested((request) => revealed.push(request));
      try {
        const api = createRemoteApi({ call: async () => undefined, lastVisibleSessionIds: ['s9'] });
        await api.openExternal('https://accounts.example.com/auth?x=1');
        await api.openExternal('http://localhost:8000/docs');
        assert.deepEqual(calls, [
          ['getNativeCapabilities', undefined],
          ['openExternalUrl', { url: 'https://accounts.example.com/auth?x=1' }],
        ]);
        assert.deepEqual(opened, [], 'no window.open when the shell opened it');
        assert.deepEqual(revealed, [{ sessionId: 's9', url: 'http://localhost:8000/docs' }]);
      } finally {
        stop();
      }
    }
  );
});

test('only http(s) addresses leave the app', async () => {
  await withPhoneShell(
    (method) => (method === 'getNativeCapabilities' ? { openExternal: 1 } : true),
    async ({ opened, calls }) => {
      for (const url of ['javascript:alert(1)', 'file:///etc/passwd', 'intent://x#Intent;end', 'not a url']) {
        await assert.rejects(REMOTE_BROWSER_FALLBACKS.openExternal(url), TypeError, url);
      }
      assert.deepEqual(calls, []);
      assert.deepEqual(opened, []);
    }
  );
});
