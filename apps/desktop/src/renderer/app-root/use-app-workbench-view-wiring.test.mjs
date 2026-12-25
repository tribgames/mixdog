import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import { createRoot } from 'react-dom/client';
import { installTestDom } from '../test-support/test-dom.mjs';

installTestDom(null, {
  html: '<!doctype html><html><body></body></html>',
  jsdom: { url: 'https://mixdog.test/', pretendToBeVisual: true },
  expose: ['Element', 'HTMLElement', 'Node', 'KeyboardEvent', 'MouseEvent', 'Event', 'CustomEvent', 'navigator'],
});
window.matchMedia = () => ({ matches: false, addEventListener() {}, removeEventListener() {} });
globalThis.ResizeObserver = window.ResizeObserver = class {
  observe() {}
  unobserve() {}
  disconnect() {}
};
window.mixdogDesktop = {};

const { usePaneWorkspace } = await import('../pane-workspace-state.ts');
const { useSidebarEntryEvents } = await import('./use-app-workbench-view-wiring.ts');

async function mount(t, overrides = {}) {
  const host = document.createElement('div');
  document.body.append(host);
  const root = createRoot(host);
  t.after(async () => {
    await act(async () => root.unmount());
    host.remove();
  });
  const calls = [];
  const app = { calls };
  const record =
    (name) =>
    (...args) =>
      void calls.push([name, ...args]);
  function Harness() {
    app.workspace = usePaneWorkspace(null);
    app.events = useSidebarEntryEvents(
      { paneWorkspace: app.workspace, shellPanels: { openConversationCommandSurface: record('surface') } },
      { closeSidebarForNavigation() {}, stageNewTaskProject: record('project') },
      record('startTask'),
      { openSession: async (id) => calls.push(['openSession', id]), renameProject: async () => {} },
      { openOverShownView: overrides.openOverShownView ?? ((_key, open) => open()) },
      {
        openProjectSettings() {},
        // The pane chrome's activatePaneSurface: the selection follows the shown tab.
        activatePaneSurface: record('activate'),
      }
    );
    return null;
  }
  await act(async () => root.render(React.createElement(Harness)));
  return app;
}

test('"Open in split pane" opens the session beside the focused pane and selects it, its title unpinned', async (t) => {
  const app = await mount(t);
  const before = app.workspace.focusedLeafId;

  await act(async () => app.events.sidebarOpenSessionInSplit('s1', 'Catalog title'));

  assert.equal(app.workspace.leaves.length, 2);
  assert.notEqual(app.workspace.focusedLeafId, before);
  assert.deepEqual(app.workspace.focusedLeaf.tabs, [{ kind: 'session', id: 's1' }]);
  assert.deepEqual(app.calls, [['activate', { kind: 'session', id: 's1' }]]);
});

test('"Fork session" of a conversation that is out opens nothing here: its own window is asked', async (t) => {
  const { resetOutParts, setOutPart } = await import('../separate/out-parts.ts');
  const app = await mount(t);
  const opened = [];
  window.mixdogDesktop.separate = { open: async (...given) => opened.push(given) };
  t.after(() => {
    resetOutParts();
    delete window.mixdogDesktop.separate;
  });
  const part = { kind: 'conversation', sessionId: 's1' };
  setOutPart('conversation:s1', { part });
  await act(async () => app.events.sidebarInheritSession('s1'));
  assert.deepEqual(app.calls, []);
  assert.deepEqual(opened, [[part, { surface: 'inherit' }]]);
});

test("a project's + and a session's Inherit do nothing until the view in front may close", async (t) => {
  const held = [];
  const app = await mount(t, { openOverShownView: (key, open) => held.push([key, open]) });
  await act(async () => app.events.sidebarNewProjectTask('C:/p'));
  await act(async () => app.events.sidebarInheritSession('s1'));
  assert.deepEqual(app.calls, [], 'cancelled, the new task keeps its project');
  assert.deepEqual(
    held.map(([key]) => key),
    ['', 'session:s1']
  );
  await act(async () => held[0][1]());
  assert.deepEqual(app.calls.splice(0), [['startTask'], ['project', 'C:/p']]);
  await act(async () => held[1][1]());
  assert.deepEqual(app.calls, [
    ['openSession', 's1'],
    ['surface', 'inherit', 's1'],
  ]);
});
