import assert from 'node:assert/strict';
import test, { after } from 'node:test';
import React, { act } from 'react';
import { installTestDom } from './test-support/test-dom.mjs';

const { restore } = installTestDom(null, {
  html: '<!doctype html><html><body></body></html>',
  jsdom: { url: 'https://mixdog.test/' },
  expose: ['Node', 'HTMLElement', 'Event', 'MutationObserver', 'getComputedStyle', 'navigator'],
  globals: {
    ResizeObserver: class {
      observe() {}
      disconnect() {}
    },
  },
});
after(restore);

const { createRoot } = await import('react-dom/client');
const { ComposerRouteLabel, NewTaskRoutePicker, routeLabelParts, useRouteLabelParts } = await import(
  './composer-route-label.tsx'
);
const { storeWorkflowOptions } = await import('./workflow-options-cache.ts');
const { ComposerModelLine } = await import('./ComposerFooter.tsx');
const { useMenuDismiss } = await import('./menu-dismiss.ts');
const { getComposerStyle, setComposerStyle } = await import('./composer-style-preference.ts');

const choice = (id, valueLabel) => ({ id, label: id, value: id, valueLabel, options: [], onSelect() {} });
const BOTH = [choice('workflow', 'Review'), choice('orchestration-mode', 'Swarm')];
const MODE_ONLY = [choice('orchestration-mode', 'Solo')];

let opened = 0;
function Line({ choices }) {
  const parts = useRouteLabelParts(choices);
  return React.createElement(
    'div',
    { className: 'composer-place' },
    React.createElement('button', { type: 'button', className: 'model-trigger', onClick: () => (opened += 1) }),
    parts && React.createElement(ComposerRouteLabel, { parts, choices, modelBeside: true })
  );
}

async function mount(props) {
  const host = document.createElement('div');
  document.body.append(host);
  const root = createRoot(host);
  await act(async () => root.render(React.createElement(Line, props)));
  return { host, unmount: () => act(async () => root.unmount()) };
}

test('composer style: "detail" by default, so the route label shows; "Normal" leaves it out', async (t) => {
  t.after(() => setComposerStyle('basic'));
  window.localStorage.clear();
  assert.equal(getComposerStyle(), 'detail');
  const detail = await mount({ choices: BOTH });
  assert.ok(detail.host.querySelector('.composer-route-label'));
  await detail.unmount();
  setComposerStyle('basic');
  const normal = await mount({ choices: BOTH });
  assert.equal(normal.host.querySelector('.composer-route-label'), null);
  await normal.unmount();
});

test('route label: on shows "workflow · mode", mode alone for one workflow, nothing without a mode', async (t) => {
  t.after(() => setComposerStyle('basic'));
  setComposerStyle('detail');
  const both = await mount({ choices: BOTH });
  assert.equal(both.host.querySelector('.composer-route-label').textContent, 'Review · Swarm');
  await both.unmount();
  const modeOnly = await mount({ choices: MODE_ONLY });
  assert.equal(modeOnly.host.querySelector('.composer-route-label').textContent, 'Solo');
  assert.equal(modeOnly.host.querySelector('.composer-route-label-workflow'), null);
  await modeOnly.unmount();
  const none = await mount({ choices: [choice('workflow', 'Review')] });
  assert.equal(none.host.querySelector('.composer-route-label'), null);
  await none.unmount();
});

test('composer style: the earlier route-label switch is cleared on the first save', () => {
  window.localStorage.clear();
  window.localStorage.setItem('mixdog.desktop.route-label.v1', 'on');
  setComposerStyle('simple');
  assert.equal(window.localStorage.getItem('mixdog.desktop.route-label.v1'), null);
  assert.equal(getComposerStyle(), 'simple');
  setComposerStyle('basic');
});

test('route label: a click opens the menu the model trigger opens', async (t) => {
  t.after(() => setComposerStyle('basic'));
  setComposerStyle('detail');
  const view = await mount({ choices: BOTH });
  opened = 0;
  await act(async () => view.host.querySelector('.composer-route-label').click());
  assert.equal(opened, 1);
  await view.unmount();
});

// Where the model's trigger stands elsewhere the label opens its own small menu
// of the choices, anchored to the label.
test('route label apart from the model: a click opens its own menu of the choices, and a pick closes it', async (t) => {
  t.after(() => setComposerStyle('basic'));
  setComposerStyle('detail');
  const picked = [];
  const mode = {
    ...choice('orchestration-mode', 'Solo'),
    value: 'solo',
    options: [
      { value: 'solo', label: 'Solo', description: 'One agent' },
      { value: 'swarm', label: 'Swarm', description: 'Many agents' },
    ],
    onSelect: (value) => picked.push(value),
  };
  const host = document.createElement('div');
  document.body.append(host);
  const root = createRoot(host);
  t.after(() => act(async () => root.unmount()));
  await act(async () =>
    root.render(
      React.createElement(
        'div',
        { className: 'composer-model-line' },
        React.createElement('button', { type: 'button', className: 'model-trigger', onClick: () => (opened += 1) }),
        React.createElement(ComposerRouteLabel, { parts: { workflow: '', mode: 'Solo' }, choices: [mode] })
      )
    )
  );
  opened = 0;
  const label = host.querySelector('.composer-route-label');
  await act(async () => label.click());
  const menu = document.querySelector('.composer-route-choices[role="menu"]');
  assert.ok(menu, 'its own menu opened');
  assert.equal(opened, 0, 'the model menu stayed shut');
  assert.equal(label.getAttribute('aria-expanded'), 'true');
  assert.deepEqual(
    [...menu.querySelectorAll('[role="menuitemradio"]')].map((option) => [
      option.textContent,
      option.getAttribute('aria-checked'),
    ]),
    [
      ['SoloOne agent', 'true'],
      ['SwarmMany agents', 'false'],
    ]
  );
  await act(async () => menu.querySelectorAll('[role="menuitemradio"]')[1].click());
  assert.deepEqual(picked, ['swarm']);
  assert.equal(document.querySelector('.composer-route-choices'), null, 'a pick closes it');
  assert.equal(label.getAttribute('aria-expanded'), 'false');
  // The checked option changes nothing, and still closes the menu.
  await act(async () => label.click());
  await act(async () => document.querySelector('.composer-route-choices [aria-checked="true"]').click());
  assert.deepEqual(picked, ['swarm']);
  assert.equal(document.querySelector('.composer-route-choices'), null, 'the checked option closes it too');
});

