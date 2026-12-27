import assert from 'node:assert/strict';
import test from 'node:test';

import React, { act } from 'react';
import { createRoot } from 'react-dom/client';
import { installTestDom } from './test-support/test-dom.mjs';

installTestDom(null, {
  html: '<!doctype html><html><body></body></html>',
  jsdom: { url: 'https://mixdog.test/' },
  expose: ['navigator'],
});

const { usePaneWorkspace } = await import('./pane-workspace-state.ts');
const { navigationKey } = await import('./text-format.ts');
const { setSessionTabMode } = await import('./session-tab-mode.ts');
setSessionTabMode('multiple');

async function mountWorkspace(t) {
  let current;
  function Harness() {
    current = usePaneWorkspace(null);
    return null;
  }
  const host = document.createElement('main');
  document.body.append(host);
  const root = createRoot(host);
  await act(async () => root.render(React.createElement(Harness)));
  t.after(async () => {
    await act(async () => root.unmount());
    host.remove();
  });
  const run = (command) => act(async () => command(current));
  const groups = () =>
    current.leaves.map((leaf) => ({
      tabs: leaf.tabs.map((tab) => navigationKey(tab)),
      active: leaf.activeKey,
      focused: leaf.id === current.focusedLeafId,
    }));
  return { run, groups, workspace: () => current };
}

const session = (id) => ({ kind: 'session', id });

test('a command is readable before its render: two closes in one batch each see the one before', async (t) => {
  const { run, groups } = await mountWorkspace(t);
  await run((w) => w.openInFocused(session('a')));
  await run((w) => w.openInFocused(session('b')));
  const active = (w) => {
    const { leaves, focusedLeafId } = w.now();
    return leaves.find((leaf) => leaf.id === focusedLeafId).activeKey;
  };
  // Two archives finishing in one batch: the second decides from the pane the first left.
  await run((w) => {
    assert.equal(active(w), 'session:b');
    w.closeTabByKey('session:b');
    assert.equal(active(w), 'session:a', 'the close is seen at once');
    assert.equal(w.leaves[0].activeKey, 'session:b', 'though nothing rendered yet');
    w.closeTabByKey('session:a');
    assert.equal(w.now().leaves[0].tabs[0].kind, 'new');
  });
  assert.deepEqual(
    groups().map((group) => group.tabs.length),
    [1]
  );
});
