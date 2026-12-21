import assert from 'node:assert/strict';
import test from 'node:test';

import React, { act } from 'react';
import { createRoot } from 'react-dom/client';
import { installTestDom } from './test-support/test-dom.mjs';

installTestDom(null, {
  html: '<!doctype html><html><body></body></html>',
  jsdom: { url: 'https://mixdog.test/' },
  expose: ['Element', 'HTMLElement', 'KeyboardEvent', 'MouseEvent', 'Event', 'CustomEvent', 'navigator'],
});
window.requestAnimationFrame = (callback) => window.setTimeout(callback, 0);
window.cancelAnimationFrame = (handle) => window.clearTimeout(handle);
// React-DOM loaded before this DOM, so it takes the input-event fallback.
window.HTMLElement.prototype.attachEvent ??= () => {};
window.HTMLElement.prototype.detachEvent ??= () => {};

const { workspaceMobileTabPill } = await import('./WorkspaceTabStrip.tsx');
const { useTabRename } = await import('./workspace-tab-strip-state.ts');
const { draftTitle, retainDraftTitles, setDraftTitle, takeDraftTitle, useDraftTitles } = await import(
  './draft-title-store.ts'
);

const DRAFT_KEY = 'new:d1';

test('the draft title store trims, drops an empty or default title, and hands a title over once', () => {
  setDraftTitle(DRAFT_KEY, '  Release plan  ');
  assert.equal(draftTitle(DRAFT_KEY), 'Release plan');
  setDraftTitle(DRAFT_KEY, '   ');
  assert.equal(draftTitle(DRAFT_KEY), '', 'an emptied title drops it');
  setDraftTitle(DRAFT_KEY, 'Release plan');
  setDraftTitle(DRAFT_KEY, 'New task');
  assert.equal(draftTitle(DRAFT_KEY), '', 'the default label is no title of its own');
  setDraftTitle(DRAFT_KEY, '[Image #1]');
  assert.equal(draftTitle(DRAFT_KEY), '', 'attachment-only placeholders normalize to empty and are not stored');

  setDraftTitle(DRAFT_KEY, 'Release plan');
  assert.equal(takeDraftTitle(DRAFT_KEY), 'Release plan');
  assert.equal(takeDraftTitle(DRAFT_KEY), '', 'a taken title is gone: the next draft starts as New task');

  setDraftTitle('new:a', 'A');
  setDraftTitle('new:b', 'B');
  retainDraftTitles((key) => key === 'new:a');
  assert.equal(draftTitle('new:a'), 'A');
  assert.equal(draftTitle('new:b'), '', 'a closed draft takes its title with it');
  retainDraftTitles(() => false);
});

// The phone's pill as the app wires it: the draft tab reads its title from the
// store and its rename writes there (use-app-pane-chrome).
function PhonePill({ tab, selects }) {
  const titles = useDraftTitles();
  const tabRename = useTabRename(undefined, setDraftTitle);
  const shown = tab.selection.kind === 'new' ? { ...tab, title: titles.get(tab.key) || 'New task' } : tab;
  return workspaceMobileTabPill({
    tabs: [shown],
    activeKey: shown.key,
    activeBusy: false,
    workingSessionIds: new Set(),
    pendingNewTask: false,
    onSelectTab: (selected) => selects.push(selected.key),
    tabRename,
  });
}

async function mountPill(t, tab) {
  const host = document.createElement('div');
  document.body.append(host);
  const root = createRoot(host);
  const selects = [];
  await act(async () => root.render(React.createElement(PhonePill, { tab, selects })));
  t.after(async () => {
    await act(async () => root.unmount());
    host.remove();
    retainDraftTitles(() => false);
  });
  return {
    selects,
    pill: () => host.querySelector('button.workspace-tab-compact-current'),
    field: () => host.querySelector('.workspace-tab-compact-title-input'),
  };
}

async function typeAndPress(input, value, key) {
  await act(async () => {
    Object.getOwnPropertyDescriptor(window.HTMLInputElement.prototype, 'value').set.call(input, value);
    input.dispatchEvent(new window.Event('input', { bubbles: true }));
  });
  if (key) await act(async () => input.dispatchEvent(new window.KeyboardEvent('keydown', { key, bubbles: true })));
}

test('phone: tapping a New task pill names the draft in place; clearing it reverts to New task', async (t) => {
  const { pill, field, selects } = await mountPill(t, {
    key: DRAFT_KEY,
    title: 'New task',
    selection: { kind: 'new', draftId: 'd1' },
  });
  assert.equal(pill().textContent, 'New task');
  await act(async () => pill().click());
  assert.ok(field(), 'the pill turns into a field');
  assert.equal(field().value, 'New task');
  assert.equal(document.activeElement, field());
  assert.deepEqual(selects, [], 'the tap names the draft instead of re-selecting it');

  await typeAndPress(field(), '  Release plan ', 'Enter');
  assert.equal(field(), null);
  assert.equal(pill().textContent, 'Release plan', 'the pill shows the draft’s title at once');
  assert.equal(draftTitle(DRAFT_KEY), 'Release plan');

  // Still editable before sending; Escape keeps the title.
  await act(async () => pill().click());
  assert.equal(field().value, 'Release plan');
  await typeAndPress(field(), 'Discarded', 'Escape');
  assert.equal(pill().textContent, 'Release plan');

  await act(async () => pill().click());
  await typeAndPress(field(), '');
  await act(async () => field().blur());
  assert.equal(pill().textContent, 'New task', 'an emptied name reverts to New task');
  assert.equal(draftTitle(DRAFT_KEY), '');
});

test('phone: a session pill keeps its tap as a select and opens no field', async (t) => {
  const { pill, field, selects } = await mountPill(t, {
    key: 'session:s1',
    title: 'Release prep',
    selection: { kind: 'session', id: 's1' },
  });
  await act(async () => pill().click());
  assert.equal(field(), null);
  assert.deepEqual(selects, ['session:s1']);
});
