import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import { installTestDom } from './test-support/test-dom.mjs';

test('a streaming spinner sample reaches the working band without drawing the transcript rows again', async (t) => {
  const { root, document } = installTestDom(t, { rootId: 'root', expose: ['HTMLElement'] });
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
