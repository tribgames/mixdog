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
const { applyVisualizeEvent, releaseVisualizeSession } = await import('./visualize-store.ts');
const { DockOpenContext, SurfaceActiveContext } = await import('./surface-activity.ts');
const { syncExpandedSurfaceFlag } = await import('./expanded-surface-flag.ts');
const { PaneSideDock } = await import('./pane-side-dock.tsx');
const { visualizePageMemoryStats } = await import('./visualize-page-memory.ts');
const { persistentImagePreviews } = await import('./image-preview-store.ts');
const { IDLE_RECLAIM_EVENT } = await import('./idle-reclaim.ts');
const { addVisualizePin, requestVisualizePinOpen, resetVisualizeFeedback } = await import(
  './visualize-feedback-store.ts'
);

/** The window's cap and the rest an unseen page is given, as the user is promised them. */
const FRAMES = 4;
const REST_MS = 10_000;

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

const unseen = {
  'another tab is shown': async (panels) => {
    await panels.show('u', ['u1', 'u2'], 'u2');
    return ['u2'];
  },
  'the conversation is parked': async (panels) => {
    await panels.render({ u: 'parked' });
    return [];
  },
  'an expanded surface covers the panel': async (_panels, t) => {
    const cover = document.createElement('div');
    cover.className = 'session-terminal-surface-container';
    Object.assign(cover.dataset, { parked: 'false', expanded: 'true' });
    document.body.append(cover);
    await act(async () => syncExpandedSurfaceFlag());
    t.after(() => {
      cover.remove();
      syncExpandedSurfaceFlag();
    });
    return [];
  },
};
for (const [name, hide] of Object.entries(unseen)) {
  test(`${name}: its page goes after a short rest`, async (t) => {
    const panels = await openWindow(t, ['u']);
    await panels.show('u', ['u1', 'u2'], 'u1');
    await panels.render();
    const page = frame('u1');
    const left = await hide(panels, t);
    await panels.tick(REST_MS - 1);
    assert.equal(frame('u1'), page, 'a quick look elsewhere costs no reload');
    await panels.tick(1);
    assert.deepEqual(names(), left);
  });

  test(`${name}: its page goes at the idle reclaim`, async (t) => {
    const panels = await openWindow(t, ['u']);
    await panels.show('u', ['u1', 'u2'], 'u1');
    await panels.render();
    const left = await hide(panels, t);
    await panels.idle();
    assert.deepEqual(names(), left);
  });
}

test('what is shown stays through an idle reclaim', async (t) => {
  const panels = await openWindow(t, ['u']);
  await panels.show('u', ['u1'], 'u1');
  await panels.render();
  const page = frame('u1');
  await panels.idle();
  await panels.tick(REST_MS * 3);
  assert.equal(frame('u1'), page);
});

const field = { selector: '#name', value: 'half a letter' };
for (const [name, message, end] of [
  ['had its video stopped', { type: 'media', held: true, places: [] }, { type: 'media', held: false, places: [] }],
  [
    'holds what the user filled in',
    { type: 'filled', held: true, untold: false, fields: [field] },
    { type: 'filled', held: false, untold: false, fields: [] },
  ],
  [
    'holds a password half typed',
    { type: 'filled', held: true, untold: true, fields: [] },
    { type: 'filled', held: false, untold: false, fields: [] },
  ],
]) {
  test(`a page that ${name} stays unseen, and goes soon after it no longer does`, async (t) => {
    const panels = await openWindow(t, ['u']);
    await panels.show('u', ['u1', 'u2'], 'u1');
    await panels.render();
    const page = frame('u1');
    await panels.say('u1', message);
    await panels.show('u', ['u1', 'u2'], 'u2');
    await panels.idle();
    await panels.tick(REST_MS * 5);
    assert.equal(frame('u1'), page);
    await panels.say('u1', end);
    await panels.tick(REST_MS);
    assert.equal(frame('u1'), null);
  });
}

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

const stopped = { type: 'media', held: true, places: [{ at: 0, time: 42 }] };
for (const [name, message, stays] of [
  ['a page whose video was stopped', stopped, false],
  ['a half-filled form', { type: 'filled', held: true, untold: false, fields: [field] }, true],
]) {
  test(`closed with its panel, ${name} ${stays ? 'stays' : 'goes'}`, async (t) => {
    const panels = await openWindow(t, ['u']);
    await panels.show('u', ['u1'], 'u1');
    await panels.render();
    await panels.say('u1', message);
    const heard = hearSeen('u1');
    await panels.render({ u: 'closed' });
    assert.equal(count(), stays ? 1 : 0, 'at once');
    if (!stays) return;
    assert.deepEqual(heard, [false], 'held, it is silent');
    await panels.tick(REST_MS);
    assert.equal(count(), 1);
  });
}

