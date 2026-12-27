import assert from 'node:assert/strict';
import test from 'node:test';
import { JSDOM } from 'jsdom';

import { sendConnectPage } from '../../../relay/lib/connect-page.mjs';
import { installTestDom } from './test-support/test-dom.mjs';

const connectHtml = () => {
  let body = '';
  sendConnectPage({ method: 'GET' }, { writeHead: () => ({ end: (html) => (body = html) }) });
  return body;
};

test('web pairing layer ignores the preview switch without the debug flag', async (t) => {
  const { pairingPreviewState } = await import('./remote-pairing-screen.ts');
  installTestDom(t, {
    jsdom: { url: 'https://relay.example/d/abc/?mxPairingPreview=waiting' },
    expose: ['localStorage', 'location'],
  });
  assert.equal(pairingPreviewState(), null);
});

test('/connect: auto-submit, Enter and the button start ONE redemption and the form waits', async () => {
  let calls = 0;
  const dom = new JSDOM(connectHtml(), {
    url: 'https://relay.example/connect',
    runScripts: 'dangerously',
    beforeParse(window) {
      Object.defineProperty(window.navigator, 'language', { value: 'ko-KR' });
      window.fetch = () => {
        calls += 1;
        return new Promise(() => undefined);
      };
    },
  });
  const { document } = dom.window;
  const input = document.getElementById('code');
  input.value = '123456';
  input.dispatchEvent(new dom.window.Event('input', { bubbles: true }));
  assert.equal(calls, 1, 'the sixth digit submits');
  assert.equal(input.disabled, true);
  assert.equal(document.getElementById('go').disabled, true);
  assert.equal(document.getElementById('go').textContent, '연결 중…');
  document.getElementById('go').click();
  input.dispatchEvent(new dom.window.KeyboardEvent('keydown', { key: 'Enter' }));
  assert.equal(calls, 1, 'no second redemption while one is in flight');
  assert.match(connectHtml(), /signal: abort\.signal/, 'the request is bounded');
});
