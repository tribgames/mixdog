// The shared form controls: who names them, how a refusal reaches them, and the keys and buttons of each.
import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import { installTestDom } from '../test-support/test-dom.mjs';

installTestDom(null, {
  html: '<!doctype html><html><body></body></html>',
  expose: ['navigator', 'HTMLElement', 'Element', 'Node', 'getComputedStyle'],
});
window.matchMedia ??= () => ({ matches: false, addEventListener() {}, removeEventListener() {} });
const { createRoot } = await import('react-dom/client');
const { NumberField, PasswordField, SearchField, TextArea, TextField } = await import('./fields.tsx');
const { Field } = await import('./field.tsx');
const { Row } = await import('./group.tsx');
const { RadioGroup } = await import('./choice.tsx');
const { Segmented, Tabs } = await import('./segments.tsx');

const h = React.createElement;

async function show(t, element) {
  const host = document.body.appendChild(document.createElement('div'));
  const root = createRoot(host);
  await act(async () => root.render(element));
  t.after(async () => {
    await act(async () => root.unmount());
    host.remove();
  });
  return host;
}

test('a title names the control beside it and its error marks and describes that control alone', async (t) => {
  const host = await show(
    t,
    h(
      Row,
      { title: 'Frequency', error: 'No such time.' },
      h(TextField, { name: 'first' }),
      h(TextField, { name: 'second', label: 'Time of day' })
    )
  );
  const [first, second] = host.querySelectorAll('input');
  assert.equal(host.querySelector('label').htmlFor, first.id);
  assert.deepEqual([first.getAttribute('aria-label'), second.getAttribute('aria-label')], ['Frequency', 'Time of day']);
  assert.deepEqual([first.getAttribute('aria-invalid'), second.getAttribute('aria-invalid')], ['true', null]);
  const note = document.getElementById(first.getAttribute('aria-describedby'));
  assert.equal(note.textContent, 'No such time.');
  assert.equal(note.getAttribute('role'), 'alert');
});

test('a refusal with its cause stands under the field and shows the cause on demand', async (t) => {
  const host = await show(
    t,
    h(
      Field,
      { label: 'Address', error: { summary: 'Not reached.', error: new Error('ECONNREFUSED 10.0.0.1') } },
      h(TextArea)
    )
  );
  const area = host.querySelector('textarea');
  assert.equal(area.getAttribute('aria-invalid'), 'true');
  const note = document.getElementById(area.getAttribute('aria-describedby'));
  assert.match(note.textContent, /Not reached\./);
  await act(async () => note.querySelector('[aria-expanded]').click());
  assert.match(note.textContent, /ECONNREFUSED/);
});

test('a control without a name is reported', async (t) => {
  const said = [];
  t.mock.method(console, 'error', (line) => said.push(String(line)));
  await show(t, h(TextField));
  assert.ok(said.some((line) => /has no name/.test(line)));
});

test('the buttons inside a field change it as typing does', async (t) => {
  const seen = [];
  const Search = () => {
    const [value, setValue] = React.useState('abc');
    return h(SearchField, {
      label: 'Search',
      value,
      onChange: (next) => {
        seen.push(next);
        setValue(next);
      },
    });
  };
  const host = await show(
    t,
    h('div', null, [
      h(Search, { key: 's' }),
      h(NumberField, { key: 'n', label: 'Minutes', defaultValue: 5, max: 6, onChange: (next) => seen.push(next) }),
      h(PasswordField, { key: 'p', label: 'Key' }),
    ])
  );
  await act(async () => host.querySelector('[aria-label="Clear"]').click());
  assert.equal(document.activeElement.type, 'search');
  const [up] = host.querySelectorAll('.mx-field-steps button');
  await act(async () => up.click());
  await act(async () => up.click());
  assert.deepEqual(seen, ['', '6'], 'a step past the end changes nothing');
  const secret = host.querySelector('[aria-label="Key"]');
  assert.equal(secret.type, 'password');
  await act(async () => host.querySelector('[aria-label="Show password"]').click());
  assert.equal(secret.type, 'text');
  assert.ok(host.querySelector('[aria-label="Hide password"]'));
});

test('segments and tabs are one stop of the Tab key, and the arrows choose along them, past a disabled one', async (t) => {
  const picked = [];
  const host = await show(
    t,
    h('div', null, [
      h(Segmented, {
        key: 's',
        label: 'Window',
        value: 'a',
        options: [
          { value: 'a', label: 'A' },
          { value: 'b', label: 'B', disabled: true },
          { value: 'c', label: 'C' },
        ],
        onChange: (next) => picked.push(next),
      }),
      h(Tabs, {
        key: 't',
        value: 'two',
        items: [
          { id: 'one', label: 'One' },
          { id: 'two', label: 'Two' },
        ],
        onChange: (next) => picked.push(next),
      }),
    ])
  );
  const arrow = (from, key) =>
    act(async () => from.dispatchEvent(new window.KeyboardEvent('keydown', { key, bubbles: true, cancelable: true })));
  await arrow(host.querySelector('[data-value="a"]'), 'ArrowRight');
  await arrow(host.querySelector('[role="tab"][aria-selected="true"]'), 'ArrowRight');
  assert.deepEqual(picked, ['c', 'one']);
  for (const row of host.querySelectorAll('[role="radiogroup"], [role="tablist"]')) {
    assert.equal(row.querySelectorAll('[tabindex="0"]').length, 1);
  }
});

test('a list of choices is one group of radios', async (t) => {
  const picked = [];
  const host = await show(
    t,
    h(RadioGroup, {
      label: 'Who may open it',
      value: 'me',
      options: [
        { value: 'me', label: 'Only me' },
        { value: 'all', label: 'Everyone', description: 'With the link' },
      ],
      onChange: (next) => picked.push(next),
    })
  );
  const radios = [...host.querySelectorAll('input[type="radio"]')];
  assert.equal(new Set(radios.map((radio) => radio.name)).size, 1);
  assert.ok(radios[0].checked);
  await act(async () => radios[1].click());
  assert.deepEqual(picked, ['all']);
});
