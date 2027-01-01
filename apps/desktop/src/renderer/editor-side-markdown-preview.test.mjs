// The Markdown preview of a side dock, over a stand-in for the text its editor tab holds.
import assert from 'node:assert/strict';
import { registerHooks } from 'node:module';
import test from 'node:test';
import React, { act } from 'react';
import { installTestDom } from './test-support/test-dom.mjs';

const listeners = new Set();
let text = '# First';
let reads = 0;
const model = {
  getValue() {
    reads += 1;
    return text;
  },
  onDidChangeContent(listener) {
    listeners.add(listener);
    return { dispose: () => listeners.delete(listener) };
  },
  onWillDispose: () => ({ dispose() {} }),
};
globalThis.__previewMonaco = {
  Uri: { parse: (path) => path },
  editor: { getModel: () => model, onDidCreateModel: () => ({ dispose() {} }) },
};
registerHooks({
  resolve(specifier, context, next) {
    if (specifier === './monaco-setup') {
      return {
        url: 'data:text/javascript,export const monaco = globalThis.__previewMonaco;',
        shortCircuit: true,
      };
    }
    return next(specifier, context);
  },
});

test('a hidden preview follows no edit, and shows the present text as it is shown', async (t) => {
  const { document, root } = installTestDom(t, {
    expose: ['HTMLElement', 'Element', 'Node', 'navigator', 'localStorage'],
    rootId: 'root',
  });
  const { default: Preview } = await import('./editor-side-markdown-preview.tsx');
  const onSideChrome = () => {};
  const show = (active) =>
    act(async () =>
      root.render(React.createElement(Preview, { projectPath: 'C:/p', relPath: 'a.md', active, onSideChrome }))
    );
  const edit = (next) =>
    act(async () => {
      text = next;
      for (const listener of [...listeners]) listener();
      await new Promise((resolve) => setTimeout(resolve, 120));
    });
  await show(true);
  await edit('# Second');
  assert.match(document.body.textContent, /Second/);

  await show(false);
  reads = 0;
  for (let round = 1; round <= 5; round += 1) await edit(`# Round ${round}`);
  assert.equal(reads, 0);
  assert.match(document.body.textContent, /Second/, 'it keeps what it showed');

  await show(true);
  assert.match(document.body.textContent, /Round 5/);
});
