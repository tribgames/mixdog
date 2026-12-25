import assert from 'node:assert/strict';
import { mkdir, writeFile } from 'node:fs/promises';
import { join } from 'node:path';
import test from 'node:test';
import { fileURLToPath } from 'node:url';

import { build } from 'esbuild';

import { withTempWorkspace } from '../../../scripts/electron-harness.mjs';
import { runElectronFixture } from './electron-fixture.test-helper.mjs';

const bundled = (relativePath) =>
  build({
    entryPoints: [fileURLToPath(new URL(relativePath, import.meta.url))],
    bundle: true,
    platform: 'node',
    format: 'cjs',
    external: ['electron'],
    write: false,
  }).then(({ outputFiles }) => outputFiles[0].contents);

const runFixture = (env) =>
  withTempWorkspace('mixdog-page-lists-', async (directory) => {
    const files = await Promise.all([
      bundled('./test-fixtures/page-lists.ts'),
      bundled('../../preload/browser-page.ts'),
      bundled('../../preload/browser-site.ts'),
    ]);
    await Promise.all([mkdir(join(directory, 'main')), mkdir(join(directory, 'preload'))]);
    const names = ['main/index.js', 'preload/browser-page.js', 'preload/browser-site.js'];
    await Promise.all(names.map((name, at) => writeFile(join(directory, name), files[at])));
    return runElectronFixture(join(directory, 'main/index.js'), 'PAGE_LISTS', {
      PAGE_LISTS_DIRECTORY: directory,
      ...env,
    });
  });

const near = (box, expected, label) =>
  assert.ok(
    ['x', 'y', 'width', 'height'].every((side) => Math.abs(box[side] - expected[side]) < 1),
    `${label}: ${JSON.stringify(box)}`
  );

for (const [rendering, env] of [
  ['GPU', {}],
  ['software', { PAGE_LISTS_SOFTWARE: '1' }],
  ['GPU at 150%', { PAGE_LISTS_SCALE: '1.5' }],
]) {
  test(`a page's open list is told with its place and answered in the engine's own list (${rendering})`, {
    timeout: 90_000,
    skip: process.platform !== 'win32' && 'Windows only',
  }, async () => {
    const seen = await runFixture(env);
    assert.equal(seen.agent, null, 'a list the agent opened is not put before the person');

    assert.ok(seen.select, JSON.stringify(seen));
    const { id, box, ...select } = seen.select;
    assert.match(id, /^list_\d+$/);
    near(box, { x: 50, y: 60, width: 120, height: 24 }, 'the select');
    assert.deepEqual(select, {
      kind: 'select',
      viewport: { width: 800, height: 600 },
      selected: 0,
      options: [
        { label: 'one' },
        { label: 'no', disabled: true },
        { label: 'two', group: 'Group' },
        { label: 'three', group: 'Off', disabled: true },
        { label: 'four' },
      ],
    });
    assert.equal(seen.elsewhere, null, 'a list stands only where the person opened it');
    assert.match(seen.disabledChoice, /changed/);
    assert.deepEqual(seen.refused, [null, false], 'a refused choice closes both lists');
    assert.match(seen.stale, /changed/);
    // Trusted input and change, and nothing of the keys that made the choice.
    assert.equal(seen.chosen[0], 'sent');
    assert.equal(seen.chosen[1].s, 'four');
    assert.deepEqual(seen.chosen[1].log, ['input:s', 'change:s']);
    assert.equal(seen.dismissed[1].open, false);
    assert.equal(seen.dismissed[1].s, 'four');
    assert.deepEqual(seen.dismissed[1].log, []);
    assert.equal(seen.byKey, 600);
    assert.equal(seen.far[1].big, 'row 450');
    assert.deepEqual(seen.far[1].log, ['input:big', 'change:big']);
    assert.equal(seen.multiple, null, 'a list box stays the page’s own');

    near(seen.suggestions.box, { x: 50, y: 160, width: 120, height: 24 }, 'the field');
    assert.deepEqual(seen.suggestions.options, [
      { label: 'apple' },
      { label: 'apricot' },
      { label: 'pear', detail: 'Birne' },
    ]);
    assert.deepEqual(seen.typed, ['apple', 'apricot']);
    assert.equal(seen.suggested[1].field, 'apricot');
    assert.deepEqual(
      seen.suggested[1].log.filter((entry) => !entry.startsWith('beforeinput')),
      ['input:field', 'change:field:untrusted']
    );
    assert.deepEqual(seen.left.log, [], 'the change is told once');

    assert.deepEqual(seen.away, { told: false, engineOpen: false }, 'a select outside the picture');
    assert.deepEqual(seen.unseen, { told: false, engineOpen: false }, 'a select nobody can see');
    near(seen.partly, { x: 0, y: 400, width: 30, height: 24 }, 'an element half out of the picture');
    assert.equal(seen.strayed, null, 'an element taken out of the picture under its list');
    assert.equal(seen.underFrame, null, 'a select its own frame does not show');
    for (const [name, labels] of [
      ['relabelled', ['first', 'other', 'third']],
      ['revalued', ['first', 'other', 'third']],
      ['hidden', ['first', 'other']],
      ['disabledSince', ['first', 'other']],
    ]) {
      const { answer, ...rest } = seen[name];
      assert.match(answer, /changed/, name);
      assert.deepEqual(rest, { value: 'first', labels, quick: true }, name);
    }
    assert.ok(seen.keysAfter.includes('keydown:shift'), 'no key of the page is swallowed after a refused choice');
    assert.equal(seen.rtl, true);
    assert.equal(seen.rtlArrow, true, 'the arrow of a right-to-left field is at its left');
    assert.deepEqual([seen.moved, seen.movedEngine], [null, false], 'a page another window shows leaves its list');

    near(seen.nested, { x: 332, y: 242, width: 120, height: 24 }, 'a select in a frame of another site');
    assert.equal(seen.nestedChoice, 'sent');
    assert.deepEqual(seen.nestedPage, ['y', ['input:inner', 'change:inner']]);
    assert.equal(seen.afterScroll, null);
    assert.equal(seen.nativeAfterScroll, false);
    near(seen.scrolledBox, { x: 50, y: 40, width: 120, height: 24 }, 'a scrolled page');
    near(seen.movedBox, { x: 70, y: 40, width: 120, height: 24 }, 'a select that moved');
    assert.equal(seen.afterRemoval, null);
    near(seen.zoomed, { x: 200, y: 40, width: 120, height: 24 }, 'a zoomed page');
    assert.equal(seen.afterNavigation, null);
  });
}
