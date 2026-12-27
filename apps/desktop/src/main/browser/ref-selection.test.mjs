// The page-world functions of `select` and of the control-state reads (native/core/crates/mixdog-browser-engine/assets/page/:
// select-native.js, custom-control.js, open-custom.js, pick-custom.js, read-select-options.js, read-checked.js) run in JSDOM the
// way the engine runs them: declared with the editability check (and the shared custom-control head) spliced in, applied to the
// ref's element in the element's own realm. `selectRef` below is the engine's loop (refs/select.rs) over those functions.
import assert from 'node:assert/strict';
import test from 'node:test';
import { JSDOM } from 'jsdom';

import { asset } from './page-assets.test-helper.mjs';

const EDITABILITY = asset('editability.js');
const CUSTOM_CONTROL = asset('custom-control.js');

function apply(element, name, args = []) {
  const source = asset(name)
    .split('__MIXDOG_CUSTOM_CONTROL__')
    .join(CUSTOM_CONTROL)
    .split('__MIXDOG_EDITABILITY__')
    .join(EDITABILITY);
  return element.ownerDocument.defaultView.eval(`(${source})`).apply(element, args);
}

const checked = (report) => {
  if (report?.error) throw new Error(report.error === 'stale' ? 'ref is stale' : report.error);
  return report ?? {};
};

const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));
const DROPDOWN_POLLS = 100;
const DROPDOWN_POLL_MS = 1;

async function selectCustom(element, values) {
  const [wanted, ...rest] = values;
  if (rest.length || !wanted?.trim()) throw new Error('custom dropdowns require exactly one non-empty value');
  checked(apply(element, 'open-custom.js'));
  for (let polls = 1; ; polls++) {
    const result = checked(apply(element, 'pick-custom.js', [wanted.trim()]));
    if (result.values) return result.values;
    if (!result.pending || polls >= DROPDOWN_POLLS) {
      throw new Error('no open option list was found for this control; take a fresh snapshot');
    }
    await sleep(DROPDOWN_POLL_MS);
  }
}

async function selectRef(element, values) {
  if (!values.length) throw new Error('select requires at least one value');
  const result = checked(apply(element, 'select-native.js', [values]));
  return result.custom ? selectCustom(element, values) : (result.values ?? []);
}

function fixture(html) {
  const dom = new JSDOM(html, { runScripts: 'outside-only', url: 'https://fixture.example/' });
  const prepareRealm = (view) => {
    view.HTMLElement.prototype.scrollIntoView = () => {};
    view.HTMLElement.prototype.getBoundingClientRect = () => ({ width: 20, height: 20, left: 0, top: 0 });
  };
  prepareRealm(dom.window);
  return { dom, prepareRealm };
}

test('native selection validates all requested options without changing state on failure', async () => {
  const f = fixture(
    `<select multiple>
      <option value="a">Alpha</option><option value="b" selected>Beta</option>
      <option value="disabled" disabled>Disabled</option>
      <optgroup disabled><option value="group">Group</option></optgroup>
      <option value="one">Duplicate</option><option value="two">Duplicate</option>
    </select>`
  );
  try {
    const select = f.dom.window.document.querySelector('select');
    let events = 0;
    select.addEventListener('input', () => events++);
    select.addEventListener('change', () => events++);
    for (const values of [['missing'], ['a', 'missing'], ['disabled'], ['group'], ['Duplicate']]) {
      await assert.rejects(selectRef(select, values), /matched|disabled|ambiguous/);
      assert.deepEqual(
        Array.from(select.selectedOptions, (option) => option.value),
        ['b']
      );
      assert.equal(events, 0);
    }
    select.multiple = false;
    await assert.rejects(selectRef(select, ['a', 'b']), /exactly one/);
    assert.equal(select.value, 'b');
    assert.equal(events, 0);
    select.multiple = true;
    const result = await selectRef(select, ['a', 'Beta']);
    assert.deepEqual(Array.from(result), ['a', 'b']);
    assert.deepEqual(
      Array.from(select.selectedOptions, (option) => option.value),
      ['a', 'b']
    );
    assert.equal(events, 2);
  } finally {
    f.dom.window.close();
  }
});
