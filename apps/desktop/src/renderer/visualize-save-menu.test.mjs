// What the ⋯ menu of a visualize tab offers to save, on the PC and on a paired phone, by what the tab shows.
import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import { createRoot } from 'react-dom/client';
import { installTestDom } from './test-support/test-dom.mjs';

installTestDom(null, {
  html: '<!doctype html><html><body><main id="root"></main></body></html>',
  jsdom: { url: 'https://mixdog.test/' },
  expose: ['navigator', 'Element', 'HTMLElement', 'Node', 'window'],
});

const { useVisualizePanelExtras } = await import('./VisualizePanelExtras.tsx');
const { setVisualizeSoloPane } = await import('./visualize-solo-pane.ts');
const { DESKTOP_TOAST_EVENT } = await import('./desktop-toasts.tsx');

const file = (kind, name) => ({ kind, label: name, target: `media/${name}`, url: `mixdog-media://${name}` });
const page = file('html', 'a.html');
const clip = file('video', 'a.mp4');
const drawing = {
  kind: 'inline',
  label: 'Flow',
  target: 'Flow',
  url: '',
  inline: { kind: 'mermaid', source: 'graph TD' },
};

async function extrasOf(t, panes, { remote = false, solo = null, tab = {}, api = {} } = {}) {
  window.mixdogDesktop = {
    ...(remote ? { visualizeExport: async () => ({}), visualizePaneSource: async () => ({}) } : {}),
    ...api,
  };
  let extras;
  function Probe() {
    extras = useVisualizePanelExtras('s1', { id: 't1', label: 'tab', revision: 0, panes, ...tab }, remote);
    return null;
  }
  const root = createRoot(document.getElementById('root'));
  await act(async () => {
    setVisualizeSoloPane('s1', 't1', solo);
    root.render(React.createElement(Probe));
  });
  t.after(() => act(async () => root.unmount()));
  return extras;
}
const words = ({ actions }) => actions.map(({ label, detail }) => (detail ? `${label} ${detail}` : label));

test('a file is saved as itself; a picture of the view is offered only for a page, a drawing and panes side by side', async (t) => {
  const pc = async (panes, more) => words(await extrasOf(t, panes, more));
  const phone = async (panes, more) => {
    const extras = await extrasOf(t, panes, { ...more, remote: true });
    assert.equal(extras.external.label, 'Download / Share');
    assert.equal(typeof extras.external.onOpen, 'function');
    return words(extras);
  };
  for (const single of [clip, file('audio', 'a.mp3'), file('document', 'a.docx')]) {
    assert.deepEqual(await pc([single]), ['Save file as…'], single.kind);
    assert.deepEqual(await phone([single]), [], single.kind);
  }
  assert.deepEqual(await pc([file('pdf', 'a.pdf')]), ['Save file as…']);
  assert.deepEqual(await phone([file('pdf', 'a.pdf')]), ['Save as PDF']);
  assert.deepEqual(await pc([file('image', 'a.png')]), ['Save image as…']);
  assert.deepEqual(await phone([file('image', 'a.png')]), []);

  assert.deepEqual(await pc([page]), ['Source', 'Save as PNG', 'Save as PDF']);
  assert.deepEqual(await phone([page]), ['Source', 'Save as PNG', 'Save as PDF']);
  assert.deepEqual(await pc([drawing]), ['Source', 'Save as PNG', 'Save to project']);
  assert.deepEqual(await phone([drawing]), ['Source', 'Save as PNG', 'Save to project']);

  const split = [clip, file('video', 'b.mp4')];
  assert.deepEqual(await pc(split), ['Save file as… a.mp4', 'Save as PNG']);
  assert.deepEqual(await phone(split), ['Save as PNG']);
  assert.deepEqual(await pc(split, { solo: 1 }), ['Save file as…']);
  assert.deepEqual(await phone(split, { solo: 1 }), []);
});

test('Save file as… saves the pane on screen and says where it went, that it was cancelled, or why it failed', async (t) => {
  const sent = [];
  const toasts = [];
  const told = (event) => toasts.push(event.detail.text);
  window.addEventListener(DESKTOP_TOAST_EVENT, told);
  t.after(() => window.removeEventListener(DESKTOP_TOAST_EVENT, told));
  const save = async (answer) => {
    toasts.length = 0;
    const visualizeCommand = async (command) => {
      sent.push(command);
      return answer();
    };
    const extras = await extrasOf(t, [clip, file('video', 'b.mp4')], { solo: 1, api: { visualizeCommand } });
    await act(async () => extras.actions.find(({ id }) => id === 'save-file').onSelect());
    return toasts;
  };
  assert.deepEqual(await save(() => ({ path: 'D:\\films\\b.mp4' })), ['Saving…', 'Saved to b.mp4']);
  assert.deepEqual(sent, [{ sessionId: 's1', tabId: 't1', action: 'export', format: 'file', pane: 1 }]);
  assert.deepEqual(await save(() => ({ canceled: true })), ['Saving…']);
  const failed = await save(() => Promise.reject(new Error('target not found: media/b.mp4')));
  assert.match(failed.at(-1), /^File not found .*media\/b\.mp4/);
});

test('an Office document saved on a phone keeps its own name; one an older PC converts is named as the PDF it is', async (t) => {
  const deck = { ...file('document', 'index.pptx'), label: 'deck', target: 'deck/index.pptx' };
  const asked = [];
  const savedAs = async (mime) => {
    const opened = {
      mime,
      size: 3,
      version: '1',
      laneUrl: () => '',
      range: () => new Promise(() => {}),
    };
    const visualizePaneSource = async (...args) => {
      asked.push(args);
      return { kind: 'document', file: opened };
    };
    const { external } = await extrasOf(t, [deck], { remote: true, tab: { id: mime }, api: { visualizePaneSource } });
    await act(async () => external.onOpen());
    await act(async () => new Promise((resolve) => setTimeout(resolve, 0)));
    return [...document.querySelectorAll('.file-download-name')].at(-1).textContent;
  };
  assert.equal(await savedAs('application/octet-stream'), 'index.pptx');
  assert.equal(await savedAs('application/pdf'), 'index.pptx.pdf');
  assert.deepEqual(asked[0].slice(2), [0, { asFile: true }]);
});
