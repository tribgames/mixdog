import assert from 'node:assert/strict';
import { readdirSync, readFileSync } from 'node:fs';
import test from 'node:test';
import postcss from 'postcss';

const renderer = new URL('./', import.meta.url);
const desktop = new URL('./desktop/', import.meta.url);

/** Every rule selector of a sheet, @media rules included. */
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

// The custom provider dialog in Settings draws its key-source switch and "+ Add key" with these; Settings never
// loads the lazy Extensions layer (31-extensions.css), so they must be in the eager desktop sheets.
test('the segmented switch and list editor rules load with desktop.css, not only with the Extensions pane', () => {
  const eager = [...eagerSheets()].flatMap((href) => selectorsOf(new URL(href)));
  for (const selector of [
    '.mx-segmented button',
    '.mx-segmented.mx-segmented-compact button',
    '.mx-segmented button.active,\n.mx-segmented button[aria-pressed="true"]',
    '.extensions-mcp-list-row',
    '.extensions-mcp-list-row > button',
    '.extensions-mcp-list-add',
  ]) {
    assert.ok(eager.includes(selector), `${selector} is in an eager sheet`);
  }
});

test('each segmented switch and list editor rule has one home', () => {
  const shared = new Set(selectorsOf(new URL('form-list-controls.css', desktop)));
  const settings = new URL('./settings/', renderer);
  const sheets = [desktop, renderer, settings]
    .flatMap((dir) => readdirSync(dir).map((name) => new URL(name, dir)))
    .filter((url) => url.pathname.endsWith('.css') && !url.pathname.endsWith('/form-list-controls.css'));
  for (const url of sheets) {
    const repeated = selectorsOf(url).filter((selector) => shared.has(selector));
    assert.deepEqual(repeated, [], `${url.pathname.split('/').pop()} repeats form-list-controls.css rules`);
  }
});
