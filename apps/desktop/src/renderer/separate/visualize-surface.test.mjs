import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import { createRoot } from 'react-dom/client';
import { installTestDom } from '../test-support/test-dom.mjs';

installTestDom(null, {
  html: '<!doctype html><html><body><main id="root"></main></body></html>',
  jsdom: { url: 'https://mixdog.test/' },
  expose: ['navigator', 'Element', 'HTMLElement', 'HTMLIFrameElement', 'Node', 'window', 'KeyboardEvent', 'MouseEvent'],
  actEnvironment: false,
});
globalThis.IS_REACT_ACT_ENVIRONMENT = true;
window.HTMLElement.prototype.scrollIntoView = () => {};
globalThis.requestAnimationFrame = (callback) => setTimeout(callback, 0);
globalThis.cancelAnimationFrame = (handle) => clearTimeout(handle);
window.mixdogDesktop = { visualizeCommand: async () => ({}) };

const { visualizeSurface } = await import('./visualize-surface.tsx');
const { VisualizePane } = await import('../VisualizePane.tsx');
const { applyVisualizeEvent, releaseVisualizeSession, resetVisualizePanelMemory } = await import(
  '../visualize-store.ts'
);
const { resetVisualizeWindows, tellVisualizeWindows, visualizeStandsHere } = await import('../visualize-windows.ts');
const { keptCommentDraft, keepCommentDraft } = await import('../visualize-page-memory.ts');

const PART = { kind: 'visualize', sessionId: 's1' };
const page = (name) => ({ kind: 'html', label: name, target: name, url: `http://127.0.0.1:1/${name}` });
const STATE = {
  sessionId: 's1',
  active: 'split',
  tabs: [
    { id: 'split', label: 'split', revision: 0, panes: [page('a.html'), page('b.html')] },
    {
      id: 'clip',
      label: 'clip',
      revision: 0,
      panes: [{ kind: 'video', label: 'clip.mp4', target: 'clip.mp4', url: 'x://clip' }],
    },
  ],
};
const root = createRoot(document.getElementById('root'));
const render = (element) => act(async () => root.render(element));
const pane = () => render(React.createElement(VisualizePane, { sessionId: 's1', active: true, onClose() {} }));
const click = (element) => act(async () => element.dispatchEvent(new window.MouseEvent('click', { bubbles: true })));
const $ = (selector) => document.querySelector(selector);
const menuItem = async (label) => {
  await click($('.dock-header-more'));
  return [...document.querySelectorAll('.dock-header-menu button')].find((item) => item.textContent.includes(label));
};
const collect = async () => JSON.parse(JSON.stringify(await visualizeSurface.collect(PART)));

/** Another window: nothing of what this one knew. */
async function elsewhere() {
  await render(null);
  releaseVisualizeSession('s1');
  resetVisualizeWindows();
  resetVisualizePanelMemory();
}

test('the view goes along: one pane alone, source, comment mode and a comment half written', async () => {
  applyVisualizeEvent({ sessionId: 's1', state: STATE });
  await pane();
  await click($('.visualize-view-pick[data-pane="1"]'));
  await click(await menuItem('Source'));
  await click($('button[aria-label="Comment"]'));
  const draft = { mode: 'new', rect: { x: 0, y: 0, width: 0.5, height: 0.5 } };
  keepCommentDraft('s1', 'split', 1, { draft, note: 'wider' });
  const handover = await collect();

  await elsewhere();
  assert.equal(keptCommentDraft('s1', 'split', 1), undefined);
  await render(React.createElement(visualizeSurface.Surface, { part: PART, handover, onClose() {} }));
  assert.equal($('.visualize-view-pick[data-pane="1"]').getAttribute('aria-pressed'), 'true');
  assert.equal($('button[aria-label="Comment"]').getAttribute('aria-pressed'), 'true');
  assert.equal((await menuItem('Source')).getAttribute('aria-checked'), 'true');
  assert.deepEqual(keptCommentDraft('s1', 'split', 1), { draft, note: 'wider' });
  assert.equal(window.localStorage.getItem('mixdog.visualize.panels.v1')?.includes('s1') ?? false, false);
  await elsewhere();
});

