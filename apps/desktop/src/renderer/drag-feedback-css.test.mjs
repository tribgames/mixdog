import assert from 'node:assert/strict';
import { readdirSync, readFileSync } from 'node:fs';
import test from 'node:test';
import postcss from 'postcss';

const renderer = new URL('./', import.meta.url);
const desktop = new URL('./desktop/', import.meta.url);
const shared = new URL('drag-feedback.css', desktop);

const selectorsOf = (url) => {
  const selectors = [];
  postcss.parse(readFileSync(url, 'utf8')).walkRules((rule) => selectors.push(rule.selector));
  return selectors;
};

/** The sheets desktop.css pulls in eagerly, following nested @imports. */
function eagerSheets(url = new URL('desktop.css', renderer), seen = new Set()) {
  if (seen.has(url.href)) return seen;
  seen.add(url.href);
  postcss.parse(readFileSync(url, 'utf8')).walkAtRules('import', (rule) => {
    const path = rule.params.match(/["']([^"']+)["']/)?.[1];
    if (path?.endsWith('.css')) eagerSheets(new URL(path, url), seen);
  });
  return seen;
}

const otherSheets = () =>
  [desktop, renderer, new URL('./settings/', renderer)]
    .flatMap((dir) => readdirSync(dir).map((name) => new URL(name, dir)))
    .filter((url) => url.pathname.endsWith('.css') && url.href !== shared.href);

// Every drag surface marks its DOM with these; a lazy pane must not be what loads them.
test('the shared drag feedback loads with desktop.css', () => {
  assert.ok(eagerSheets().has(shared.href), 'drag-feedback.css is imported eagerly');
});

// The insertion line and the source dim were copy-pasted into six sheets; one copy drifting changed one surface only.
test('the insertion line, its dot and the source dim have one home', () => {
  const dot = 'radial-gradient(circle 4px at 4px 4px, var(--mx-accent) 98%, transparent)';
  for (const url of otherSheets()) {
    const name = url.pathname.split('/').pop();
    postcss.parse(readFileSync(url, 'utf8')).walkDecls((decl) => {
      assert.ok(!decl.value.includes(dot), `${name} paints its own drop-line dot (${decl.parent.selector})`);
      if (decl.prop === 'opacity' && /\[data-reordering="true"\]/.test(decl.parent.selector))
        assert.fail(`${name} dims a reordering item itself (${decl.parent.selector})`);
    });
    for (const selector of selectorsOf(url))
      assert.ok(!/\[data-drop-line/.test(selector), `${name} styles data-drop-line (${selector})`);
  }
});

test('the cover over the composer wears the accent: its border, and the text and icon on it', () => {
  const values = {};
  for (const sheet of ['15-composer.css', '23-route-editor.css'])
    postcss.parse(readFileSync(new URL(sheet, desktop), 'utf8')).walkRules('.task-drop-overlay', (rule) => {
      rule.walkDecls((decl) => {
        values[decl.prop] = decl.value;
      });
    });
  assert.match(values.border, /dashed/);
  assert.equal(values['border-color'], 'var(--mx-accent)');
  assert.equal(values.color, 'var(--mx-text-accent)');
});
