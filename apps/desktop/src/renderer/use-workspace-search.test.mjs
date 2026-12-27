import assert from 'node:assert/strict';
import test, { after } from 'node:test';
import React, { act } from 'react';
import { installTestDom } from './test-support/test-dom.mjs';

const { restore } = installTestDom(null, {
  html: '<!doctype html><html><body></body></html>',
  jsdom: { url: 'https://mixdog.test/', pretendToBeVisual: true },
  expose: ['Node', 'HTMLElement', 'HTMLInputElement'],
});
after(restore);

const { createRoot } = await import('react-dom/client');
const { useWorkspaceSearch } = await import('./use-workspace-search.ts');

async function mount(t, projectPath, desktop) {
  t.mock.timers.enable({ apis: ['setTimeout'] });
  window.mixdogDesktop = desktop;
  const seen = { current: null };
  function Harness() {
    seen.current = useWorkspaceSearch(projectPath, true);
    return null;
  }
  const host = document.createElement('main');
  document.body.append(host);
  const root = createRoot(host);
  t.after(async () => {
    await act(async () => root.unmount());
    host.remove();
    delete window.mixdogDesktop;
  });
  await act(async () => root.render(React.createElement(Harness)));
  return seen;
}

// Past the query debounce, then one macrotask so the faked desktop reads resolve.
const advance = (t, ms) =>
  act(async () => {
    t.mock.timers.tick(ms);
    await new Promise(setImmediate);
  });
const settleSearch = (t) => advance(t, 200);

test('a Contents query settles with the full-text results', async (t) => {
  const seen = await mount(t, '/p', {
    searchWorkspaceText: async (_project, options) => ({
      files: [],
      matchCount: 3,
      limitHit: false,
      echo: options.query,
    }),
  });
  await act(async () => {
    seen.current.setSearchMode('contents');
    seen.current.setQuery('bar');
  });
  await settleSearch(t);
  const { settled } = seen.current;
  assert.equal(settled.mode, 'contents');
  assert.equal(settled.error, '');
  assert.deepEqual(settled.names, []);
  assert.equal(settled.contents[0].matchCount, 3);
  assert.equal(settled.contents[0].echo, 'bar');
});

test('a failed Names query settles with the error instead of looking like empty results', async (t) => {
  const seen = await mount(t, '/p', {
    searchProjectFiles: async () => {
      throw new Error('scanner offline');
    },
  });
  await act(async () => seen.current.setQuery('foo'));
  await settleSearch(t);
  assert.equal(seen.current.settled.error, 'scanner offline');
  assert.deepEqual(seen.current.settled.names, []);
});
