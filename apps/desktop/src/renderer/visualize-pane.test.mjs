import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import { createRoot } from 'react-dom/client';
import { installTestDom } from './test-support/test-dom.mjs';

const { restore } = installTestDom(null, {
  html: '<!doctype html><html><body><main id="root"></main></body></html>',
  jsdom: { url: 'https://mixdog.test/' },
  expose: ['navigator', 'Element', 'HTMLElement', 'Node', 'window', 'KeyboardEvent', 'WheelEvent', 'MouseEvent'],
  actEnvironment: false,
});
globalThis.IS_REACT_ACT_ENVIRONMENT = true;
window.HTMLElement.prototype.scrollIntoView = () => {};
window.HTMLElement.prototype.attachEvent = () => {};
window.HTMLElement.prototype.detachEvent = () => {};
globalThis.requestAnimationFrame = (callback) => setTimeout(callback, 0);
globalThis.cancelAnimationFrame = (handle) => clearTimeout(handle);
window.mixdogDesktop = { visualizeCommand: async () => ({}) };

const { VisualizePane, visualizeKeptTabs, VISUALIZE_KEPT_TABS, VISUALIZE_REST_MS } = await import(
  './VisualizePane.tsx'
);
const { applyVisualizeEvent } = await import('./visualize-store.ts');
const { addVisualizePin, requestVisualizePinOpen, resetVisualizeFeedback } = await import(
  './visualize-feedback-store.ts'
);
const { IDLE_RELEASE_MS } = await import('../main/browser/tab-policy.ts');

const putTab = (tab, extra = {}) =>
  applyVisualizeEvent({ sessionId: 's1', state: { sessionId: 's1', tabs: [tab], active: tab.id, ...extra } });

async function mount() {
  const root = createRoot(document.getElementById('root'));
  await act(async () =>
    root.render(React.createElement(VisualizePane, { sessionId: 's1', active: true, onClose() {} }))
  );
  return root;
}

const htmlPane = { kind: 'html', label: 'a.html', target: 'a.html', url: 'http://127.0.0.1:1/tok/a.html' };
const frames = () => [...document.querySelectorAll('.visualize-pane-cell iframe')];

test('revoking outside network replaces the shown page at once, with no buffered reload', async () => {
  putTab({ id: 'n1', label: 'a.html', revision: 0, networkAllowed: true, panes: [htmlPane] });
  const root = await mount();
  try {
    const [shown] = frames();
    await act(async () => putTab({ id: 'n1', label: 'a.html', revision: 1, panes: [htmlPane] }));
    assert.equal(shown.isConnected, false, 'the permissive page is gone before its replacement loads');
    assert.equal(frames().length, 1);
    assert.equal(frames()[0].classList.contains('visualize-frame-pending'), false);
  } finally {
    await act(async () => root.unmount());
  }
});

test('switching tabs keeps recent pages mounted (hidden), so switching back does not reload them', async () => {
  const page = (id) => ({
    id,
    label: `${id}.html`,
    revision: 0,
    panes: [{ kind: 'html', label: `${id}.html`, target: `${id}.html`, url: `http://127.0.0.1:1/tok/${id}.html` }],
  });
  const tabs = ['k1', 'k2', 'k3', 'k4', 'k5', 'k6'].map(page);
  const show = (active) =>
    act(async () => applyVisualizeEvent({ sessionId: 's1', state: { sessionId: 's1', tabs, active } }));
  applyVisualizeEvent({ sessionId: 's1', state: { sessionId: 's1', tabs, active: 'k1' } });
  const root = await mount();
  try {
    const frameOf = (id) => document.querySelector(`iframe[src$="/${id}.html"]`);
    const first = frameOf('k1');
    assert.ok(first);
    await show('k2');
    assert.equal(frameOf('k1'), first, 'the earlier page stays mounted');
    assert.equal(first.closest('.visualize-body').hasAttribute('data-kept'), true);
    assert.equal(document.querySelectorAll('[data-visualize-body]').length, 1, 'only the shown tab is the panel body');
    assert.equal(document.querySelector('[data-visualize-body]').dataset.visualizeTab, 'k2');
    await show('k1');
    assert.equal(frameOf('k1'), first, 'switching back shows the same frame, not a reload');
    assert.equal(first.closest('.visualize-body').hasAttribute('data-kept'), false);
    for (const id of ['k3', 'k4', 'k5', 'k6']) await show(id);
    assert.equal(frameOf('k1'), null, `at most ${VISUALIZE_KEPT_TABS} pages stay mounted`);
    assert.equal(document.querySelectorAll('.visualize-body').length, VISUALIZE_KEPT_TABS);
  } finally {
    await act(async () => root.unmount());
  }
  assert.deepEqual(visualizeKeptTabs('b', ['a', 'b', 'c', 'd', 'e']), ['b', 'a', 'c', 'd']);
});

/** Two page tabs, `q1` and `q2`, the first shown, on a mocked clock. `kept` and `load` are of the first unless told. */
async function keptPage(t) {
  const page = (id, revision = 0) => ({
    id,
    label: `${id}.html`,
    revision,
    panes: [{ kind: 'html', label: `${id}.html`, target: `${id}.html`, url: `http://127.0.0.1:1/tok/${id}.html` }],
  });
  const publish = (shown, revision) =>
    act(async () =>
      applyVisualizeEvent({
        sessionId: 's1',
        state: { sessionId: 's1', tabs: [page('q1', revision), page('q2')], active: shown },
      })
    );
  await publish('q1');
  let hidden = false;
  Object.defineProperty(document, 'hidden', { configurable: true, get: () => hidden });
  t.after(() => delete document.hidden);
  const root = await mount();
  t.after(() => act(async () => root.unmount()));
  const render = (shown) =>
    act(async () => root.render(React.createElement(VisualizePane, { sessionId: 's1', active: shown, onClose() {} })));
  t.mock.timers.enable({ apis: ['setTimeout'] });
  t.mock.method(performance, 'now', () => 0);
  const frames = (id) => [...document.querySelectorAll(`iframe[src$="/${id}.html"]`)];
  return {
    publish,
    render,
    tick: (ms = VISUALIZE_REST_MS) => act(async () => t.mock.timers.tick(ms)),
    frames,
    kept: (tab = 0) => document.querySelectorAll('.visualize-body')[tab].getAttribute('data-kept'),
    load: (id = 'q1') => act(async () => frames(id).at(-1).dispatchEvent(new window.Event('load'))),
    hide: (next) =>
      act(async () => {
        hidden = next;
        document.dispatchEvent(new window.Event('visibilitychange'));
      }),
  };
}

