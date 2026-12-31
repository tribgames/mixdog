import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import { createRoot } from 'react-dom/client';
import { installTestDom } from './test-support/test-dom.mjs';

installTestDom(null, {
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

const { VisualizePane } = await import('./VisualizePane.tsx');
const { applyVisualizeEvent } = await import('./visualize-store.ts');
const { SurfaceActiveContext } = await import('./surface-activity.ts');
const { addVisualizePin, requestVisualizePinOpen, resetVisualizeFeedback } = await import(
  './visualize-feedback-store.ts'
);

/** The window's cap and the rest an unseen page is given, as the user is promised them. */
const FRAMES = 4;
const UNSEEN = 10_000;

const tab = (id, revision = 0) => ({
  id,
  label: `${id}.html`,
  revision,
  panes: [{ kind: 'html', label: `${id}.html`, target: `${id}.html`, url: `http://127.0.0.1:1/tok/${id}.html` }],
});
const count = () => document.querySelectorAll('iframe').length;
const frame = (id) => document.querySelector(`iframe[src$="/${id}.html"]`);
const names = () => [...document.querySelectorAll('iframe')].map(({ src }) => /([\w-]+)\.html$/.exec(src)[1]).sort();

/** A window of Visualize panels, one per session, on a mocked clock unless told; there every page's script runs at once. */
async function openWindow(t, sessions, clock = 'mocked') {
  const root = createRoot(document.getElementById('root'));
  t.after(() => act(async () => root.unmount()));
  if (clock === 'mocked') t.mock.timers.enable({ apis: ['setTimeout'] });
  const surfaces = Object.fromEntries(sessions.map((id) => [id, true]));
  const told = new WeakSet();
  const scripts = () =>
    act(async () => {
      for (const page of clock === 'mocked' ? document.querySelectorAll('iframe') : []) {
        if (told.has(page)) continue;
        told.add(page);
        const ready = { data: { __mixdogVisualize: 1, type: 'ready' }, source: page.contentWindow };
        window.dispatchEvent(new window.MessageEvent('message', ready));
      }
    });
  const render = async (next = {}) => {
    Object.assign(surfaces, next);
    await act(async () =>
      root.render(
        sessions
          .filter((id) => surfaces[id] !== 'gone')
          .map((sessionId) =>
            React.createElement(
              SurfaceActiveContext.Provider,
              { key: sessionId, value: surfaces[sessionId] !== 'parked' },
              React.createElement(VisualizePane, { sessionId, active: surfaces[sessionId] !== 'closed', onClose() {} })
            )
          )
      )
    );
    await scripts();
  };
  const show = async (sessionId, ids, active) => {
    await act(async () =>
      applyVisualizeEvent({ sessionId, state: { sessionId, tabs: ids.map((id) => tab(id)), active } })
    );
    await scripts();
  };
  return {
    render,
    show,
    tick: (ms) => act(async () => t.mock.timers.tick(ms)),
    say: (id, message) =>
      act(async () =>
        window.dispatchEvent(
          new window.MessageEvent('message', {
            data: { __mixdogVisualize: 1, ...message },
            source: frame(id).contentWindow,
          })
        )
      ),
    load: (id) => act(async () => frame(id).dispatchEvent(new window.Event('load'))),
  };
}

test('the window keeps four page frames, whatever the panels and tabs: the shown ones and those seen last', async (t) => {
  const panels = await openWindow(t, ['a', 'b', 'c']);
  const ids = (session) => [1, 2, 3, 4].map((n) => `${session}${n}`);
  for (const session of ['a', 'b', 'c']) await panels.show(session, ids(session), `${session}1`);
  await panels.render();
  let most = 0;
  for (const session of ['a', 'b', 'c']) {
    for (const id of ids(session)) {
      await panels.show(session, ids(session), id);
      most = Math.max(most, count());
    }
  }
  assert.equal(most, FRAMES);
  assert.deepEqual(names(), ['a4', 'b4', 'c3', 'c4']);
});

const field = { selector: '#name', value: 'half a letter' };

test('neither the cap nor the time takes a page the user did something in, or whose sound cannot be put back', async (t) => {
  const panels = await openWindow(t, ['u', 'x']);
  const [left, right] = [
    ['u1', 'u2', 'u3'],
    ['x1', 'x2', 'x3'],
  ];
  await panels.show('u', left, 'u1');
  await panels.show('x', right, 'x1');
  await panels.render();
  await panels.say('u1', { type: 'used', fields: [field] });
  await panels.show('u', left, 'u2');
  await panels.show('u', left, 'u3');
  await panels.show('x', right, 'x2');
  assert.deepEqual(names(), ['u1', 'u3', 'x1', 'x2'], 'the plain page went, though seen after the used one');

  await panels.say('x2', { type: 'used', fields: [] });
  await panels.say('u3', { type: 'media', untold: true, places: [] });
  await panels.show('x', right, 'x3');
  await panels.show('u', left, 'u2');
  assert.deepEqual(names(), ['u1', 'u2', 'u3', 'x2', 'x3'], 'over the cap, by what is held');
  await panels.tick(60 * 60_000);
  assert.deepEqual(names(), ['u1', 'u2', 'u3', 'x2', 'x3']);

  await panels.say('u1', { type: 'used', fields: [] });
  await panels.say('u3', { type: 'media', untold: false, places: [{ at: 0, time: 4 }] });
  await panels.tick(UNSEEN);
  assert.deepEqual(
    names(),
    ['u1', 'u2', 'x2', 'x3'],
    'emptied fields still hold; a player whose place is told does not'
  );
});

test('a page whose script never told anything stays: what is in it is not known', async (t) => {
  const panels = await openWindow(t, ['u'], 'real');
  await panels.show('u', ['m1'], 'm1');
  await panels.render();
  const page = frame('m1');
  t.mock.timers.enable({ apis: ['setTimeout'] });
  await panels.render({ u: 'parked' });
  await panels.tick(60 * 60_000);
  assert.equal(frame('m1'), page);
});

test('ten seconds unseen lets a page go, however it is unseen; keyboard focus does not matter', async (t) => {
  const panels = await openWindow(t, ['u']);
  await panels.show('u', ['p1', 'p2'], 'p1');
  await panels.render();
  const visible = (state) =>
    act(async () => {
      if (state) Object.defineProperty(document, 'visibilityState', { configurable: true, get: () => state });
      else delete document.visibilityState;
      document.dispatchEvent(new window.Event('visibilitychange'));
    });
  await visible('visible');
  t.after(() => visible(null));
  await act(async () => window.dispatchEvent(new window.Event('blur')));
  await panels.tick(60 * 60_000);
  assert.deepEqual(names(), ['p1']);

  const ways = {
    'the window is hidden': [() => visible('hidden'), () => visible('visible')],
    'the panel is closed': [() => panels.render({ u: 'closed' }), () => panels.render({ u: true })],
    'another tab is shown': [() => panels.show('u', ['p1', 'p2'], 'p2'), () => panels.show('u', ['p1', 'p2'], 'p1')],
    'its conversation is parked': [() => panels.render({ u: 'parked' }), () => panels.render({ u: true })],
  };
  for (const [how, [away, back]] of Object.entries(ways)) {
    const page = frame('p1');
    await away();
    await panels.tick(UNSEEN - 1);
    assert.equal(frame('p1'), page, `${how}: a look away finds it as it was`);
    await panels.tick(1);
    assert.equal(frame('p1'), null, how);
    await back();
    assert.ok(frame('p1'), `${how}: back again`);
  }
});

test('a page watched in picture-in-picture is seen wherever the panel is, until that ends', async (t) => {
  const panels = await openWindow(t, ['w']);
  await panels.show('w', ['w1', 'w2'], 'w1');
  await panels.render();
  const page = frame('w1');
  const heard = [];
  page.contentWindow.postMessage = (message) => message.type === 'seen' && heard.push(message.on);
  const unseen = () => page.closest('.visualize-pane-cell').getAttribute('data-unseen');
  await panels.load('w1');
  await panels.say('w1', { type: 'media', watched: true, untold: false, places: [] });
  await panels.show('w', ['w1', 'w2'], 'w2');
  await panels.render({ w: 'parked' });
  await panels.tick(60 * 60_000);
  assert.equal(frame('w1'), page);
  assert.deepEqual([unseen(), heard.includes(false)], [null, false]);

  await panels.say('w1', { type: 'media', watched: false, untold: false, places: [] });
  assert.equal(unseen(), 'resting');
  assert.equal(heard.at(-1), false);
  await panels.tick(UNSEEN);
  assert.equal(frame('w1'), null);
});

const wait = (ms) => act(async () => new Promise((resolve) => setTimeout(resolve, ms)));
/** Until `done` holds, on the real clock; the assertion after it says what did not come. */
const until = async (done) => {
  for (let turn = 0; turn < 200 && !done(); turn += 1) await wait(20);
};

test('shown again, a page is put back at its place with its texts, under its last picture until it has painted', async (t) => {
  const panels = await openWindow(t, ['u'], 'real');
  await panels.show('u', ['k1', 'k2'], 'k1');
  await panels.render();
  await panels.load('k1');
  await panels.say('k1', { type: 'ready' });
  assert.equal(document.querySelector('.visualize-last-picture'), null, 'a first load has no last picture');
  await panels.say('k1', { type: 'scrolled', x: 0, y: 740, height: 500 });
  await panels.say('k1', { type: 'used', fields: [field] });
  await panels.render({ u: 'gone' });
  assert.equal(count(), 0);

  await panels.render({ u: true });
  const sent = [];
  frame('k1').contentWindow.postMessage = (message) => sent.push(message);
  const cover = () => document.querySelector('.visualize-pane-cell .visualize-last-picture');
  assert.ok(cover(), 'no bare frame meanwhile');
  await panels.load('k1');
  assert.ok(cover());
  await panels.say('k1', { type: 'ready' });
  const told = sent.filter(({ type }) => type === 'fill' || type === 'scroll-to');
  assert.deepEqual(
    told.map(({ type, y, fields }) => [type, y ?? fields]),
    [
      ['fill', [field]],
      ['scroll-to', 740],
    ]
  );
  await until(() => !cover());
  assert.equal(cover(), null, 'the page is there');
});

test('a page that loses its box is put back where the user left it once it has one again', async (t) => {
  const Observer = globalThis.ResizeObserver;
  t.after(() => {
    globalThis.ResizeObserver = Observer;
  });
  const tells = new Set();
  globalThis.ResizeObserver = class extends Observer {
    constructor(tell) {
      super(tell);
      this.tell = tell;
    }
    observe(element) {
      if (element.tagName === 'IFRAME') tells.add(this.tell);
      super.observe(element);
    }
    disconnect() {
      tells.delete(this.tell);
      super.disconnect();
    }
  };
  const box = (size) =>
    act(async () => {
      for (const tell of tells) tell([{ contentRect: { width: size, height: size } }]);
    });
  const panels = await openWindow(t, ['u'], 'real');
  await panels.show('u', ['b1'], 'b1');
  await panels.render();
  await panels.say('b1', { type: 'ready' });
  await panels.say('b1', { type: 'scrolled', x: 0, y: 740, height: 500 });
  await box(0);
  await panels.say('b1', { type: 'scrolled', x: 0, y: 0, height: 500 });
  const sent = [];
  frame('b1').contentWindow.postMessage = (message) => sent.push(message);
  await box(500);
  assert.deepEqual(
    sent.filter(({ type }) => type === 'scroll-to').map(({ y }) => y),
    [740]
  );
});

test('a comment being written comes back with its conversation', async (t) => {
  t.after(resetVisualizeFeedback);
  const panels = await openWindow(t, ['u']);
  await panels.show('u', ['u1'], 'u1');
  await panels.render();
  const pin = addVisualizePin('u', {
    tabId: 'u1',
    tabLabel: 'u1.html',
    pane: 0,
    paneKind: 'html',
    file: 'u1.html',
    note: 'wider',
    label: 'Region',
    target: { type: 'region', view: { x: 0.1, y: 0.1, width: 0.2, height: 0.2 } },
  });
  await act(async () => requestVisualizePinOpen('u', pin.id));
  const notes = () => [...document.querySelectorAll('.visualize-region-note textarea')].map(({ value }) => value);
  assert.deepEqual(notes(), ['wider']);
  await panels.render({ u: 'gone' });
  assert.deepEqual(notes(), []);
  await panels.render({ u: true });
  assert.deepEqual(notes(), ['wider']);
});

test('a page that takes the place of the one typed in has its focus, on the same field only as the same file', async (t) => {
  const panels = await openWindow(t, ['u'], 'real');
  await panels.show('u', ['f1'], 'f1');
  await panels.render();
  await panels.load('f1');
  let shown = frame('f1');
  for (const [target, revision, fields] of [
    ['f1', 1, ['#name']],
    ['f2', 2, []],
  ]) {
    shown.focus();
    await panels.say('f1', { type: 'focused', selector: '#name' });
    await act(async () =>
      applyVisualizeEvent({
        sessionId: 'u',
        state: { sessionId: 'u', tabs: [{ ...tab(target, revision), id: 'f1' }], active: 'f1' },
      })
    );
    const next = document.querySelector('.visualize-frame-pending');
    const sent = [];
    next.contentWindow.postMessage = (message) => sent.push(message);
    await act(async () =>
      window.dispatchEvent(
        new window.MessageEvent('message', {
          data: { __mixdogVisualize: 1, type: 'ready' },
          source: next.contentWindow,
        })
      )
    );
    assert.equal(shown.isConnected, false);
    assert.equal(document.activeElement, next);
    assert.deepEqual(
      sent.filter(({ type }) => type === 'focus').map(({ selector }) => selector),
      fields,
      target
    );
    shown = next;
  }
});

test('a file that changes under a filled page takes none of its texts', async (t) => {
  const panels = await openWindow(t, ['u'], 'real');
  await panels.show('u', ['c1'], 'c1');
  await panels.render();
  await panels.load('c1');
  await panels.say('c1', { type: 'ready' });
  await panels.say('c1', { type: 'scrolled', x: 0, y: 200, height: 500 });
  await panels.say('c1', { type: 'used', fields: [field] });
  await act(async () =>
    applyVisualizeEvent({ sessionId: 'u', state: { sessionId: 'u', tabs: [tab('c1', 1)], active: 'c1' } })
  );
  const next = document.querySelector('.visualize-frame-pending');
  const sent = [];
  next.contentWindow.postMessage = (message) => sent.push(message.type);
  await act(async () =>
    window.dispatchEvent(
      new window.MessageEvent('message', {
        data: { __mixdogVisualize: 1, type: 'ready' },
        source: next.contentWindow,
      })
    )
  );
  assert.deepEqual(
    sent.filter((type) => type === 'fill' || type === 'scroll-to'),
    ['scroll-to']
  );
});
