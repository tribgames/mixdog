// Rows a compaction took out of the model context stay above the compaction
// divider as ordinary rows and offer no action that would act on model state.
import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import { createRoot } from 'react-dom/client';
import { JSDOM } from 'jsdom';
import { projectSettledTranscriptRows } from './transcript-rows.ts';

function project(items) {
  let turn = '';
  const turnKeys = items.map((item) => {
    if (item.kind === 'user') turn = `turn:${item.id}`;
    return turn;
  });
  return projectSettledTranscriptRows({ sessionKey: 's', items, turnKeys, failedTurns: new Set() }).rows;
}

test('compaction archiving older turns keeps their changed-files card mounted and disables Undo/Reapply in place', async () => {
  const live = [
    { kind: 'user', id: 'u1', text: 'first prompt', checkpointId: 'cp-1' },
    { kind: 'tool', id: 't1', name: 'edit', args: { file_path: 'a.ts' }, result: 'ok', completedAt: 1 },
    { kind: 'assistant', id: 'a1', text: 'done' },
    { kind: 'turndone', id: 'd1', status: 'complete', checkpointId: 'cp-1' },
  ];
  const afterCompaction = [
    ...live.map((item) => ({ ...item, archived: true })),
    { kind: 'statusdone', id: 'div-1', status: 'compacted', label: 'Conversation compacted' },
  ];
  const cardsBefore = project(live).filter((row) => row.turnChanges);
  const cardsAfter = project(afterCompaction).filter((row) => row.turnChanges);
  assert.equal(cardsBefore.length, 1);
  assert.equal(cardsAfter.length, 1, 'compaction does not unmount older turnChanges cards');
  assert.equal(cardsAfter[0].turnChanges.checkpointId, 'cp-1');
  assert.equal(cardsAfter[0].turnChanges.archived, true);

  const { TurnChangesCard, TurnChangesContext } = await import('./TurnChangesCard.tsx');
  const { resetTurnChangesCache } = await import('./turn-changes-model.ts');
  const dom = new JSDOM("<div id='root'></div>", { url: 'http://localhost/', pretendToBeVisual: true });
  const keys = ['window', 'document', 'IS_REACT_ACT_ENVIRONMENT', 'ResizeObserver', 'HTMLElement', 'Element'];
  const previous = new Map(keys.map((key) => [key, Object.getOwnPropertyDescriptor(globalThis, key)]));
  const mutations = [];
  dom.window.mixdogDesktop = {
    invokeCapability: async (request) => {
      if (request?.capability === 'getTurnChanges') {
        return {
          value: {
            status: 'ready',
            checkpointId: 'cp-1',
            revision: 1,
            root: '/repo',
            files: [{ path: 'a.ts', status: 'M', additions: 2, deletions: 1, state: 'applied', revertable: true }],
            canUndo: true,
            canReapply: false,
          },
        };
      }
      mutations.push(request?.capability);
      return { value: null };
    },
  };
  for (const [key, value] of [
    ['window', dom.window],
    ['document', dom.window.document],
    [
      'ResizeObserver',
      class {
        observe() {}
        unobserve() {}
        disconnect() {}
      },
    ],
    ['HTMLElement', dom.window.HTMLElement],
    ['Element', dom.window.Element],
  ]) {
    Object.defineProperty(globalThis, key, { configurable: true, writable: true, value });
  }
  globalThis.IS_REACT_ACT_ENVIRONMENT = true;
  resetTurnChangesCache();
  const root = createRoot(dom.window.document.getElementById('root'));
  const renderCard = async (turnChanges) => {
    await act(async () => {
      root.render(
        React.createElement(
          TurnChangesContext.Provider,
          { value: { sessionId: 's-comp', busy: false, turnRunning: false } },
          React.createElement(TurnChangesCard, { turnChanges })
        )
      );
    });
    await act(async () => new Promise((resolve) => setTimeout(resolve, 20)));
  };
  try {
    await renderCard(cardsBefore[0].turnChanges);
    const beforeCard = dom.window.document.querySelector('.turn-changes-card');
    assert.ok(beforeCard, 'card mounts before compaction');
    assert.equal(beforeCard.querySelector('.turn-changes-action').disabled, false);

    await renderCard(cardsAfter[0].turnChanges);
    const afterCard = dom.window.document.querySelector('.turn-changes-card');
    assert.equal(afterCard, beforeCard, 'card stays mounted across compaction');
    assert.equal(afterCard.querySelector('.turn-changes-action').disabled, true, 'Undo is disabled when archived');
    assert.equal(
      afterCard.querySelector('.turn-review-revert').disabled,
      true,
      'Per-file revert is disabled when archived'
    );
    assert.deepEqual(mutations, []);
  } finally {
    await act(async () => root.unmount());
    resetTurnChangesCache();
    dom.window.close();
    for (const [key, descriptor] of previous) {
      if (descriptor) Object.defineProperty(globalThis, key, descriptor);
      else delete globalThis[key];
    }
  }
});