// The press that lands on the label is not "outside" the menu: dismissing on it
// would close the menu just before the click re-opens it.
test('route label: pressing it keeps the model menu open but closes any other menu', async () => {
  setComposerStyle('detail');
  let closed = 0;
  let otherClosed = 0;
  function Open() {
    const trigger = React.useRef(null);
    const otherTrigger = React.useRef(null);
    useMenuDismiss({ open: true, close: () => (closed += 1), trigger, panels: () => [] });
    useMenuDismiss({ open: true, close: () => (otherClosed += 1), trigger: otherTrigger, panels: () => [] });
    return React.createElement(
      'div',
      null,
      React.createElement(
        'div',
        { className: 'composer-place' },
        React.createElement(ComposerRouteLabel, { parts: { workflow: '', mode: 'Solo' }, modelBeside: true }),
        React.createElement('button', { type: 'button', ref: trigger, className: 'model-trigger' })
      ),
      React.createElement('button', { type: 'button', ref: otherTrigger, className: 'other-trigger' }),
      React.createElement('p', { className: 'elsewhere' })
    );
  }
  const host = document.createElement('div');
  document.body.append(host);
  const root = createRoot(host);
  await act(async () => root.render(React.createElement(Open)));
  const press = (node) => node.dispatchEvent(new window.Event('pointerdown', { bubbles: true }));
  press(host.querySelector('.composer-route-label > span'));
  assert.equal(closed, 0, 'the model menu waits for the label click, which toggles it');
  assert.equal(otherClosed, 1, 'another open menu still closes');
  press(host.querySelector('.elsewhere'));
  assert.equal(closed, 1);
  await act(async () => root.unmount());
  setComposerStyle('basic');
});

// The line under a phone's card follows the style: none for "simple", the readout alone for "basic", with the route label
// for "detail".
test('phone line: simple shows none, basic the readout alone, detail the readout and the route label', async (t) => {
  t.after(() => setComposerStyle('basic'));
  const render = async (style) => {
    setComposerStyle(style);
    const host = document.createElement('div');
    document.body.append(host);
    const root = createRoot(host);
    await act(async () =>
      root.render(
        React.createElement(ComposerModelLine, {
          usageReadout: React.createElement('button', { type: 'button', className: 'composer-usage-readout' }),
          sessionChoices: BOTH,
        })
      )
    );
    const line = host.querySelector('.composer-model-line');
    const shown = line && [...line.children].map((child) => child.className);
    await act(async () => root.unmount());
    return shown;
  };
  assert.equal(await render('simple'), null);
  assert.deepEqual(await render('basic'), ['composer-usage-readout']);
  assert.deepEqual(await render('detail'), ['composer-usage-readout', 'composer-route-label']);
});

test("a PC's label and a new task's picker name the workflow from the second one on, whatever the earlier style says", async (t) => {
  t.after(() => setComposerStyle('basic'));
  const names = ['Default', 'Review', 'Design'];
  for (const style of ['simple', 'basic', 'detail']) {
    setComposerStyle(style);
    for (const [count, words] of [
      [1, 'Swarm'],
      [2, 'Review · Swarm'],
      [3, 'Review · Swarm'],
    ]) {
      const options = names.slice(0, count).map((name) => ({ value: name, label: name, active: name === 'Default' }));
      storeWorkflowOptions(options);
      const picked = [];
      const host = document.createElement('div');
      document.body.append(host);
      const root = createRoot(host);
      await act(async () =>
        root.render(
          React.createElement(NewTaskRoutePicker, {
            workflow: { id: 'Review', name: 'Review' },
            mode: 'swarm',
            disabled: false,
            onWorkflow: (workflow) => picked.push(workflow.id),
            onMode: (mode) => picked.push(mode),
          })
        )
      );
      const label = host.querySelector('.composer-route-label');
      assert.equal(label.textContent, words, `${style}, ${count} workflows`);
      await act(async () => label.click());
      const groups = [...document.querySelectorAll('.composer-route-choices [role="group"]')];
      assert.equal(groups.length, count > 1 ? 2 : 1, 'one workflow leaves nothing to choose');
      const option = (text) =>
        groups
          .flatMap((group) => [...group.querySelectorAll('[role="menuitemradio"]')])
          .find((node) => node.textContent.startsWith(text));
      await act(async () => option(count > 1 ? 'Default' : 'Solo').click());
      assert.deepEqual(picked, [count > 1 ? 'Default' : 'none']);
      await act(async () => root.unmount());
      host.remove();
    }
  }
  assert.deepEqual(routeLabelParts(BOTH), { workflow: 'Review', mode: 'Swarm' });
  assert.deepEqual(routeLabelParts(MODE_ONLY), { workflow: '', mode: 'Solo' });
});
