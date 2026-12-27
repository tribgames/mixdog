import assert from 'node:assert/strict';
import test from 'node:test';

import { browserAcceptLanguages, browserPartitionUserAgent, engineUserAgent } from './user-agent.ts';

const ELECTRON_DEFAULT =
  'Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) mixdog-desktop/0.9.171 Chrome/146.0.7680.216 Electron/41.10.6 Safari/537.36';
// Chrome sends the reduced form: the major version, the rest zeroed.
const CHROME =
  'Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/146.0.0.0 Safari/537.36';

test('the language list is the one Chrome seeds from the system languages', () => {
  assert.equal(browserAcceptLanguages(['ko-KR', 'en-US']), 'ko-KR,ko,en-US,en');
  assert.equal(browserAcceptLanguages(['en', 'en-GB']), 'en,en-GB');
  assert.equal(browserAcceptLanguages([]), '');
});

test('the product token is stripped whatever the app name is', () => {
  for (const product of ['Mixdog/1.2.3', 'MixdogDev/1.2.3', 'mixdog-desktop/0.9.171']) {
    const agent = browserPartitionUserAgent(
      `Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) ${product} Chrome/146.0.7680.216 Electron/41.10.6 Safari/537.36`
    );
    assert.equal(agent, CHROME, product);
  }
});

test('an agent string that already names Chrome alone is left untouched', () => {
  assert.equal(browserPartitionUserAgent(CHROME), CHROME);
});

test("the engine's own agent string is the app's without the app's token, for the page's agent string alone", () => {
  const versions = { chrome: '146.0.7680.216', electron: '41.10.6' };
  const engine = ELECTRON_DEFAULT.replace('mixdog-desktop/0.9.171 ', '');
  assert.equal(engineUserAgent(CHROME, versions), engine);
  assert.equal(engineUserAgent(engine, versions), engine, 'already the engine');
  assert.equal(engineUserAgent(CHROME.replace('Mozilla/', ''), versions), engine.replace('Mozilla/', ''), 'appVersion');
  for (const chosen of [
    'Custom/2.0',
    CHROME.replace('Chrome/146', 'Chrome/120'),
    'Mozilla/5.0 (Linux; Android 10; K) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/146.0.0.0 Mobile Safari/537.36',
  ]) {
    assert.equal(engineUserAgent(chosen, versions), chosen, 'an emulated agent string stays');
  }
});
