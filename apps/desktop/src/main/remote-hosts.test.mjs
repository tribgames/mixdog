import assert from 'node:assert/strict';
import test from 'node:test';

import {
  externalLinkTarget,
  isRemoteHostNavigation,
  remoteHostPartition,
  remoteWindowTitle,
  remoteWindowUserAgent,
} from './remote-hosts.ts';

test('each host gets its own persistent partition', () => {
  const a = '0123456789abcdef';
  const b = 'fedcba9876543210';
  assert.notEqual(a, b);
  assert.equal(remoteHostPartition(a), `persist:remote-host-${a}`);
  assert.match(remoteWindowTitle('Office PC'), /Connected to Office PC/);
});

test('the window presents an ordinary browser so the page installs the relay shim', () => {
  const ua =
    'Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) mixdog/1.0.12 Chrome/140.0.0.0 Electron/41.0.0 Safari/537.36';
  const rewritten = remoteWindowUserAgent(ua, 'mixdog');
  assert.doesNotMatch(rewritten, /Electron/i);
  assert.doesNotMatch(rewritten, /mixdog\/1\.0\.12/);
  assert.match(rewritten, /Chrome\/140/);
  assert.match(rewritten, /MixdogDesktop\/1$/);
});

const DEVICE = '0123456789abcdef0123456789abcdef';
const LINK = `https://relay.example.com/d/${DEVICE}/`;

test('same-origin navigation stays in the window; links leave through the OS', () => {
  assert.equal(isRemoteHostNavigation(LINK, `https://relay.example.com/d/${DEVICE}/assets/x.js`), true);
  assert.equal(isRemoteHostNavigation(LINK, 'https://evil.example.com/'), false);
  assert.equal(isRemoteHostNavigation(LINK, 'garbage'), false);
  assert.equal(externalLinkTarget('https://example.com/a'), 'https://example.com/a');
  assert.equal(externalLinkTarget('mailto:a@example.com'), 'mailto:a@example.com');
  assert.equal(externalLinkTarget('file:///C:/Windows/system32/cmd.exe'), null);
  assert.equal(externalLinkTarget('javascript:alert(1)'), null);
});
