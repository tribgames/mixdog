import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import { installTestDom } from './test-support/test-dom.mjs';

const { dom } = installTestDom(null, {
  html: '<!doctype html><html><body></body></html>',
  jsdom: { url: 'https://mixdog.test/' },
  expose: ['HTMLElement', 'Node'],
});
test.after(() => dom.window.close());
const { createRoot } = await import('react-dom/client');
const { usePaneFileDrop } = await import('./use-pane-workspace-interactions.ts');

const PATHS = 'application/x-mixdog-folder-paths';

function Cells({ onOpen }) {
  const propsFor = usePaneFileDrop(onOpen);
  return React.createElement(
    React.Fragment,
    null,
    React.createElement('div', { id: 'a', ...propsFor('a') }),
    React.createElement('div', { id: 'b', ...propsFor('b') })
  );
}

const cell = (id) => document.getElementById(id);
const drag = async (target, type, { types = [], items = [], data = {} } = {}) => {
  const event = new dom.window.Event(type, { bubbles: true, cancelable: true });
  const dataTransfer = { types, items, files: [], getData: (key) => data[key] ?? '', dropEffect: '' };
  Object.assign(event, { dataTransfer, relatedTarget: null });
  await act(async () => target.dispatchEvent(event));
  return event;
};

test('a pane shows the drop zone for files it can open, refuses files with no path and ignores other drags', async (t) => {
  const host = document.createElement('main');
  document.body.append(host);
  const root = createRoot(host);
  t.after(async () => {
    await act(async () => root.unmount());
    host.remove();
  });
  const opened = [];
  await act(async () =>
    root.render(React.createElement(Cells, { onOpen: (leafId, paths) => opened.push([leafId, paths]) }))
  );

  const files = await drag(cell('a'), 'dragover', { types: ['Files'] });
  assert.equal(files.defaultPrevented, true);
  assert.equal(files.dataTransfer.dropEffect, 'copy');
  assert.equal(cell('a').dataset.fileDropping, 'true');
  assert.equal(cell('b').dataset.fileDropping, undefined);

  const pathless = await drag(cell('b'), 'dragover', { items: [{ kind: 'file', type: 'image/png' }] });
  assert.equal(pathless.defaultPrevented, false);
  assert.equal(pathless.dataTransfer.dropEffect, 'none');
  assert.equal(cell('b').hasAttribute('data-drag-invalid'), true);
  assert.equal(cell('b').dataset.fileDropping, undefined);
  assert.equal(cell('a').dataset.fileDropping, undefined, 'only the pane under the drag answers');

  const text = await drag(cell('a'), 'dragover', { types: ['text/plain'] });
  assert.equal(text.defaultPrevented, false);
  assert.equal(text.dataTransfer.dropEffect, '');
  assert.equal(cell('a').hasAttribute('data-drag-invalid'), false);
  await drag(cell('b'), 'dragleave');
  assert.equal(cell('b').hasAttribute('data-drag-invalid'), false);

  await drag(cell('a'), 'dragover', { types: [PATHS] });
  await drag(cell('a'), 'drop', { types: [PATHS], data: { [PATHS]: JSON.stringify(['C:/proj/a.txt']) } });
  assert.deepEqual(opened, [['a', ['C:/proj/a.txt']]], 'the dropped path opens as before');
  assert.equal(cell('a').dataset.fileDropping, undefined);
});
