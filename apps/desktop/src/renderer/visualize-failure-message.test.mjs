import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import { DESKTOP_TOAST_EVENT } from './desktop-toasts.tsx';
import { installTestDom } from './test-support/test-dom.mjs';
import { TurnChangesContext } from './TurnChangesCard.tsx';
import { ToolVisualizeCards } from './transcript-visualize-card.tsx';
import { resetVisualizeCardMemory } from './visualize-card-model.ts';
import { VisualizePane } from './VisualizePane.tsx';
import {
  applyVisualizeEvent,
  onVisualizeRevealRequested,
  resetVisualizePanelMemory,
  resyncVisualizeStates,
} from './visualize-store.ts';
import { setZoomBarVisible } from './zoom-bar-pref.ts';

const h = React.createElement;
const FILE = 'C:\\Users\\me\\AppData\\Local\\Temp\\harness\\index.html';
const MISSING = `TargetNotFoundError: target not found: ${FILE}`;
const OTHER = {
  id: 'v9',
  label: 'Other',
  revision: 0,
  panes: [{ kind: 'image', label: 'o.png', target: 'o.png', url: 'x://o.png' }],
  versions: [
    { n: 1, at: 1 },
    { n: 2, at: 2 },
  ],
};
const HISTORY = [{ id: 'h-x', label: 'x', kind: 'html', versions: 1, at: 1, open: false }];
const putTabs = (sessionId, tabs, active) =>
  act(async () => applyVisualizeEvent({ sessionId, state: { sessionId, tabs, active, history: HISTORY } }));

/** A turn's card with one tile whose tab was closed, so a click opens its file
 *  again through a host that refuses with `failure`, beside the session's
 *  visualize panel showing another tab. */
async function mountClosedTile(t, sessionId, failure) {
  resetVisualizeCardMemory();
  resyncVisualizeStates([]);
  resetVisualizePanelMemory();
  const { dom, document, root } = installTestDom(t, {
    expose: ['navigator', 'Element', 'HTMLElement', 'Node', 'Event', 'MouseEvent', 'KeyboardEvent', 'CustomEvent'],
    rootId: 'root',
  });
  dom.window.HTMLElement.prototype.scrollIntoView = () => {};
  const reveals = [];
  t.after(onVisualizeRevealRequested((revealed) => reveals.push(revealed)));
  const refused = [];
  dom.window.mixdogDesktop = {
    visualizeCommand: () => {
      const answer = Promise.reject(new Error(`Error invoking remote method 'mixdog:visualize-command': ${failure}`));
      refused.push(answer);
      return answer;
    },
  };
  t.after(() => {
    resyncVisualizeStates([]);
    resetVisualizePanelMemory();
  });
  const items = [
    {
      id: 'o1',
      kind: 'tool',
      name: 'visualize',
      args: { action: 'open', input: { targets: [FILE], label: 'Mockup' } },
      result: `Showing ${FILE} (html) in the side panel as tab v4.`,
      status: 'done',
      startedAt: 10,
      completedAt: 11,
    },
  ];
  await act(async () => {
    root.render([
      h(
        TurnChangesContext.Provider,
        {
          key: 'chat',
          value: { sessionId, busy: false, turnRunning: false, onOpenSessionDiff() {}, onOpenFile() {} },
        },
        h(ToolVisualizeCards, { items, sessionId })
      ),
      h(VisualizePane, { key: 'panel', sessionId, active: true, onClose() {} }),
    ]);
  });
  await putTabs(sessionId, [OTHER], OTHER.id);
  const card = document.querySelector('.transcript-visualize-turn');
  assert.ok(card, 'the card is drawn');
  const panelLine = () => document.querySelector('.visualize-pane .visualize-empty');
  return { window: dom.window, document, card, refused, reveals, panelLine };
}

/** Clicks `button` and lets the host's refusal be handled; returns the toasts it raised. */
async function clickRefused(view, button) {
  const toasts = [];
  const onToast = (event) => toasts.push(event.detail);
  view.window.addEventListener(DESKTOP_TOAST_EVENT, onToast);
  const asked = view.refused.length;
  try {
    await act(async () => {
      button.click();
      assert.equal(view.refused.length, asked + 1, 'the click asked the host');
      await view.refused.at(-1).catch(() => {});
      // What follows the refusal is promise callbacks only: one task later they have all run.
      await new Promise((resolve) => setTimeout(resolve, 0));
    });
  } finally {
    view.window.removeEventListener(DESKTOP_TOAST_EVENT, onToast);
  }
  return toasts;
}

