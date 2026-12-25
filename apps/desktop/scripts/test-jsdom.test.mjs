import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { mkdtempSync, readdirSync, rmSync, utimesSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import test from 'node:test';

const desktop = fileURLToPath(new URL('..', import.meta.url));

// Imports jsdom the two ways tests do and reports what it was given.
const PROBE = `
const { createRequire } = await import('node:module');
const require = createRequire(import.meta.url);
const { JSDOM } = await import('jsdom');
const api = require('jsdom');
const utils = require('jsdom/lib/jsdom/living/generated/utils.js');
const { document } = new JSDOM('<style>p { color: red }</style><p>x</p>').window;
const p = document.querySelector('p');
console.log(JSON.stringify({
  names: Object.keys(api).sort(),
  same: api.JSDOM === JSDOM,
  color: document.defaultView.getComputedStyle(p).color,
  display: document.defaultView.getComputedStyle(p).display,
  implementation: Boolean(utils.implForWrapper(p)),
  type: p.constructor.name,
  bundled: Object.keys(require.cache).some((file) => /[\\\\/]jsdom[\\\\/][0-9a-f]{16}\\.cjs$/.test(file)),
}));
`;

test('test processes get the jsdom bundle once it is made, and it is jsdom', (t) => {
  const cache = mkdtempSync(join(tmpdir(), 'test-jsdom-'));
  const env = { ...process.env, MIXDOG_TEST_TSX_CACHE_DIR: cache };
  t.after(() => rmSync(cache, { recursive: true, force: true }));
  const run = (...args) => {
    const child = spawnSync(process.execPath, args, { cwd: desktop, env, encoding: 'utf8', windowsHide: true });
    assert.equal(child.status, 0, child.stderr);
    return child.stdout;
  };
  const probe = () =>
    JSON.parse(run('--import', './scripts/test-env.mjs', '--input-type=module', '--eval', PROBE).trim());

  const { bundled, ...packaged } = probe();
  assert.equal(bundled, false);
  assert.equal(packaged.type, 'HTMLParagraphElement');
  run('scripts/test-jsdom.mjs');
  assert.deepEqual(probe(), { ...packaged, bundled: true });

  // A bundle made by another Node is not taken, and neither checkout's build removes the other's.
  const folder = join(cache, 'jsdom');
  const bundles = () => readdirSync(folder).sort();
  const own = bundles();
  assert.equal(own.length, 2);
  const otherNode = `data:text/javascript,Object.defineProperty(process,'version',{value:'v0.0.1'})`;
  run('--import', otherNode, 'scripts/test-jsdom.mjs');
  const both = bundles();
  assert.equal(both.length, 4);
  assert.ok(own.every((name) => both.includes(name)));

  // A bundle no run has taken for days goes with the next build; taking one keeps it.
  const old = new Date(Date.now() - 4 * 24 * 60 * 60 * 1000);
  for (const name of both) utimesSync(join(folder, name), old, old);
  assert.equal(probe().bundled, true);
  run('--import', otherNode.replace('v0.0.1', 'v0.0.2'), 'scripts/test-jsdom.mjs');
  const left = bundles();
  assert.equal(left.length, 4);
  assert.ok(own.every((name) => left.includes(name)));
  assert.ok(both.some((name) => !left.includes(name)));
});
