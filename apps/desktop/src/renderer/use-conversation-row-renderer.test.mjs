import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import { installTestDom } from './test-support/test-dom.mjs';

test('a streaming spinner sample reaches the working band without drawing the transcript rows again', async (t) => {
  const { root, document } = installTestDom(t, { rootId: 'root', expose: ['HTMLElement', 'MutationObserver'] });
  const { useConversationRowRenderer } = await import('./use-conversation-row-renderer.ts');
  const { defaultSessionLaneStore: store } = await import('./session-lane-store.ts');
  const sessionId = 'row-renderer-live-spinner';
  store.setShownSessionIds([sessionId]);
  t.after(() => store.setShownSessionIds([]));
  // Past the 2 s before the row names its output.
  const startedAt = Date.now() - 3_000;
  const publish = (outputTokens) =>
    act(async () => {
      store.apply({
        sessionId,
        frameSource: 'live',
        snapshot: {
          sessionId,
          busy: true,
          items: [],
          spinner: { active: true, mode: 'responding', startedAt, outputTokens },
        },
      });
      await new Promise((resolve) => setTimeout(resolve, 40));
    });
  await publish(10);
  const snapshot = store.get(sessionId);
  const thinkingRow = { _tag: 'Thinking', key: 'thinking', turnKey: 'turn:u1' };
  const renderers = [];
  function Harness() {
    const { renderTranscriptRow } = useConversationRowRenderer({
      snapshot,
      disclosureScope: sessionId,
      readOnly: false,
      transitioning: false,
      renderAssistantRow: () => null,
      onOpenSettings() {},
      settledItems: [],
      settledTurnKeys: [],
      optimisticActivityStartedAt: 0,
      submit: async () => true,
      questionCard: null,
    });
    renderers.push(renderTranscriptRow);
    return renderTranscriptRow(thinkingRow, 0, [thinkingRow]);
  }
  await act(async () => root.render(React.createElement(Harness)));
  const tokens = () => document.querySelector('.live-activity-tokens')?.textContent ?? '';
  assert.match(tokens(), /10 tokens/);
  await publish(42);
  // A higher count is reached in four 100 ms steps.
  await act(async () => new Promise((resolve) => setTimeout(resolve, 500)));
  assert.match(tokens(), /42 tokens/, 'the band follows the sample');
  assert.equal(renderers.length, 1, 'the rows are not drawn again');
});

test('a call that asks to connect an account leaves one card, under its text, whether the line over that is open', async (t) => {
  const { root, document } = installTestDom(t, { rootId: 'root', expose: ['HTMLElement', 'Event', 'CustomEvent'] });
  window.matchMedia = () => ({ matches: false, addEventListener() {}, removeEventListener() {} });
  window.mixdogDesktop = { invokeCapability: async () => ({ value: { servers: [] } }), perfLog() {} };
  const { useConversationRowRenderer } = await import('./use-conversation-row-renderer.ts');
  const { projectSettledTranscriptRows } = await import('./transcript-rows.ts');
  const { transcriptTurnKeys } = await import('./renderer-logic.mjs');
  const { createTurnFolder } = await import('./turn-fold.ts');
  const args = { action: 'connect_connector', connector: 'gmail' };
  const items = [
    { kind: 'user', id: 'u', text: 'Connect my mail', at: 1 },
    { kind: 'assistant', id: 'a', text: 'Connect it here.', at: 2 },
    { kind: 'tool', id: 'c', name: 'setup', args, result: 'ok', startedAt: 3, completedAt: 4 },
    { kind: 'turndone', id: 'd', status: 'completed', elapsedMs: 5, at: 5 },
  ];
  const turnKeys = transcriptTurnKeys(items);
  const whole = projectSettledTranscriptRows({ sessionKey: 's', items, turnKeys, failedTurns: new Set() });
  const fold = (chosen) => createTurnFolder()(whole.rows, { folds: true, each: 'collapsed', chosen, waits: false });
  const shut = fold(new Map());
  const line = shut.find((row) => row._tag === 'TurnWork');
  function Rows({ rows }) {
    const { renderTranscriptRow } = useConversationRowRenderer({
      snapshot: { sessionId: 's', busy: false },
      disclosureScope: 's',
      readOnly: false,
      transitioning: false,
      renderAssistantRow: () => null,
      onOpenSettings() {},
      settledItems: items,
      settledTurnKeys: turnKeys,
      optimisticActivityStartedAt: 0,
      submit: async () => true,
      questionCard: null,
    });
    return rows.map((row, index) =>
      React.createElement('div', { key: row.key, 'data-row': row.key }, renderTranscriptRow(row, index, rows))
    );
  }
  const text = whole.rows.find((row) => row._tag === 'AssistantPart').key;
  const cards = async (rows) => {
    await act(async () => root.render(React.createElement(Rows, { rows })));
    return [...document.querySelectorAll('[data-connector-card]')].map((card) => {
      const row = card.closest('[data-row]').dataset.row;
      return { row, under: rows.findIndex(({ key }) => key === row) > rows.findIndex(({ key }) => key === text) };
    });
  };
  const closed = await cards(shut);
  assert.deepEqual([closed.length, closed[0]?.under], [1, true]);
  const open = fold(new Map(line.rows.map(({ key }) => [key, true])));
  assert.ok(open.length > shut.length);
  assert.deepEqual(await cards(open), closed);
});