/** What frame `id` is told of being seen, from now on. */
function hearSeen(id) {
  const heard = [];
  frame(id).contentWindow.postMessage = ({ type, on }) => type === 'seen' && heard.push(on);
  return heard;
}

for (const [name, hide] of Object.entries(unseen)) {
  test(`${name}: its page is told at once, and a page that starts then hears it as it asks`, async (t) => {
    const panels = await openWindow(t, ['u']);
    await panels.show('u', ['u1', 'u2'], 'u1');
    await panels.render();
    const heard = hearSeen('u1');
    await hide(panels, t);
    assert.deepEqual(heard, [false]);
    await panels.say('u1', { type: 'sounds' });
    assert.deepEqual(heard, [false, false]);
  });
}

for (const sounding of [true, false]) {
  test(`a frame out of reach is unloaded only while something ${sounding ? 'still sounds' : 'would sound'}`, async (t) => {
    const panels = await openWindow(t, ['u']);
    window.mixdogDesktop.visualizeSounding = async () => sounding;
    t.after(() => delete window.mixdogDesktop.visualizeSounding);
    await panels.show('u', ['u1', 'u2'], 'u1');
    await panels.render();
    const sent = [];
    frame('u1').contentWindow.postMessage = ({ type }) => type === 'empty' && sent.push(type);
    await panels.show('u', ['u1', 'u2'], 'u2');
    await panels.say('u1', { type: 'late' });
    await panels.tick(REST_MS / 10);
    assert.deepEqual(sent, sounding ? ['empty'] : []);
  });
}

test('a pane hidden by another one shown alone is told too', async (t) => {
  const panels = await openWindow(t, ['u']);
  const split = { ...tab('left'), panes: [...tab('left').panes, ...tab('right').panes] };
  await act(async () =>
    applyVisualizeEvent({ sessionId: 'u', state: { sessionId: 'u', tabs: [split], active: 'left' } })
  );
  await panels.render();
  const [left, right] = [hearSeen('left'), hearSeen('right')];
  await act(async () => document.querySelector('.visualize-pane-chip').click());
  assert.deepEqual([left, right], [[], [false]]);
});

test('a phone sheet that still slides away is silent already', async (t) => {
  const panels = await openWindow(t, []);
  await panels.show('u', ['u1'], 'u1');
  const root = createRoot(document.body.appendChild(document.createElement('div')));
  t.after(() => act(async () => root.unmount()));
  const pane = React.createElement(VisualizePane, { sessionId: 'u', active: true, onClose() {} });
  const render = (open) =>
    act(async () => root.render(React.createElement(DockOpenContext.Provider, { value: open }, pane)));
  await render(true);
  const heard = hearSeen('u1');
  await render(false);
  assert.deepEqual(heard, [false]);
});

test('a page let go in the middle of a video is given its place as it starts again', async (t) => {
  const panels = await openWindow(t, ['u']);
  await panels.show('u', ['v1'], 'v1');
  await panels.render();
  await panels.load('v1');
  await panels.say('v1', { type: 'ready' });
  await panels.say('v1', { type: 'scrolled', x: 0, y: 0, height: 500 });
  await panels.say('v1', stopped);
  await panels.render({ u: 'gone' });
  await panels.render({ u: true });
  const sent = [];
  frame('v1').contentWindow.postMessage = ({ type, places }) => type === 'media-to' && sent.push(places);
  await panels.say('v1', { type: 'sounds' });
  assert.deepEqual(sent, [stopped.places]);
});

