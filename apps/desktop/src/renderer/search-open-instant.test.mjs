// Opening Search and typing into it paint finished frames: the dock chunk
// renders synchronously once loaded, the file tree opens on its cached root,
// the phone drawer waits for the chunk, and a new query never blanks the list.
import assert from 'node:assert/strict';
import test, { after } from 'node:test';
import React, { act } from 'react';
import { installTestDom } from './test-support/test-dom.mjs';

const { restore } = installTestDom(null, {
  html: '<!doctype html><html><body></body></html>',
  jsdom: { url: 'https://mixdog.test/', pretendToBeVisual: true },
  expose: ['Node', 'HTMLElement', 'HTMLInputElement', 'Event', 'KeyboardEvent', 'navigator'],
  globals: {
    ResizeObserver: class {
      observe() {}
      unobserve() {}
      disconnect() {}
    },
  },
});
after(restore);

const { createRoot } = await import('react-dom/client');
const { SearchPane } = await import('./SearchPane.tsx');
const { resetExplorerRootCache } = await import('./explorer-root-cache.ts');

const ROOT_ENTRIES = [
  { name: 'src', dir: true },
  { name: 'readme.md', dir: false },
];

function mount(t) {
  const host = document.createElement('main');
  document.body.append(host);
  const root = createRoot(host);
  t.after(async () => {
    await act(async () => root.unmount());
    host.remove();
  });
  return { host, render: (node) => act(async () => root.render(node)) };
}

const controlled = () => Promise.withResolvers();
const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));
/** Puts the test on mocked timers; the call it returns moves past the query debounce (use-workspace-search.ts). */
function debounceClock(t) {
  t.mock.timers.enable({ apis: ['setTimeout'] });
  t.after(() => t.mock.timers.reset());
  return () => act(async () => t.mock.timers.tick(150));
}
const type = (input, value) =>
  act(async () => {
    Object.getOwnPropertyDescriptor(window.HTMLInputElement.prototype, 'value').set.call(input, value);
    input.dispatchEvent(new window.Event('input', { bubbles: true }));
    input.dispatchEvent(new window.Event('change', { bubbles: true }));
  });

test('a long result list mounts the rows near its viewport, not every result', async (t) => {
  resetExplorerRootCache();
  const pastDebounce = debounceClock(t);
  const rowHeight = Object.getOwnPropertyDescriptor(window.HTMLElement.prototype, 'offsetHeight');
  Object.defineProperty(window.HTMLElement.prototype, 'offsetHeight', { configurable: true, get: () => 31 });
  t.after(() => Object.defineProperty(window.HTMLElement.prototype, 'offsetHeight', rowHeight));
  // The results box sits at the top; what it holds moves up as it scrolls.
  const boxOf = window.Element.prototype.getBoundingClientRect;
  window.Element.prototype.getBoundingClientRect = function () {
    const list = this.closest?.('.workbench-search-results');
    const top = list && list !== this ? -list.scrollTop : 0;
    return { top, bottom: top, left: 0, right: 0, width: 0, height: 0, x: 0, y: top };
  };
  t.after(() => {
    window.Element.prototype.getBoundingClientRect = boxOf;
  });
  const searches = [];
  const opened = [];
  window.mixdogDesktop = {
    listProjectDir: async () => ROOT_ENTRIES.map((entry) => ({ ...entry })),
    searchProjectFiles: (_project, query) => {
      const read = controlled();
      searches.push({ query, read });
      return read.promise;
    },
  };
  const view = mount(t);
  await view.render(
    React.createElement(SearchPane, {
      projectPath: 'C:/demo',
      gitStatus: null,
      active: true,
      headerActionSlot: null,
      onOpenFile: (project, rel) => opened.push(`${project}:${rel}`),
    })
  );
  await type(view.host.querySelector('.workbench-explorer-search input'), 'file');
  await pastDebounce();
  t.mock.timers.reset();
  const paths = Array.from({ length: 199 }, (_, index) => `src/file-${index}.ts`);
  await act(async () => searches[0].read.resolve(paths));
  const rows = [...view.host.querySelectorAll('.workbench-search-name-row')];
  const row = (name) =>
    [...view.host.querySelectorAll('.workbench-search-name-row')].find(
      (node) => node.querySelector('b').textContent === name
    );
  assert.equal(view.host.querySelector('.workbench-search-summary').textContent, '199 files');
  assert.ok(rows.length > 0 && rows.length < paths.length, `${rows.length} of ${paths.length} rows mounted`);
  await act(async () => rows[0].click());
  assert.deepEqual(opened, ['C:/demo:src/file-0.ts']);

  // Scrolled near the end on the list's first mount: the rows there mount and open, and the focused row keeps the
  // neighbour Tab moves to.
  await act(async () => rows[0].focus());
  const list = view.host.querySelector('.workbench-search-results');
  Object.defineProperty(list, 'scrollTop', { configurable: true, writable: true, value: 190 * 31 });
  await act(async () => {
    list.dispatchEvent(new window.Event('scroll'));
    await sleep(20);
  });
  assert.ok(row('file-195.ts'), 'a row near the end mounts');
  assert.ok(row('file-0.ts') && row('file-1.ts'), 'the focused row and its next neighbour stay mounted');
  await act(async () => row('file-195.ts').click());
  assert.deepEqual(opened, ['C:/demo:src/file-0.ts', 'C:/demo:src/file-195.ts']);
});
