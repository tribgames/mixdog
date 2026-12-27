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
const { IDLE_RECLAIM_EVENT } = await import('./idle-reclaim.ts');
const { addVisualizePin, requestVisualizePinOpen, resetVisualizeFeedback } = await import(
  './visualize-feedback-store.ts'
);

/** The window's cap and the rest an unseen page is given, as the user is promised them. */
const FRAMES = 4;

const tab = (id, revision = 0) => ({
  id,
  label: `${id}.html`,
  revision,
  panes: [{ kind: 'html', label: `${id}.html`, target: `${id}.html`, url: `http://127.0.0.1:1/tok/${id}.html` }],
});
const count = () => document.querySelectorAll('iframe').length;
const frame = (id) => document.querySelector(`iframe[src$="/${id}.html"]`);
const names = () => [...document.querySelectorAll('iframe')].map(({ src }) => /([\w-]+)\.html$/.exec(src)[1]).sort();

/** A window of Visualize panels, one per session, on a mocked clock unless told. */
async function openWindow(t, sessions, clock = 'mocked') {
  const root = createRoot(document.getElementById('root'));
  t.after(() => act(async () => root.unmount()));
  if (clock === 'mocked') t.mock.timers.enable({ apis: ['setTimeout'] });
  const surfaces = Object.fromEntries(sessions.map((id) => [id, true]));
  const render = (next = {}) => {
    Object.assign(surfaces, next);
    return act(async () =>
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
  };
  const show = (sessionId, ids, active) =>
    act(async () => applyVisualizeEvent({ sessionId, state: { sessionId, tabs: ids.map((id) => tab(id)), active } }));
  return {
    render,
    show,
    tick: (ms) => act(async () => t.mock.timers.tick(ms)),
    idle: () => act(async () => window.dispatchEvent(new window.Event(IDLE_RECLAIM_EVENT))),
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

test('the cap takes a filled page last; a password it never takes', async (t) => {
  const panels = await openWindow(t, ['u', 'x']);
  const [left, right] = [
    ['u1', 'u2', 'u3'],
    ['x1', 'x2', 'x3'],
  ];
  await panels.show('u', left, 'u1');
  await panels.show('x', right, 'x1');
  await panels.render();
  await panels.say('u1', { type: 'filled', held: true, untold: false, fields: [field] });
  await panels.show('u', left, 'u2');
  await panels.show('u', left, 'u3');
  await panels.show('x', right, 'x2');
  assert.deepEqual(names(), ['u1', 'u3', 'x1', 'x2'], 'the plain page went, though seen after the filled one');

  await panels.say('x2', { type: 'filled', held: true, untold: true, fields: [] });
  await panels.say('u3', { type: 'media', held: true, places: [] });
  await panels.show('x', right, 'x3');
  assert.deepEqual(names(), ['u1', 'u3', 'x2', 'x3']);
  await panels.show('u', left, 'u2');
  assert.deepEqual(names(), ['u2', 'u3', 'x2', 'x3']);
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
  await panels.say('k1', { type: 'filled', held: true, untold: false, fields: [field] });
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

test('a file that changes under a filled page takes none of its texts', async (t) => {
  const panels = await openWindow(t, ['u'], 'real');
  await panels.show('u', ['c1'], 'c1');
  await panels.render();
  await panels.load('c1');
  await panels.say('c1', { type: 'ready' });
  await panels.say('c1', { type: 'scrolled', x: 0, y: 200, height: 500 });
  await panels.say('c1', { type: 'filled', held: true, untold: false, fields: [field] });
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
