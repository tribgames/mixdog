import assert from 'node:assert/strict';
import test from 'node:test';
import { PROBE_REDACTED, probeLocation } from './renderer-probe.ts';

test('a location keeps only a file name and position, or a code name; anything else is redacted', () => {
  assert.equal(probeLocation('file:///C:/Users/someone/project/out/index-abc.js'), 'index-abc.js');
  assert.equal(probeLocation('https://localhost:5173/src/renderer/App.tsx?t=123&token=secret#frag'), 'App.tsx');
  assert.equal(probeLocation('https://host/a/b/chunk.js:12:7'), 'chunk.js:12:7');
  assert.equal(probeLocation('index-abc.js:40:2'), 'index-abc.js:40:2');
  assert.equal(probeLocation('Window.requestAnimationFrame'), 'Window.requestAnimationFrame');
  assert.equal(probeLocation('please fix the login bug in my repo'), PROBE_REDACTED);
  assert.equal(probeLocation('C:\\Users\\someone\\secret.txt'), PROBE_REDACTED);
  assert.equal(probeLocation('/home/someone/notes.md'), PROBE_REDACTED);
  assert.equal(probeLocation('https://host/path/'), PROBE_REDACTED);
});
