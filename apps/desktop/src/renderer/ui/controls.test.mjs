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