const regionPin = (pane, note) =>
  addVisualizePin('s1', {
    tabId: 'q1',
    tabLabel: 'q1.html',
    pane,
    paneKind: 'html',
    file: 'q1.html',
    note,
    label: 'Region',
    target: { type: 'region', view: { x: 0.1, y: 0.1, width: 0.2, height: 0.2 } },
  });
const openNotes = () => [...document.querySelectorAll('.visualize-region-note textarea')].map(({ value }) => value);

test('a page with a comment being written on it stays while the pane is off screen', async (t) => {
  const pane = await keptPage(t);
  t.after(resetVisualizeFeedback);
  const pin = regionPin(0, 'wider');
  await act(async () => requestVisualizePinOpen('s1', pin.id));
  assert.deepEqual(openNotes(), ['wider']);
  const [page] = pane.frames('q1');
  await pane.render(false);
  await pane.publish('q1', 1);
  await pane.tick(IDLE_RELEASE_MS);
  assert.equal(pane.frames('q1')[0], page);
  assert.deepEqual(openNotes(), ['wider']);
});

test('a comment being written on the second pane keeps the tab, with an empty card open on the first', async (t) => {
  const pane = await keptPage(t);
  t.after(resetVisualizeFeedback);
  const html = (name) => ({ kind: 'html', label: name, target: name, url: `http://127.0.0.1:1/tok/${name}` });
  const tabs = [{ id: 'q1', label: 'q1.html', revision: 0, panes: [html('q1.html'), html('q2.html')] }];
  await act(async () => applyVisualizeEvent({ sessionId: 's1', state: { sessionId: 's1', tabs, active: 'q1' } }));
  for (const pin of [regionPin(0, ''), regionPin(1, 'wider')]) {
    await act(async () => requestVisualizePinOpen('s1', pin.id));
  }
  assert.deepEqual(openNotes(), ['', 'wider']);
  await pane.render(false);
  await pane.tick(IDLE_RELEASE_MS);
  assert.deepEqual(openNotes(), ['', 'wider']);
});

test('a picture that moves is drawn in a frame without the app’s origin, a still one and Markdown in the window', async (t) => {
  globalThis.getComputedStyle = window.getComputedStyle.bind(window);
  t.after(() => delete globalThis.getComputedStyle);
  const reports = [];
  t.mock.method(window.mixdogDesktop, 'visualizeCommand', async (command) => {
    if (command.action === 'render') reports.push(command.renderId);
  });
  const root = await mount();
  t.after(() => act(async () => root.unmount()));
  const show = async (renderId, kind, source) => {
    const pane = { kind: 'inline', label: renderId, target: renderId, url: '', renderId, inline: { kind, source } };
    await act(async () => putTab({ id: renderId, label: renderId, revision: 0, panes: [pane] }));
    const frame = () => document.querySelector(`iframe[title="${renderId}"]`);
    while (!frame()) await act(() => new Promise((resolve) => setImmediate(resolve)));
    return frame();
  };
  const motion = '<style>@keyframes a{to{opacity:0}}*{animation:a 1s infinite}</style>';

  const still = await show('still', 'svg', '<svg><path d="M0 0H9"/></svg>');
  assert.equal(still.getAttribute('sandbox'), 'allow-same-origin');
  assert.ok(still.hasAttribute('data-visualize-inline'));
  assert.deepEqual(reports, ['still']);

  const moving = await show('moving', 'svg', `<svg>${motion}<path d="M0 0H9"/></svg>`);
  assert.equal(moving.getAttribute('sandbox'), 'allow-scripts');
  // Its rest is the pages' one: hidden like a frame of this window, it would come back blank.
  assert.equal(moving.hasAttribute('data-visualize-inline'), false);
  assert.match(moving.getAttribute('srcdoc'), /default-src 'none'/);
  await act(async () => moving.dispatchEvent(new window.Event('load')));
  await act(async () => moving.dispatchEvent(new window.Event('load')));
  assert.deepEqual(reports, ['still', 'moving'], 'one report, however often the frame loads');

  const prose = await show('prose', 'markdown', `${motion}\n\n# Title`);
  assert.equal(prose.getAttribute('sandbox'), 'allow-same-origin', 'Markdown stays where it is');
});

test('a network-off page frame carries a policy that allows no worker; an allowed one carries none', async () => {
  const frameWith = async (networkAllowed) => {
    putTab({
      id: 'w1',
      label: 'page.html',
      revision: 0,
      networkAllowed,
      panes: [{ kind: 'html', label: 'page.html', target: 'page.html', url: 'http://127.0.0.1:1/tok/page.html' }],
    });
    const root = await mount();
    const frame = document.querySelector('.visualize-pane-content iframe');
    const policy = frame.getAttribute('csp');
    await act(async () => root.unmount());
    return policy;
  };
  assert.equal(await frameWith(false), "worker-src 'none'");
  assert.equal(await frameWith(true), null);
  restore();
});