test('the panel’s own player stops unseen, whatever starts it, and stands where it was', async (t) => {
  const media = window.HTMLMediaElement.prototype;
  const running = new WeakSet();
  const at = new WeakMap();
  const before = Object.getOwnPropertyDescriptors(media);
  Object.defineProperties(media, {
    paused: {
      configurable: true,
      get() {
        return !running.has(this);
      },
    },
    currentTime: {
      configurable: true,
      get() {
        return at.get(this) ?? 0;
      },
      set(time) {
        at.set(this, time);
      },
    },
  });
  media.play = async function () {
    running.add(this);
    this.dispatchEvent(new window.Event('play'));
  };
  media.pause = function () {
    if (running.delete(this)) this.dispatchEvent(new window.Event('pause'));
  };
  t.after(() => Object.defineProperties(media, before));
  const panels = await openWindow(t, ['m']);
  const clip = {
    id: 'clip',
    label: 'clip',
    revision: 0,
    panes: [{ kind: 'video', label: 'c', target: 'c.mp4', url: 'x://c' }],
  };
  await act(async () =>
    applyVisualizeEvent({ sessionId: 'm', state: { sessionId: 'm', tabs: [clip], active: 'clip' } })
  );
  await panels.render();
  const video = document.querySelector('video');
  await act(async () => video.play());
  video.currentTime = 42;
  await panels.render({ m: 'closed' });
  assert.equal(video.paused, true);
  await act(async () => video.play());
  assert.equal(video.paused, true);
  await panels.render({ m: true });
  assert.deepEqual([video.paused, video.currentTime], [true, 42]);

  // Its conversation left and shown again makes the player anew.
  await act(async () => video.play());
  await panels.render({ m: 'gone' });
  await panels.render({ m: true });
  const again = document.querySelector('video');
  assert.notEqual(again, video);
  await act(async () => again.dispatchEvent(new window.Event('loadedmetadata')));
  assert.equal(again.paused, true);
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

test('a page whose address changes under it, as its session comes back, keeps its place and texts', async (t) => {
  const panels = await openWindow(t, ['u'], 'real');
  await panels.show('u', ['m1'], 'm1');
  await panels.render();
  await panels.load('m1');
  await panels.say('m1', { type: 'ready' });
  await panels.say('m1', { type: 'scrolled', x: 0, y: 300, height: 500 });
  await panels.say('m1', { type: 'filled', held: true, untold: false, fields: [field] });
  const moved = tab('m1');
  moved.panes[0].url = 'http://127.0.0.1:1/other/m1.html';
  await act(async () =>
    applyVisualizeEvent({ sessionId: 'u', state: { sessionId: 'u', tabs: [moved], active: 'm1' } })
  );
  const next = document.querySelector('iframe[src$="/other/m1.html"]');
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
  assert.deepEqual(
    sent
      .filter(({ type }) => type === 'fill' || type === 'scroll-to')
      .map(({ type, y, fields }) => [type, y ?? fields]),
    [
      ['fill', [field]],
      ['scroll-to', 300],
    ]
  );
});

test('a page that never answers is uncovered all the same', async (t) => {
  const panels = await openWindow(t, ['u']);
  await panels.show('u', ['w1'], 'w1');
  await panels.render();
  await panels.load('w1');
  await panels.render({ u: 'gone' });
  await panels.render({ u: true });
  assert.ok(document.querySelector('.visualize-last-picture'));
  await panels.tick(8_000);
  assert.equal(document.querySelector('.visualize-last-picture'), null);
});

/** Holds every frame out of sight until the returned call gives each the box it is shown in. */
function holdSizes(t) {
  const waiting = [];
  t.mock.property(
    globalThis,
    'ResizeObserver',
    class {
      constructor(callback) {
        this.callback = callback;
      }
      observe(target) {
        waiting.push(() => this.callback([{ target, contentRect: { width: 400, height: 300 } }]));
      }
      disconnect() {}
    }
  );
  return () =>
    act(async () => {
      for (const size of waiting) size();
    });
}

test('a page that comes back out of sight stays under its last picture until it is seen', async (t) => {
  const panels = await openWindow(t, ['u']);
  await panels.show('u', ['z1'], 'z1');
  await panels.render();
  await panels.load('z1');
  await panels.render({ u: 'gone' });
  const comeInSight = holdSizes(t);
  const cover = () => document.querySelector('.visualize-last-picture');
  await panels.render({ u: true });
  await panels.tick(20_000);
  assert.ok(cover());
  assert.equal(frame('z1'), null, 'it has not started');
  await comeInSight();
  assert.ok(frame('z1'));
  await panels.tick(7_999);
  assert.ok(cover());
  await panels.tick(1);
  assert.equal(cover(), null);
});

test('a new revision that waits out of sight takes the place of no other page until it loads', async (t) => {
  const panels = await openWindow(t, ['u']);
  const ids = ['r1', 'r2', 'r3', 'r4'];
  await panels.render();
  for (const id of ids) await panels.show('u', ids, id);
  assert.deepEqual(names(), ids);
  const comeInSight = holdSizes(t);
  const tabs = ids.map((id) => tab(id, id === 'r4' ? 1 : 0));
  await act(async () => applyVisualizeEvent({ sessionId: 'u', state: { sessionId: 'u', tabs, active: 'r4' } }));
  assert.ok(document.querySelector('.visualize-frame-pending'));
  assert.ok(frame('r1'));
  await comeInSight();
  assert.deepEqual(names(), ['r2', 'r3', 'r4', 'r4']);
});

test('a parked page waits under its last picture for its address', async (t) => {
  const panels = await openWindow(t, ['u']);
  await panels.show('u', ['p1'], 'p1');
  await panels.render();
  await panels.load('p1');
  await panels.render({ u: 'gone' });
  const at = (url) => {
    const parked = tab('p1');
    parked.panes[0].url = url;
    return act(async () =>
      applyVisualizeEvent({ sessionId: 'u', state: { sessionId: 'u', tabs: [parked], active: 'p1' } })
    );
  };
  await at('');
  await panels.render({ u: true });
  await panels.tick(5_000);
  assert.ok(document.querySelector('.visualize-last-picture'), 'an empty frame is not the page');
  await at('http://127.0.0.1:1/new/p1.html');
  assert.deepEqual(
    [...document.querySelectorAll('iframe')].map(({ src }) => src),
    ['http://127.0.0.1:1/new/p1.html']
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

const Icon = () => React.createElement('span');
/** A dock on Visualize with one page, in a pane too narrow for a diff beside it. */
async function openDock(t, sessionId) {
  const host = document.getElementById('root');
  Object.defineProperty(host, 'clientWidth', { configurable: true, get: () => 450 });
  const root = createRoot(host);
  t.after(async () => {
    await act(async () => root.unmount());
    delete host.clientWidth;
  });
  t.mock.timers.enable({ apis: ['setTimeout'] });
  await act(async () =>
    applyVisualizeEvent({ sessionId, state: { sessionId, tabs: [tab(sessionId)], active: sessionId } })
  );
  const noop = () => {};
  return (entry) =>
    act(async () =>
      root.render(
        React.createElement(PaneSideDock, {
          leafId: 'pane-1',
          groups: [['visualize'], ['source-control'], ['browser'], ['terminal']],
          descriptors: new Map([['visualize', { id: 'visualize', label: 'Visualize', icon: Icon }]]),
          focused: true,
          onSelect: noop,
          onClose: noop,
          onCloseDiff: noop,
          onFocusPane: noop,
          openFileTab: noop,
          renderBrowserSurface: () => React.createElement('div'),
          renderTerminalSurface: () => React.createElement('div'),
          renderFilesSurface: () => React.createElement('div'),
          renderFileSurface: () => React.createElement('div'),
          renderView: (_id, active) => React.createElement(VisualizePane, { sessionId, active, onClose: noop }),
          entry: { open: true, view: 'visualize', surface: '', diff: null, ...entry },
        })
      )
    );
}

for (const [name, entry] of Object.entries({
  Terminal: { surface: 'terminal' },
  Browser: { surface: 'browser' },
  Files: { surface: 'files', folder: { project: 'C:/p', rel: '', nonce: 1 } },
  'a side file': { surface: 'file', files: [{ project: 'C:/p', rel: 'a.ts', nonce: 1, openedAt: 1 }] },
  'a stacked diff': { surface: 'diff', diff: { kind: 'diff', project: 'C:/p', rel: 'a.ts', source: 'unstaged' } },
})) {
  test(`${name} over Visualize in its dock: the page goes, and comes back uncovered`, async (t) => {
    const id = `dock-${entry.surface}`;
    const show = await openDock(t, id);
    await show({});
    const page = frame(id);
    assert.ok(page);
    await act(async () => t.mock.timers.tick(REST_MS * 2));
    assert.equal(frame(id), page, 'shown, it stays');
    await show(entry);
    await act(async () => t.mock.timers.tick(REST_MS - 1));
    assert.equal(frame(id), page);
    await act(async () => t.mock.timers.tick(1));
    assert.equal(count(), 0, 'covered, it goes after its rest');
    await show({});
    assert.ok(frame(id));
    await show(entry);
    await act(async () => window.dispatchEvent(new window.Event(IDLE_RECLAIM_EVENT)));
    assert.equal(count(), 0, 'or at the idle reclaim');
  });
}

for (const [name, revision, expected] of [
  ['the same revision gets the texts back', 0, ['fill', 'scroll-to']],
  ['a changed file gets its scroll place only', 1, ['scroll-to']],
]) {
  test(`a page let go and shown again: ${name}`, async (t) => {
    const id = `rev${revision}`;
    const panels = await openWindow(t, ['u'], 'real');
    await panels.show('u', [id], id);
    await panels.render();
    await panels.load(id);
    await panels.say(id, { type: 'ready' });
    await panels.say(id, { type: 'scrolled', x: 0, y: 200, height: 500 });
    await panels.say(id, { type: 'filled', held: true, untold: false, fields: [field] });
    await panels.render({ u: 'gone' });
    await act(async () =>
      applyVisualizeEvent({ sessionId: 'u', state: { sessionId: 'u', tabs: [tab(id, revision)], active: id } })
    );
    await panels.render({ u: true });
    const sent = [];
    frame(id).contentWindow.postMessage = (message) => sent.push(message.type);
    await panels.say(id, { type: 'ready' });
    assert.deepEqual(
      sent.filter((type) => type === 'fill' || type === 'scroll-to'),
      expected
    );
  });
}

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

/** Stands in for the window's screenshot, its decoder and its encoder. */
function stubScreenshots(t) {
  const canvas = window.HTMLCanvasElement.prototype;
  const { getContext, toDataURL } = canvas;
  const { Image } = globalThis;
  globalThis.Image = class {
    naturalWidth = 200;
    naturalHeight = 100;
    set src(_value) {
      queueMicrotask(() => this.onload?.());
    }
  };
  canvas.getContext = () => ({ drawImage() {} });
  canvas.toDataURL = () => 'data:image/webp;base64,UElD';
  window.mixdogDesktop.visualizeCaptureRect = async () => 'UE5H';
  t.after(() => {
    globalThis.Image = Image;
    Object.assign(canvas, { getContext, toDataURL });
    delete window.mixdogDesktop.visualizeCaptureRect;
  });
}

test('the picture a page is covered with stays in memory, and goes with the idle reclaim, its tab and its session', async (t) => {
  stubScreenshots(t);
  const stored = t.mock.method(persistentImagePreviews, 'put');
  const panels = await openWindow(t, ['u'], 'real');
  await panels.show('u', ['s1', 's2'], 's1');
  await panels.render();
  const cover = () => document.querySelector('.visualize-last-picture img')?.getAttribute('src') ?? null;
  /** Types in the page and leaves it with the pointer, then looks at another conversation and comes back. */
  const leave = async () => {
    await panels.load('s1');
    await panels.say('s1', { type: 'ready' });
    await until(() => !document.querySelector('.visualize-last-picture'));
    await panels.say('s1', { type: 'scrolled', x: 0, y: 90, height: 500 });
    const cell = frame('s1').closest('.visualize-pane-cell');
    cell.querySelector('.visualize-pane-content').getBoundingClientRect = () => new window.DOMRect(0, 0, 400, 300);
    frame('s1').contentWindow.postMessage = (message) => {
      if (message.type !== 'picture') return;
      const data = { __mixdogVisualize: 1, type: 'pictured', id: message.id, ok: true };
      window.dispatchEvent(new window.MessageEvent('message', { data, source: frame('s1').contentWindow }));
    };
    await act(async () => {
      cell.dispatchEvent(new window.MouseEvent('pointerout', { bubbles: true, relatedTarget: document.body }));
    });
    await until(() => visualizePageMemoryStats().pictures > 0);
    await panels.render({ u: 'gone' });
  };
  await leave();
  await panels.render({ u: true });
  assert.equal(cover(), 'data:image/webp;base64,UElD');
  assert.equal(stored.mock.callCount(), 0, 'nothing of the page reaches the device');

  await leave();
  await panels.idle();
  await panels.render({ u: true });
  assert.equal(cover(), null, 'the idle reclaim took it');

  for (const [what, forget] of [
    ['its tab closed', () => panels.show('u', ['s2'], 's2')],
    ['its session deleted', () => act(async () => releaseVisualizeSession('u'))],
  ]) {
    await leave();
    await forget();
    assert.equal(visualizePageMemoryStats().pictures, 0, what);
    await panels.show('u', ['s1', 's2'], 's1');
    await panels.render({ u: true });
  }
  assert.equal(stored.mock.callCount(), 0);
});
