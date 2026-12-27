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
const { resetVisualizeWindows } = await import('../visualize-windows.ts');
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
