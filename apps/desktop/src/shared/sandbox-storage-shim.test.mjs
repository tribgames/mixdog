import assert from 'node:assert/strict';
import test from 'node:test';
import { JSDOM } from 'jsdom';

import { withSandboxStorageShim } from './sandbox-storage-shim.ts';

test('a page whose script uses localStorage runs in an opaque origin once the shim is first', () => {
  const page =
    '<!doctype html><html><head><title>t</title></head><body><script>' +
    'localStorage.setItem("tab", "2"); window.result = localStorage.getItem("tab");</script></body></html>';
  // jsdom's default about:blank origin is opaque: real storage throws there.
  const bare = new JSDOM(page, { runScripts: 'dangerously' });
  assert.equal(bare.window.result, undefined);
  const shimmed = new JSDOM(withSandboxStorageShim(page), { runScripts: 'dangerously' });
  assert.equal(shimmed.window.result, '2');
});
