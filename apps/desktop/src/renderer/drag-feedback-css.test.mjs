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
  const selectors = selectorsOf(shared);
  for (const selector of [
    '[data-drag-handle~="grip"]',
    '[data-drag-handle~="grip"]:not([data-drag-invalid]):active,\n[data-drag-handle][data-dragging="true"]:not([data-drag-invalid])',
    '[data-drag-handle~="touch"]',
    '[data-drag-invalid]',
    '[data-reordering="true"]',
    '[data-drop-line="row"][data-drop-position]::before,\n[data-drop-line="row"][data-drop-position]::after',
    '[data-drop-line="row"][data-drop-position="before"]::after',
    '[data-drop-line="row"][data-drop-position="after"]::before',
  ]) {
    assert.ok(selectors.includes(selector), `${selector} is in drag-feedback.css`);
  }
  assert.ok(
    selectors.some((selector) => selector.startsWith('[data-drop-line="column"][data-drop-position]::before')),
    'the column line is shared'
  );
  assert.ok(
    selectors.some((selector) => selector.split(',')[0].trim() === '.mx-drop-zone'),
    'the drop zone outline is shared'
  );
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

// A captured handle carried grabbing over not-allowed, so two settings lists each patched the refusal back in.
test('a refusing handle shows not-allowed over grab and grabbing, from the shared sheet only', () => {
  const cursors = [];
  postcss.parse(readFileSync(shared, 'utf8')).walkDecls('cursor', (decl) => {
    cursors.push([decl.parent.selector, decl.value]);
  });
  const invalidAt = cursors.findIndex(([selector]) => selector === '[data-drag-invalid]');
  assert.equal(cursors[invalidAt]?.[1], 'not-allowed');
  for (const [index, [selector, value]] of cursors.entries()) {
    if (value === 'grab') assert.ok(index < invalidAt, `${selector} comes before the refusal it ties with`);
    if (value === 'grabbing')
      for (const part of selector.split(','))
        assert.match(part, /:not\(\[data-drag-invalid\]\)/, `${part.trim()} yields to a refusal`);
  }
  for (const url of otherSheets())
    for (const selector of selectorsOf(url))
      assert.ok(!/\[data-drag-invalid\]/.test(selector), `${url.pathname.split('/').pop()} styles a refusal itself`);
});
