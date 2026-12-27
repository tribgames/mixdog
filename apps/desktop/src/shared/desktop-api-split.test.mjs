import assert from 'node:assert/strict';
import fs from 'node:fs';
import test from 'node:test';
import { HOST_KEYS, OPTIONAL_UNPROVIDED } from './desktop-api-split.ts';

// The preload provides the host half only (window.mixdogDesktopHost); the direct half is composed in the renderer
// (core-direct/install.ts), some groups from their key lists, so only the host keys are looked for here.
test('the preload provides every host key outside OPTIONAL_UNPROVIDED', () => {
  const preload = ['index.ts', 'host-api.ts', 'browser-texture.ts']
    .map((name) => fs.readFileSync(new URL(`../preload/${name}`, import.meta.url), 'utf8'))
    .join(' ');
  const unprovided = new Set(OPTIONAL_UNPROVIDED);
  for (const key of Object.values(HOST_KEYS).flat()) {
    if (unprovided.has(key)) continue;
    const mentioned = new RegExp(`(^|[^A-Za-z0-9_])${key}([^A-Za-z0-9_]|$)`).test(preload);
    assert.ok(mentioned, `${key} is a host key but the preload never mentions it`);
  }
});
