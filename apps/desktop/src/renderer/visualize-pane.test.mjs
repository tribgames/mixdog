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

const { VisualizePane, VISUALIZE_REST_MS } = await import('./VisualizePane.tsx');
const { applyVisualizeEvent } = await import('./visualize-store.ts');
const { dispatchZoomAt } = await import('./zoom-target.ts');
const { setVisualizeSoloPane } = await import('./visualize-solo-pane.ts');
const { addVisualizePin, requestVisualizePinOpen, resetVisualizeFeedback } = await import(
  './visualize-feedback-store.ts'
);
const { ZoomFrame } = await import('./ZoomFrame.tsx');
const { IDLE_RELEASE_MS } = await import('../main/browser/tab-policy.ts');
const { PDF_VIEWER_ORIGIN } = await import('../shared/viewer-place.ts');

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
  const tabs = ['k1', 'k2'].map(page);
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
  } finally {
    await act(async () => root.unmount());
  }
});

test('a pane behind the one shown alone rests, and wakes before it is shown', async (t) => {
  const pane = await keptPage(t);
  const html = (name) => ({ kind: 'html', label: name, target: name, url: `http://127.0.0.1:1/tok/${name}` });
  const tabs = [{ id: 'q1', label: 'q1.html', revision: 0, panes: [html('q1.html'), html('q2.html')] }];
  await act(async () => applyVisualizeEvent({ sessionId: 's1', state: { sessionId: 's1', tabs, active: 'q1' } }));
  t.after(() => act(async () => setVisualizeSoloPane('s1', 'q1', null)));
  const alone = (index) => act(async () => setVisualizeSoloPane('s1', 'q1', index));
  const states = () =>
    [...document.querySelectorAll('.visualize-pane-cell')].map((cell) =>
      cell.matches('.is-solo') ? 'shown' : cell.dataset.unseen === 'resting' ? 'resting' : 'drawing'
    );
  await alone(0);
  await pane.load('q1');
  await pane.tick();
  assert.deepEqual(states(), ['shown', 'drawing'], 'its page is not loaded yet');
  await pane.load('q2');
  await pane.tick();
  assert.deepEqual(states(), ['shown', 'resting']);

  await alone(1);
  assert.deepEqual(states(), ['shown', 'drawing']);
  await pane.tick(1);
  await pane.tick(1);
  assert.deepEqual(states(), ['resting', 'shown']);
  await alone(null);
  await pane.tick(1);
  await pane.tick(1);
  assert.deepEqual(states(), ['drawing', 'drawing']);
});

test('a kept page that never finishes loading rests all the same', async (t) => {
  const pane = await keptPage(t);
  await pane.publish('q2');
  const unseen = () => pane.frames('q1')[0].closest('.visualize-pane-cell').dataset.unseen;
  await pane.tick();
  await pane.tick(6_900);
  assert.equal(unseen(), '');
  await pane.tick(100);
  assert.equal(unseen(), 'resting');
});

test('a kept tab keeps its zoom and its place, whatever the shown one is zoomed to', async (t) => {
  const pane = await keptPage(t);
  const layer = (id) => pane.frames(id)[0].closest('.visualize-zoom-layer');
  const zoomIn = () => act(async () => dispatchZoomAt('in', { x: 1, y: 1 }));
  document.elementFromPoint = () => document.querySelector('.visualize-pane');
  t.after(() => delete document.elementFromPoint);
  await zoomIn();
  const left = layer('q1').style.transform;
  assert.match(left, /^scale\(1\.\d+\)$/);
  const content = layer('q1').parentElement;
  content.scrollLeft = 90;
  await pane.publish('q2');
  assert.equal(layer('q1').style.transform, left);
  await zoomIn();
  await zoomIn();
  assert.notEqual(layer('q2').style.transform, left);
  assert.deepEqual([layer('q1').style.transform, content.scrollLeft], [left, 90]);
  await pane.publish('q1');
  assert.deepEqual([layer('q1').style.transform, content.scrollLeft], [left, 90]);
});