test('a player stands paused where its window had it, and plays on in the window it goes to', async () => {
  let paused = true;
  const media = window.HTMLMediaElement.prototype;
  media.play = async () => {
    paused = false;
  };
  media.pause = () => {
    paused = true;
  };
  Object.defineProperty(media, 'paused', { configurable: true, get: () => paused });
  const at = new WeakMap();
  Object.defineProperty(media, 'currentTime', {
    configurable: true,
    get() {
      return at.get(this) ?? 0;
    },
    set(time) {
      at.set(this, time);
    },
  });
  const loaded = () => act(async () => $('video').dispatchEvent(new window.Event('loadedmetadata')));

  applyVisualizeEvent({ sessionId: 's1', state: { ...STATE, active: 'clip' } });
  await pane();
  await loaded();
  $('video').currentTime = 12;
  const out = await collect();
  out.pages.pages[0][1].landing.media = { time: 40, playing: true };
  await render(null);
  visualizeSurface.restore(PART, out);
  await pane();
  await loaded();
  assert.equal($('video').currentTime, 40);
  assert.equal(paused, true);

  // Taken once: a later mount is this window's own again.
  assert.equal((await collect()).pages.pages[0][1].landing.media.time, 40);
  await elsewhere();

  paused = true;
  await render(React.createElement(visualizeSurface.Surface, { part: PART, handover: out, onClose() {} }));
  await loaded();
  assert.deepEqual([$('video').currentTime, paused], [40, false]);
  await collect();
  assert.equal(paused, true, 'silent from the press that closes its window');
  await elsewhere();
});

test('tabs whose window is closed come back behind the one shown here', async () => {
  const apart = { ...PART, tabIds: ['clip'] };
  applyVisualizeEvent({ sessionId: 's1', state: STATE });
  await pane();
  const handover = JSON.parse(JSON.stringify(await visualizeSurface.collect(apart)));
  handover.view = { ...(await collect()).view, tabId: 'clip' };
  await act(async () => applyVisualizeEvent({ sessionId: 's1', state: { ...STATE, active: 'split' } }));
  await act(async () => visualizeSurface.restore(apart, handover, 'kept'));
  assert.equal($('.browser-tab.is-active').dataset.visualizeTabId, 'split');
  await elsewhere();
});

test('tabs closed with their window are closed as by their own X', async (t) => {
  const asked = [];
  const { visualizeCommand } = window.mixdogDesktop;
  window.mixdogDesktop.visualizeCommand = async (command) => asked.push(command);
  t.after(() => {
    window.mixdogDesktop.visualizeCommand = visualizeCommand;
  });
  await visualizeSurface.end({ ...PART, tabIds: ['clip'] });
  assert.deepEqual(asked, [{ sessionId: 's1', tabId: 'clip', action: 'close' }]);
});

test('a panel that stayed mounted under the window it went to shows what comes back', async () => {
  applyVisualizeEvent({ sessionId: 's1', state: STATE });
  await pane();
  const handover = await collect();
  handover.view = { ...handover.view, zoom: 1.5, comment: true };
  await act(async () => visualizeSurface.restore(PART, handover));
  assert.equal($('.browser-zoom-percent span').textContent, '150%');
  assert.equal($('button[aria-label="Comment"]').getAttribute('aria-pressed'), 'true');
  await elsewhere();
});

test('the X of its window ends its place there: the main window shows the next visual again', async (t) => {
  await elsewhere();
  const { userAgent } = window.navigator;
  Object.defineProperty(window.navigator, 'userAgent', { configurable: true, value: 'Electron' });
  let hear;
  const told = [];
  window.BroadcastChannel = class {
    set onmessage(listener) {
      hear = (data) => listener({ data });
    }
    postMessage(note) {
      told.push(note);
    }
    close() {}
  };
  let closed;
  window.mixdogDesktop.separate = {
    on(listener) {
      closed = (part) => listener({ type: 'closed', key: 'visualize:s1', part, handover: {} });
      return () => {};
    },
  };
  t.after(() => {
    resetVisualizeWindows();
    delete window.BroadcastChannel;
    delete window.mixdogDesktop.separate;
    Object.defineProperty(window.navigator, 'userAgent', { configurable: true, value: userAgent });
  });
  tellVisualizeWindows({ type: 'ask' });
  hear({ type: 'stands', part: PART, on: true });
  assert.equal(visualizeStandsHere('s1', 'split'), false);
  // Main destroys the window: its page has no time to say that it leaves.
  closed(PART);
  assert.equal(visualizeStandsHere('s1', 'split'), true);
  assert.deepEqual(told.at(-1), { type: 'stands', part: PART, on: false }, 'the other windows hear it too');
});