test('a tile whose file is gone brings the panel forward saying so in its body, with no toast and the card as it was', async (t) => {
  const view = await mountClosedTile(t, 'fail-missing', MISSING);
  const before = view.card.textContent;
  const tile = view.card.querySelector('.transcript-visualize-tile');
  assert.equal(view.panelLine(), null, 'the panel shows its tab');
  for (const attempt of [1, 2]) {
    const toasts = await clickRefused(view, tile);
    assert.equal(view.card.textContent, before, `click ${attempt} changed the card`);
    assert.deepEqual(toasts, [], `click ${attempt} raised a toast`);
    assert.equal(view.reveals.filter((id) => id === 'fail-missing').length, attempt, 'the panel comes forward');
    assert.equal(view.panelLine()?.textContent, 'File not found.');
    assert.equal(view.panelLine().title, FILE, 'the tooltip names the file');
  }
  // Picking a tab shows it again.
  await act(async () => view.document.querySelector(`.visualize-pane [title^="${OTHER.label}"]`).click());
  assert.equal(view.panelLine(), null);
});

test('"Show all" that fails names what could not open, with its own reason behind it, and leaves the card as it was', async (t) => {
  const view = await mountClosedTile(t, 'fail-busy', 'Error: panel is busy');
  const before = view.card.textContent;
  const toasts = await clickRefused(view, view.card.querySelector('.transcript-visualize-all'));
  assert.equal(view.card.textContent, before, 'the click changed the card');
  assert.deepEqual(
    toasts.map(({ scope, text, details }) => ({ scope, text, details })),
    [{ scope: 'visualize', text: "Couldn't open Mockup.", details: 'panel is busy' }]
  );
  assert.equal(view.panelLine(), null, 'the panel keeps showing its tab');
});

test('the line ends once another tab comes forward: that tab closing again does not bring it back', async (t) => {
  const view = await mountClosedTile(t, 'fail-later', MISSING);
  await clickRefused(view, view.card.querySelector('.transcript-visualize-tile'));
  assert.equal(view.panelLine()?.textContent, 'File not found.');
  const opened = { ...OTHER, id: 'v10', label: 'Opened', versions: undefined };
  await putTabs('fail-later', [OTHER, opened], opened.id);
  assert.equal(view.panelLine(), null, 'the new tab shows');
  // Closing it, the host brings the earlier tab forward again.
  await putTabs('fail-later', [OTHER], OTHER.id);
  assert.equal(view.panelLine(), null, 'the earlier tab shows, not the line');
});

test('while the line stands in for a tab, the panel offers none of that tab’s actions or chrome', async (t) => {
  setZoomBarVisible(true);
  const view = await mountClosedTile(t, 'fail-chrome', MISSING);
  /** Whether the header's ⋯ offers Versions (the menu opened and closed again). */
  const versionsOffered = async () => {
    const more = view.document.querySelector('.visualize-pane .session-diff-header .dock-header-more');
    if (!more) return false;
    await act(async () => more.click());
    const offered = [...view.document.querySelectorAll('.dock-header-menu button')].some((item) =>
      item.textContent.startsWith('Versions')
    );
    await act(async () => more.click());
    return offered;
  };
  const zoomIn = () => view.document.querySelector('.visualize-pane [aria-label="Zoom in"]');
  assert.ok(await versionsOffered(), 'the tab’s versions are offered while it shows');
  assert.ok(zoomIn(), 'its zoom pill too');
  await clickRefused(view, view.card.querySelector('.transcript-visualize-tile'));
  assert.equal(view.panelLine()?.textContent, 'File not found.');
  assert.equal(await versionsOffered(), false, 'no versions of a tab the user cannot see');
  assert.equal(zoomIn(), null, 'no zoom pill over the line');
  await act(async () => view.document.querySelector(`.visualize-pane [title^="${OTHER.label}"]`).click());
  assert.ok(await versionsOffered(), 'picking the tab brings its actions back');
});