/** A tab of pictures of these natural sizes, loaded, each in a pane of 360 × 700. `zoomed` is its scale after a pinch by `ratio`. */
async function pictureTab(t, id, sizes) {
  const file = (index) => ({ label: `${index}.png`, target: `${id}/${index}.png` });
  const panes = sizes.map((_, index) => ({
    kind: 'image',
    ...file(index),
    url: `mixdog-media://preview/${id}/${index}`,
  }));
  putTab({ id, label: id, revision: 0, panes });
  const root = await mount();
  t.after(() => act(async () => root.unmount()));
  const contents = [...document.querySelectorAll('.visualize-pane-content')];
  const measured = (node, sides) => {
    for (const [side, value] of Object.entries(sides)) Object.defineProperty(node, side, { configurable: true, value });
  };
  for (const [index, [naturalWidth, naturalHeight]] of sizes.entries()) {
    const image = contents[index].querySelector('img');
    measured(contents[index], { clientWidth: 360, clientHeight: 700 });
    measured(image, { naturalWidth, naturalHeight });
    await act(async () => image.dispatchEvent(new window.Event('load')));
  }
  document.elementFromPoint = () => document.querySelector('.visualize-pane');
  t.after(() => delete document.elementFromPoint);
  const scale = () =>
    Number(contents[0].querySelector('.visualize-zoom-layer').style.getPropertyValue('--visualize-zoom') || 1);
  const zoomed = async (ratio) => {
    await act(async () => dispatchZoomAt(ratio > 1 ? 'in' : 'out', { x: 1, y: 1 }, undefined, ratio));
    return scale();
  };
  return { contents, measured, scale, zoomed };
}

/** Sends `node` the mouse's `types` at one place, all in one turn, as the browser does with a release and its click. */
const mouse = (node, types, clientX, clientY) =>
  act(async () => {
    for (const type of types) {
      const event = new window.MouseEvent(type, { bubbles: true, cancelable: true, button: 0, clientX, clientY });
      Object.defineProperty(event, 'pointerType', { value: 'mouse' });
      node.dispatchEvent(event);
    }
  });

test('the mouse drags a picture larger than its pane; a click still shows a pane alone', async (t) => {
  const { contents, measured } = await pictureTab(t, 'drag', [
    [4000, 500],
    [200, 100],
  ]);
  t.after(() => act(async () => setVisualizeSoloPane('s1', 'drag', null)));
  measured(contents[0], { scrollWidth: 1440, scrollHeight: 2800 });
  const [large, small] = contents;
  const drag = async (content, from, to) => {
    const image = content.querySelector('img');
    await mouse(image, ['pointerdown'], ...from);
    await mouse(image, ['pointermove'], ...to);
    await mouse(image, ['pointerup', 'click'], ...to);
  };
  const alone = () => document.querySelector('.visualize-pane-cell.is-solo')?.getAttribute('data-visualize-pane');
  await drag(large, [200, 300], [150, 220]);
  assert.deepEqual([large.scrollLeft, large.scrollTop, alone()], [50, 80, undefined]);
  await drag(large, [200, 300], [201, 301]);
  assert.deepEqual([large.scrollLeft, large.scrollTop, alone()], [50, 80, '0']);
  await act(async () => setVisualizeSoloPane('s1', 'drag', null));
  await drag(small, [20, 20], [40, 20]);
  assert.deepEqual([small.scrollLeft, alone()], [0, '1'], 'nothing to move there');
});

