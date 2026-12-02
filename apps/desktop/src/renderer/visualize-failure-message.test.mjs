import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import { DESKTOP_TOAST_EVENT } from './desktop-toasts.tsx';
import { installTestDom } from './test-support/test-dom.mjs';
import { TurnChangesContext } from './TurnChangesCard.tsx';
import { ToolVisualizeCards } from './transcript-visualize-card.tsx';
import { resetVisualizeCardMemory } from './visualize-card-model.ts';
import { applyVisualizeEvent, resetVisualizePanelMemory, resyncVisualizeStates } from './visualize-store.ts';

const h = React.createElement;
const FILE = 'C:\\Users\\me\\AppData\\Local\\Temp\\harness\\index.html';

/** A turn's card with one tile whose tab was closed, so a click opens its file
 *  again through a host that refuses with `failure`. */
async function mountClosedTile(t, sessionId, failure) {
  resetVisualizeCardMemory();
  resyncVisualizeStates([]);
  resetVisualizePanelMemory();
  const { dom, document, root } = installTestDom(t, {
    expose: ['HTMLElement', 'Node', 'Event', 'MouseEvent', 'CustomEvent'],
    rootId: 'root',
  });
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
    root.render(
      h(
        TurnChangesContext.Provider,
        { value: { sessionId, busy: false, turnRunning: false, onOpenSessionDiff() {}, onOpenFile() {} } },
        h(ToolVisualizeCards, { items, sessionId })
      )
    );
  });
  await act(async () =>
    applyVisualizeEvent({
      sessionId,
      state: {
        sessionId,
        tabs: [],
        active: null,
        history: [{ id: 'h-x', label: 'x', kind: 'html', versions: 1, at: 1, open: false }],
      },
    })
  );
  const card = document.querySelector('.transcript-visualize-turn');
  assert.ok(card, 'the card is drawn');
  return { window: dom.window, card, refused };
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

test('a tile whose file is gone reports it in the side panel, in the UI language, and the card stays as it was', async (t) => {
  const view = await mountClosedTile(t, 'fail-missing', `TargetNotFoundError: target not found: ${FILE}`);
  const before = view.card.textContent;
  const tile = view.card.querySelector('.transcript-visualize-tile');
  for (const attempt of [1, 2]) {
    const toasts = await clickRefused(view, tile);
    assert.equal(view.card.textContent, before, `click ${attempt} changed the card`);
    assert.deepEqual(
      toasts.map(({ scope, tone, text }) => ({ scope, tone, text })),
      [{ scope: 'visualize', tone: 'error', text: `File not found (it may have been deleted or moved): ${FILE}` }]
    );
  }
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
});
