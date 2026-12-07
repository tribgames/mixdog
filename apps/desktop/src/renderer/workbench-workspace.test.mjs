import assert from 'node:assert/strict';
import test, { after } from 'node:test';
import React, { act } from 'react';
import { createRoot } from 'react-dom/client';
import { installTestDom } from './test-support/test-dom.mjs';

const { restore } = installTestDom(null, {
  html: '<!doctype html><html><body></body></html>',
  jsdom: { url: 'https://mixdog.test/' },
  expose: ['Node', 'HTMLElement'],
});
after(restore);

const { useWorkbenchWorkspace } = await import('./workbench-workspace.ts');

test('a stale mixdog.desktop-workbench-workspace.v1 entry does not override the fallback folder', async (t) => {
  window.localStorage.setItem(
    'mixdog.desktop-workbench-workspace.v1',
    JSON.stringify({
      kind: 'workspace',
      name: 'Stale Workspace',
      folders: [{ path: 'C:/stale/old-a' }, { path: 'C:/stale/old-b' }],
    })
  );
  let seen = null;
  function Harness() {
    seen = useWorkbenchWorkspace('C:/work/current');
    return null;
  }
  const host = document.createElement('main');
  document.body.append(host);
  const root = createRoot(host);
  t.after(async () => {
    await act(async () => root.unmount());
    host.remove();
    window.localStorage.clear();
  });
  await act(async () => root.render(React.createElement(Harness)));
  assert.deepEqual(seen.workspace, {
    kind: 'folder',
    name: 'current',
    folders: [{ path: 'C:/work/current' }],
  });
});