for (const [ending, events] of [
  ['its click', ['pointerup', 'click']],
  ['a release no click follows', ['pointerup']],
  ['a cancelled pointer', ['pointercancel']],
]) {
  /** Drags `node` in the scroller around it, and ends that by `events`, a turn before what comes next. */
  const dragged = async (node) => {
    await mouse(node, ['pointerdown'], 200, 300);
    await mouse(node, ['pointermove'], 150, 220);
    await mouse(node, events, 150, 220);
    await act(async () => new Promise((resolve) => setTimeout(resolve, 0)));
  };

  test(`a drag of a picture that ended in ${ending} leaves a comment card's button to the keyboard`, async (t) => {
    t.after(resetVisualizeFeedback);
    const { contents, measured } = await pictureTab(t, 'q1', [[4000, 500]]);
    measured(contents[0], { scrollWidth: 1440 });
    await dragged(contents[0].querySelector('img'));
    assert.equal(contents[0].scrollLeft, 50);
    const pin = regionPin(0, 'wider');
    await act(async () => requestVisualizePinOpen('s1', pin.id));
    assert.deepEqual(openNotes(), ['wider']);
    const cancel = [...document.querySelectorAll('.visualize-region-note button')].find(
      ({ textContent }) => textContent === 'Cancel'
    );
    await act(async () => cancel.click());
    assert.deepEqual(openNotes(), []);
  });

  test(`a drag in the editor's preview that ended in ${ending} leaves a button in it to the keyboard`, async (t) => {
    const root = createRoot(document.getElementById('root'));
    t.after(() => act(async () => root.unmount()));
    let pressed = 0;
    const content = () => [
      React.createElement('p', { key: 'text' }, 'page'),
      React.createElement('button', { key: 'button', type: 'button', onClick: () => (pressed += 1) }, 'Retry'),
    ];
    await act(async () =>
      root.render(React.createElement(ZoomFrame, { ready: true, scrollerClassName: 'scroller' }, content))
    );
    const scroller = document.querySelector('.scroller');
    Object.defineProperty(scroller, 'scrollWidth', { value: 900 });
    await dragged(scroller.querySelector('p'));
    assert.equal(scroller.scrollLeft, 50);
    await act(async () => scroller.querySelector('button').click());
    assert.equal(pressed, 1);
  });
}

for (const [name, natural, tall, largest, smallest] of [
  ['tall', [1596, 9077], true, 4.44, 0.25],
  ['endless', [1000, 60_000], true, 4, 0.03],
  ['wide', [4000, 500], false, 11.12, 0.25],
  ['small', [200, 100], false, 4, 0.25],
]) {
  test(`a ${name} picture opens ${tall ? 'at the width of its pane' : 'whole'} and zooms to its real pixels at least`, async (t) => {
    const { contents, measured, scale, zoomed } = await pictureTab(t, name, [natural]);
    assert.equal(contents[0].querySelector('img').hasAttribute('data-tall'), tall);
    assert.equal(scale(), 1);
    assert.equal(await zoomed(0.001), smallest);
    assert.equal(await zoomed(10_000), largest);
    assert.equal(document.querySelector('[aria-label="Zoom in"]').disabled, true);
    // The panel grew: the picture's real pixels are nearer, and the zoom it was left at stands.
    measured(contents[0], { clientWidth: 3600, clientHeight: 7000 });
    assert.equal(await zoomed(1.0001), largest);
  });
}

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
  Object.defineProperty(document, 'visibilityState', {
    configurable: true,
    get: () => (hidden ? 'hidden' : 'visible'),
  });
  t.after(() => delete document.visibilityState);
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

/** The file of `frame` is read: its viewer hands over its port, and says it stands `at()`. Returns the places it is told. */
function documentViewer(t, frame, at) {
  const { port1, port2 } = new MessageChannel();
  t.after(() => port1.close());
  const told = [];
  port1.onmessage = ({ data }) => {
    if (data.put) told.push(data.put.y);
    port1.postMessage({ id: data.id, place: data.put ? undefined : at() });
  };
  const message = new window.MessageEvent('message', { data: { mixdogViewer: true }, origin: PDF_VIEWER_ORIGIN });
  Object.defineProperty(message, 'ports', { value: [port2] });
  Object.defineProperty(message, 'source', { value: { parent: frame.contentWindow } });
  window.dispatchEvent(message);
  return told;
}
const until = async (done) => {
  for (let turn = 0; turn < 200 && !done(); turn += 1) await act(() => new Promise((resolve) => setImmediate(resolve)));
};
const loaded = (frame) => act(async () => frame.dispatchEvent(new window.Event('load')));

