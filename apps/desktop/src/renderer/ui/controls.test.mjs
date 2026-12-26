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
const { Segmented, tabPanel, Tabs } = await import('./segments.tsx');
const { Switch } = await import('./switch.tsx');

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

test('Home and End go to the ends of a row, a count belongs to its name, and a tab points at its page', async (t) => {
  const picked = [];
  const host = await show(
    t,
    h('div', null, [
      h(Segmented, {
        key: 's',
        label: 'View',
        value: 'b',
        options: [
          { value: 'a', label: 'Changes', count: 2 },
          { value: 'b', label: 'Stashes', count: 0 },
          { value: 'c', label: 'History' },
        ],
        onChange: (next) => picked.push(next),
      }),
      h(Tabs, {
        key: 't',
        panels: 'bot',
        value: 'one',
        items: [
          { id: 'one', label: 'One' },
          { id: 'two', label: 'Two' },
        ],
        onChange: (next) => picked.push(next),
      }),
      h('div', { key: 'p', ...tabPanel('bot', 'one') }),
    ])
  );
  const key = (from, name) =>
    act(async () =>
      from.dispatchEvent(new window.KeyboardEvent('keydown', { key: name, bubbles: true, cancelable: true }))
    );
  const segments = [...host.querySelectorAll('[role="radio"]')];
  assert.deepEqual(
    segments.map((segment) => segment.textContent),
    ['Changes 2', 'Stashes 0', 'History']
  );
  await key(segments[1], 'End');
  assert.equal(document.activeElement, segments[2]);
  await key(segments[1], 'Home');
  const [one, two] = host.querySelectorAll('[role="tab"]');
  await key(one, 'End');
  assert.equal(document.activeElement, two);
  assert.deepEqual(picked, ['c', 'a', 'two']);
  const page = host.querySelector('[role="tabpanel"]');
  assert.equal(one.getAttribute('aria-controls'), page.id);
  assert.equal(page.getAttribute('aria-labelledby'), one.id);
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

const switched = (t, props) => {
  const heard = [];
  let render;
  const Host = () => {
    const [given, setGiven] = React.useState(props(heard));
    render = (next) => act(async () => setGiven({ ...given, ...next }));
    return h(Switch, { label: 'Sounds', ...given });
  };
  return show(t, h(Host)).then((host) => {
    const box = host.querySelector('[role="switch"]');
    return { box, heard, press: () => act(async () => box.click()), render: (next) => render(next) };
  });
};

test('a switch shows what is stored: a refused change never stays shown', async (t) => {
  const plain = await switched(t, (heard) => ({ checked: false, onChange: (next) => heard.push(next) }));
  await plain.press();
  assert.deepEqual([plain.heard, plain.box.checked], [[true], false]);
  await plain.render({ checked: true });
  assert.equal(plain.box.checked, true);
});

test('a switch given the save shows the press while it runs, takes no other, and goes back when it is refused', async (t) => {
  let save;
  const { box, heard, press, render } = await switched(t, (heard) => ({
    checked: false,
    onChange: (next) => {
      heard.push(next);
      save = Promise.withResolvers();
      return save.promise;
    },
  }));
  const settle = (how, value) =>
    act(async () => {
      save.promise.catch(() => {});
      save[how](value);
    });
  await press();
  await render({ disabled: true });
  assert.deepEqual([box.checked, box.disabled, box.getAttribute('aria-disabled')], [true, false, 'true']);
  await press();
  assert.deepEqual([heard, box.checked], [[true], true]);
  await settle('resolve', { ok: true });
  assert.deepEqual([box.checked, box.disabled], [false, true], 'a save that changed nothing is not shown');
  await press();
  assert.deepEqual(heard, [true]);

  await render({ disabled: false });
  await press();
  const first = save;
  await press();
  await act(async () => first.resolve());
  assert.deepEqual([heard, box.checked], [[true, true, false], false], 'the last press is the one shown');
  await render({ checked: true });
  await settle('resolve', undefined);
  assert.equal(box.checked, true);
  await press();
  await render({ onChange() {} });
  await press();
  assert.equal(box.checked, true, 'a press without a save shows what is stored');
  await render({ checked: false, onChange: () => save.promise });
  save = Promise.withResolvers();

  const reported = [];
  const listeners = process.listeners('unhandledRejection');
  process.removeAllListeners('unhandledRejection');
  process.on('unhandledRejection', (reason) => reported.push(reason.message));
  t.after(() => {
    process.removeAllListeners('unhandledRejection');
    for (const listener of listeners) process.on('unhandledRejection', listener);
  });
  await press();
  await settle('reject', new Error('refused'));
  assert.equal(box.checked, false);
  await new Promise(setImmediate);
  assert.deepEqual(reported, ['refused']);
});

test('a switch whose save ends before its value comes back keeps the press until it does, or is refused', async (t) => {
  let save;
  const { box, press, render } = await switched(t, () => ({
    checked: false,
    onChange: () => {
      save = Promise.withResolvers();
      return save.promise;
    },
  }));
  await press();
  await act(async () => save.resolve(true));
  assert.equal(box.checked, true, 'stored, and not read back yet');
  await render({ label: 'Sound' });
  assert.equal(box.checked, true);
  await render({ checked: true });
  assert.equal(box.checked, true);
  await render({ checked: false });
  assert.equal(box.checked, false, 'what is read later shows as it is');
  await press();
  await act(async () => save.resolve(false));
  assert.equal(box.checked, false, 'refused');
});

test('Tab finds a stop where the chosen one is off or unknown', async (t) => {
  const options = [
    { value: 'a', id: 'a', label: 'A', disabled: true },
    { value: 'b', id: 'b', label: 'B' },
    { value: 'c', id: 'c', label: 'C' },
  ];
  const host = await show(
    t,
    h(
      'div',
      null,
      ['a', 'gone'].flatMap((value) => [
        h(Segmented, { key: `s${value}`, label: 'Window', value, options, onChange() {} }),
        h(Tabs, { key: `t${value}`, label: 'Pages', value, items: options, onChange() {} }),
      ])
    )
  );
  const stops = [...host.querySelectorAll('[role="radiogroup"], [role="tablist"]')].map((row) =>
    [...row.querySelectorAll('[tabindex="0"]')].map((stop) => stop.textContent).join()
  );
  assert.deepEqual(stops, ['B', 'B', 'B', 'B']);
});

test('a line whose title is hidden still says why its value is refused', async (t) => {
  const host = await show(
    t,
    h(Row, { title: 'Address', titleHidden: true, error: 'Not an address.' }, h(TextField, { name: 'address' }))
  );
  const described = host.querySelector('input').getAttribute('aria-describedby');
  assert.equal(document.getElementById(described)?.textContent, 'Not an address.');
});

test('only the control in error is marked, and the note is its own', async (t) => {
  const host = await show(
    t,
    h(
      Row,
      { title: 'Frequency', error: 'Not a cron expression.' },
      h(TextField, { name: 'kind' }),
      h(TextField, { name: 'cron', label: 'Cron expression', invalid: true })
    )
  );
  const [kind, cron] = host.querySelectorAll('input');
  assert.deepEqual([kind.getAttribute('aria-invalid'), cron.getAttribute('aria-invalid')], [null, 'true']);
  assert.equal(kind.getAttribute('aria-describedby'), null);
  assert.equal(document.getElementById(cron.getAttribute('aria-describedby')).textContent, 'Not a cron expression.');
});

test('a second control without a name of its own gets an id and a name, and is reported', async (t) => {
  const said = [];
  t.mock.method(console, 'error', (line) => said.push(String(line)));
  const host = await show(
    t,
    h(Row, { title: 'Hours' }, h(TextField, { key: 'a', name: 'from' }), h(TextField, { key: 'b', name: 'to' }))
  );
  const [from, to] = host.querySelectorAll('input');
  assert.equal(host.querySelector('label').htmlFor, from.id);
  assert.ok(to.id && to.id !== from.id);
  assert.deepEqual([from.getAttribute('aria-label'), to.getAttribute('aria-label')], ['Hours', 'Hours 2']);
  assert.ok(said.some((line) => /"Hours" holds more than one control/.test(line)));
});

test('a number of any step still moves by its buttons, within its bounds', async (t) => {
  const seen = [];
  const host = await show(
    t,
    h(NumberField, { label: 'Rate', step: 'any', max: 2, defaultValue: 0.5, onChange: (next) => seen.push(next) })
  );
  const [up, down] = host.querySelectorAll('.mx-field-steps button');
  for (const step of [up, up, down]) await act(async () => step.click());
  assert.deepEqual(seen, ['1.5', '2', '1']);
});
