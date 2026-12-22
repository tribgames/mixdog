import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import React, { act } from 'react';
import { installTestDom } from './test-support/test-dom.mjs';

// A turn starting or ending swaps the tab's glyph for a status mark of another width; the title beside it must not move.
test('a tab’s title starts at one place whether its session rests, works or needs the user', async (t) => {
  const { document, root, window } = installTestDom(t, {
    rootId: 'root',
    jsdom: { url: 'https://mixdog.test/' },
    expose: ['Element', 'HTMLElement', 'Event', 'CustomEvent', 'MutationObserver', 'navigator'],
  });
  window.requestAnimationFrame = (callback) => window.setTimeout(callback, 0);
  window.cancelAnimationFrame = (handle) => window.clearTimeout(handle);
  globalThis.ResizeObserver = window.ResizeObserver = class {
    observe() {}
    unobserve() {}
    disconnect() {}
  };
  t.after(() => delete globalThis.ResizeObserver);
  const { publishCatalogApprovalSessions } = await import('./session-catalog-approvals.ts');
  const { WorkspaceTabStrip } = await import('./WorkspaceTabStrip.tsx');
  t.after(() => publishCatalogApprovalSessions([]));
  const style = document.createElement('style');
  style.textContent = ['./desktop/04-workspace-tabs.css', './agent-chat.css']
    .map((sheet) => readFileSync(new URL(sheet, import.meta.url), 'utf8'))
    .join('\n');
  document.head.append(style);
  const ids = ['chat', 'sess_home_mia'];
  const tabs = ids.map((id) => ({ key: `session:${id}`, title: id, selection: { kind: 'session', id } }));
  const show = (working) =>
    act(async () =>
      root.render(
        React.createElement(WorkspaceTabStrip, {
          tabs,
          activeKey: tabs[0].key,
          workingSessionIds: new Set(working),
          unreadSessionIds: new Set(),
          onSelectTab() {},
          onCloseTab() {},
          onReorderTab() {},
          onNewTask() {},
        })
      )
    );
  const titleStart = (id) => {
    const title = document.querySelector(`.workspace-tab[data-tab-key="session:${id}"] .workspace-tab-title`);
    const glyph = title.previousElementSibling;
    const svg = glyph.matches('svg') ? glyph : glyph.querySelector('svg');
    const sized = Number.parseFloat(window.getComputedStyle(glyph).width);
    const margin = Number.parseFloat(window.getComputedStyle(title).marginLeft) || 0;
    return (Number.isFinite(sized) ? sized : Number(svg.getAttribute('width'))) + margin;
  };
  const read = () => ids.map(titleStart);

  await show([]);
  const resting = read();
  assert.deepEqual(resting, [15, 16], 'the bubble and the bot’s face');
  await show(ids);
  assert.equal(document.querySelectorAll('.workspace-tab .workspace-tab-status').length, 2);
  assert.deepEqual(read(), resting, 'working');
  await act(async () => publishCatalogApprovalSessions(ids.map((id) => ({ id, awaitingApproval: true }))));
  assert.equal(document.querySelectorAll('.workspace-tab .workspace-tab-attention').length, 2);
  assert.deepEqual(read(), resting, 'waiting for approval');
});