test('a document let go of is ready again, and uncovered, once its viewer stands at its place', async (t) => {
  const ready = [];
  t.mock.method(window.mixdogDesktop, 'visualizeCommand', async (command) => {
    if (command.action === 'ready') ready.push(command.revision);
  });
  const tab = {
    id: 'd1',
    label: 'd1.pdf',
    revision: 3,
    panes: [{ kind: 'pdf', label: 'd1.pdf', target: 'd1.pdf', url: 'mixdog-media://preview/one/d1.pdf' }],
  };
  await act(async () =>
    applyVisualizeEvent({ sessionId: 's1', state: { sessionId: 's1', tabs: [tab], active: 'd1' } })
  );
  t.mock.timers.enable({ apis: ['setTimeout'] });
  const root = await mount();
  t.after(() => act(async () => root.unmount()));
  const render = (active) =>
    act(async () => root.render(React.createElement(VisualizePane, { sessionId: 's1', active, onClose() {} })));
  const frame = () => document.querySelector('iframe.visualize-document-frame');

  await loaded(frame());
  documentViewer(t, frame(), () => ({ x: 0, y: 900, zoom: 1.5, fit: 'none' }));
  assert.deepEqual(ready, [3]);
  await render(false);
  await act(async () => t.mock.timers.tick(IDLE_RELEASE_MS));
  await until(() => !frame());
  assert.equal(frame(), null);
  assert.deepEqual(ready.splice(0), [3, null], 'a capture is not to take the frame that went for the one to come');

  await render(true);
  await loaded(frame());
  assert.ok(document.querySelector('.visualize-last-picture'), 'its first page is not shown on the way');
  assert.deepEqual(ready, []);
  const told = documentViewer(t, frame(), () => null);
  await until(() => ready.length);
  assert.deepEqual(told, [900]);
  assert.equal(document.querySelector('.visualize-last-picture'), null);
  assert.deepEqual(ready, [3]);
});

test('the cap takes a document beside a page with its place noted, and not one that cannot be put back', async (t) => {
  const html = (name) => ({ kind: 'html', label: name, target: name, url: `http://127.0.0.1:1/tok/${name}` });
  const pdf = { kind: 'pdf', label: 'm.pdf', target: 'm.pdf', url: 'mixdog-media://preview/one/m.pdf' };
  const tabs = [
    { id: 'm', label: 'm', revision: 0, panes: [html('m.html'), pdf] },
    ...['r1', 'r2', 'r3'].map((id) => ({ id, label: id, revision: 0, panes: [html(`${id}.html`)] })),
  ];
  const told = new WeakSet();
  const show = async (active) => {
    await act(async () => applyVisualizeEvent({ sessionId: 's1', state: { sessionId: 's1', tabs, active } }));
    for (const { contentWindow: source } of frames()) {
      if (told.has(source)) continue;
      told.add(source);
      const data = { __mixdogVisualize: 1, type: 'ready' };
      await act(async () => window.dispatchEvent(new window.MessageEvent('message', { data, source })));
    }
  };
  const names = () => frames().map(({ src }) => src.split('/').at(-1));
  const viewer = () => document.querySelector('iframe.visualize-document-frame');
  t.mock.timers.enable({ apis: ['setTimeout'] });
  await show('m');
  const root = await mount();
  t.after(() => act(async () => root.unmount()));
  await show('m');
  let place = null;
  documentViewer(t, viewer(), () => place);
  await show('r1');
  await show('r2');
  await show('r3');
  await until(() => names().length === 4);
  assert.deepEqual(names(), ['m.html', 'm.pdf', 'r2.html', 'r3.html'], 'the next one goes for it');

  await show('m');
  place = { x: 0, y: 900, zoom: 1.5, fit: 'none' };
  for (const id of ['r1', 'r2', 'r3']) await show(id);
  await until(() => !viewer());
  assert.deepEqual(names(), ['r1.html', 'r2.html', 'r3.html']);
  await show('m');
  const put = documentViewer(t, viewer(), () => place);
  await until(() => put.length);
  assert.deepEqual(put, [900]);
});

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
