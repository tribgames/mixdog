import assert from 'node:assert/strict';
import test from 'node:test';

import {
  BLOCKED_NETWORK_CSP,
  blockedNetworkMessage,
  isOutsideNetworkUrl,
  OUTSIDE_NETWORK_URL_PATTERNS,
} from './visualize-network-policy.ts';

test('the outside network is http, https, ws and wss only', () => {
  assert.deepEqual(OUTSIDE_NETWORK_URL_PATTERNS, ['http://*/*', 'https://*/*', 'ws://*/*', 'wss://*/*']);
  for (const url of ['http://a/', 'https://a/x', 'ws://a/', 'wss://a/'])
    assert.equal(isOutsideNetworkUrl(new URL(url)), true, url);
  for (const url of ['data:,x', 'blob:https://a/1', 'file:///x', 'about:blank'])
    assert.equal(isOutsideNetworkUrl(new URL(url)), false, url);
  assert.equal(blockedNetworkMessage('cdn.example', 'script'), 'cdn.example (script)');
});

test('the page CSP lists no network source, keeping inline code, data: and blob:', () => {
  assert.equal(BLOCKED_NETWORK_CSP, "default-src data: blob: 'unsafe-inline' 'unsafe-eval'");
  assert.doesNotMatch(BLOCKED_NETWORK_CSP, /https?:|wss?:|\*/);
});
