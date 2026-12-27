import assert from 'node:assert/strict';
import fs from 'node:fs';
import test from 'node:test';
import vm from 'node:vm';

import { ASSETS, asset } from './page-assets.test-helper.mjs';

/** A file holding several sources starts each with a `//@@ <export name>` line. */
function sections(name) {
  const parts = asset(name).split(/^\/\/@@ (\S+)\n/m);
  assert.equal(parts[0], '', `${name} starts with a section marker`);
  const result = {};
  for (let index = 1; index < parts.length; index += 2) result[parts[index]] = parts[index + 1].replace(/\n$/, '');
  return result;
}

test('every asset parses as page JavaScript once its placeholders are filled', () => {
  // custom-control.js and accessible-name.js are shared statement heads spliced in at
  // __MIXDOG_CUSTOM_CONTROL__ and __MIXDOG_ACCNAME__: they parse as part of their host scripts, not standalone.
  const head = asset('custom-control.js');
  const accname = asset('accessible-name.js');
  const filled = (text) =>
    text
      .replace(/__MIXDOG_CUSTOM_CONTROL__/g, () => head)
      .replace(/__MIXDOG_ACCNAME__/g, () => accname)
      .replace(/__MIXDOG_[A-Z_]+__/g, '(function() {})');
  const files = fs.readdirSync(ASSETS).filter((name) => name.endsWith('.js'));
  assert.equal(files.length, 19);
  for (const name of files.filter((file) => file !== 'custom-control.js' && file !== 'accessible-name.js')) {
    const bodies = asset(name).includes('//@@ ') ? Object.values(sections(name)) : [asset(name)];
    for (const body of bodies) {
      assert.doesNotThrow(() => new vm.Script(`(async () => (${filled(body)}))`), `${name} parses`);
    }
  }
});
