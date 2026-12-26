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

// The usage window's days/hours and used/left switches: none of its own sheets draws them, so they must be in an eager one.
test('the segmented switch rules load with desktop.css', () => {
  const eager = [...eagerSheets()].flatMap((href) => selectorsOf(new URL(href)));
  for (const selector of [
    '.mx-segmented button',
    '.mx-segmented.mx-segmented-compact button',
    '.mx-segmented button.active,\n.mx-segmented button[aria-pressed="true"]',
  ]) {
    assert.ok(eager.includes(selector), `${selector} is in an eager sheet`);
  }
});

test('each segmented switch rule has one home', () => {
  const shared = new Set(selectorsOf(new URL('form-list-controls.css', desktop)));
  const sheets = [desktop, renderer, new URL('./settings/', renderer), new URL('./ui/', renderer)]
    .flatMap((dir) => readdirSync(dir).map((name) => new URL(name, dir)))
    .filter((url) => url.pathname.endsWith('.css') && !url.pathname.endsWith('/form-list-controls.css'));
  for (const url of sheets) {
    const repeated = selectorsOf(url).filter((selector) => shared.has(selector));
    assert.deepEqual(repeated, [], `${url.pathname.split('/').pop()} repeats form-list-controls.css rules`);
  }
});
