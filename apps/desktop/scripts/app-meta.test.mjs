import assert from 'node:assert/strict';
import { mkdirSync, mkdtempSync, readFileSync, readdirSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import test from 'node:test';

import { appMetaElement, stampAppMeta, verifyAppMeta } from './app-meta.mjs';

const SHELL = 'a'.repeat(64);

function fixture(t) {
  const root = mkdtempSync(join(tmpdir(), 'mixdog-app-meta-'));
  t.after(() => rmSync(root, { recursive: true, force: true }));
  const put = (path, text) => {
    mkdirSync(join(root, path, '..'), { recursive: true });
    writeFileSync(join(root, path), text);
  };
  put('apps/desktop/package.json', JSON.stringify({ name: 'mixdog-desktop', version: '1.0.0' }));
  put('CHANGELOG.md', '## v1.0.0 - 2026-01-01\n\n- First.\n');
  put('changelog/ko.md', '## v1.0.0 - 2026-01-01\n\n- 처음.\n');
  const renderer = join(root, 'out/renderer');
  put(
    'out/renderer/index.html',
    `<html><head>${appMetaElement({})}<meta name="mixdog-shell-version" content="${SHELL}"></head></html>`
  );
  put('out/renderer/desktop-pet.html', `<html><head>${appMetaElement({})}</head></html>`);
  put('out/renderer/plain.html', '<html><head></head></html>');
  const meta = (page = 'index.html') =>
    JSON.parse(/id="mixdog-app-meta">([^<]*)</.exec(readFileSync(join(renderer, page), 'utf8'))[1]);
  const shellVersion = () =>
    /name="mixdog-shell-version" content="([a-f0-9]+)"/.exec(readFileSync(join(renderer, 'index.html'), 'utf8'))[1];
  return { root, renderer, put, meta, shellVersion };
}

test('a stamped renderer reports the package version and ships every changelog', async (t) => {
  const { root, renderer, meta } = fixture(t);
  stampAppMeta(renderer, root);
  verifyAppMeta(renderer, root);
  for (const page of ['index.html', 'desktop-pet.html']) {
    assert.equal(meta(page).version, '1.0.0');
    assert.deepEqual(Object.keys(meta(page).changelog), ['en', 'ko']);
  }
  const ko = await import(`${new URL(meta().changelog.ko, `file:///${renderer.replace(/\\/g, '/')}/`).href}`);
  assert.equal(ko.default, '## v1.0.0 - 2026-01-01\n\n- 처음.\n');
  assert.equal(readFileSync(join(renderer, 'plain.html'), 'utf8'), '<html><head></head></html>');
  const before = readFileSync(join(renderer, 'index.html'), 'utf8');
  stampAppMeta(renderer, root);
  assert.equal(readFileSync(join(renderer, 'index.html'), 'utf8'), before, 'restamping the same sources changes nothing');
});

test('a release bump fails verification until the output is restamped', (t) => {
  const { root, renderer, put, meta, shellVersion } = fixture(t);
  stampAppMeta(renderer, root);
  const released = shellVersion();
  assert.notEqual(released, SHELL, 'the shell version covers the metadata');
  put('apps/desktop/package.json', JSON.stringify({ name: 'mixdog-desktop', version: '1.0.1' }));
  assert.throws(() => verifyAppMeta(renderer, root), /reports version 1\.0\.0, apps\/desktop\/package\.json is 1\.0\.1/);
  stampAppMeta(renderer, root);
  verifyAppMeta(renderer, root);
  put('CHANGELOG.md', '## v1.0.1 - 2026-01-02\n\n- Second.\n\n## v1.0.0 - 2026-01-01\n\n- First.\n');
  assert.throws(() => verifyAppMeta(renderer, root), /ships a en changelog that differs/);
  stampAppMeta(renderer, root);
  verifyAppMeta(renderer, root);
  assert.equal(meta().version, '1.0.1');
  assert.notEqual(shellVersion(), released);
  assert.equal(readdirSync(join(renderer, 'assets/changelog')).length, 2, 'superseded changelogs are removed');
});

test('a renderer without the metadata element is refused', (t) => {
  const { root } = fixture(t);
  const empty = join(root, 'empty');
  mkdirSync(empty);
  assert.throws(() => stampAppMeta(empty, root), /carries #mixdog-app-meta/);
  assert.throws(() => verifyAppMeta(empty, root), /carries #mixdog-app-meta/);
});
