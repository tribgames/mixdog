// Rows a compaction took out of the model context stay above the compaction
// divider as ordinary rows and offer no action that would act on model state.
import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import { createRoot } from 'react-dom/client';
import { renderToStaticMarkup } from 'react-dom/server';
import { JSDOM } from 'jsdom';
import { projectSettledTranscriptRows, transcriptRowArchived } from './transcript-rows.ts';
import { completionTone } from './transcript-primitives.tsx';
import { CompletionStatus } from './transcript-status.tsx';

const ITEMS = [
  { kind: 'user', id: 'arch1_0_1', text: 'old prompt', checkpointId: 'cp-old', archived: true },
  { kind: 'tool', id: 'arch1_1_1', name: 'apply_patch', args: {}, result: 'ok', archived: true },
  { kind: 'assistant', id: 'arch1_1_2', text: 'old reply', archived: true },
  { kind: 'turndone', id: 'arch1_1_3', status: 'complete', checkpointId: 'cp-old', archived: true },
  { kind: 'statusdone', id: 'arch1_divider', status: 'compacted', label: 'Conversation compacted' },
  { kind: 'user', id: 'u2', text: 'new prompt', checkpointId: 'cp-new' },
  { kind: 'assistant', id: 'a2', text: 'new reply' },
  { kind: 'turndone', id: 'd2', status: 'complete', checkpointId: 'cp-new' },
];

function project(items) {
  let turn = '';
  const turnKeys = items.map((item) => {
    if (item.kind === 'user') turn = `turn:${item.id}`;
    return turn;
  });
  return projectSettledTranscriptRows({ sessionKey: 's', items, turnKeys, failedTurns: new Set() }).rows;
}

test('archived rows are marked, the divider and live rows are not, and archived turns keep their changes card read-only', () => {
  const rows = project(ITEMS).filter((row) => row._tag !== 'TurnGap');
  assert.deepEqual(
    rows.map((row) => [row.key, transcriptRowArchived(row)]),
    [
      ['s:arch1_0_1', true],
      ['s:arch1_1_1:tool-activity', true],
      ['s:arch1_1_2', true],
      ['s:arch1_divider', false],
      ['s:u2', false],
      ['s:a2', false],
    ]
  );
  // Archived turns keep their turnChanges ref (marked archived so Undo/Reapply are disabled in place).
  assert.deepEqual(
    rows
      .filter((row) => row.turnChanges)
      .map((row) => [row.turnChanges.checkpointId, Boolean(row.turnChanges.archived)]),
    [
      ['cp-old', true],
      ['cp-new', false],
    ]
  );
});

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

test('the compaction boundary renders as the compaction divider', () => {
  for (const label of ['Conversation compacted', 'Auto-clear complete']) {
    const item = { kind: 'statusdone', id: 'd', status: 'compacted', label };
    assert.equal(completionTone(item), 'compaction');
    const markup = renderToStaticMarkup(React.createElement(CompletionStatus, { item }));
    assert.match(markup, /class="compaction-divider"/);
  }
});

test('the timeline renders archived rows like live rows, with no dimming marker or tooltip', async () => {
  const dom = new JSDOM("<div id='viewport'></div>", { url: 'http://localhost/', pretendToBeVisual: true });
  const keys = ['window', 'document', 'IS_REACT_ACT_ENVIRONMENT', 'ResizeObserver', 'HTMLElement', 'Element'];
  const previous = new Map(keys.map((key) => [key, Object.getOwnPropertyDescriptor(globalThis, key)]));
  class FakeResizeObserver {
    observe() {}
    unobserve() {}
    disconnect() {}
  }
  const viewport = dom.window.document.getElementById('viewport');
  for (const [name, value] of [
    ['clientHeight', 800],
    ['offsetHeight', 800],
    ['offsetWidth', 600],
    ['scrollHeight', 800],
  ]) {
    Object.defineProperty(viewport, name, { configurable: true, get: () => value });
  }
  dom.window.HTMLElement.prototype.getBoundingClientRect = function getBoundingClientRect() {
    const height = this === viewport ? 800 : 40;
    return { top: 0, bottom: height, height, left: 0, right: 600, width: 600, x: 0, y: 0 };
  };
  for (const [key, value] of [
    ['window', dom.window],
    ['document', dom.window.document],
    ['ResizeObserver', FakeResizeObserver],
    ['HTMLElement', dom.window.HTMLElement],
    ['Element', dom.window.Element],
  ]) {
    Object.defineProperty(globalThis, key, { configurable: true, writable: true, value });
  }
  globalThis.IS_REACT_ACT_ENVIRONMENT = true;
  const root = createRoot(viewport);
  try {
    const { TranscriptList } = await import('./TranscriptList.tsx');
    await act(async () => {
      root.render(
        React.createElement(TranscriptList, {
          sessionKey: 's',
          rows: project(ITEMS),
          viewport: { current: viewport },
          content: { current: null },
          shouldAnchorBottom: false,
          scrollToEndRef: { current: () => {} },
          renderRow: (row) => React.createElement('div', null, row.key),
          markProgrammaticScroll: () => {},
          hasScrollGesture: () => false,
          onSelectionAutoScroll: () => {},
        })
      );
    });
    const rendered = [...viewport.querySelectorAll('.transcript-virtual-row-content')];
    assert.ok(rendered.length >= 6);
    assert.ok(
      rendered.some((row) => row.textContent === 's:arch1_0_1'),
      'archived rows still render'
    );
    for (const row of rendered) {
      assert.equal(row.dataset.archived, undefined);
      assert.equal(row.getAttribute('title'), null);
    }
  } finally {
    await act(async () => root.unmount());
    dom.window.close();
    for (const [key, descriptor] of previous) {
      if (descriptor) Object.defineProperty(globalThis, key, descriptor);
      else delete globalThis[key];
    }
  }
});
