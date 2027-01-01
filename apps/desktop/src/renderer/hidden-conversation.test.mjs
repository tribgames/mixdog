import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import { HideableConversation } from './hidden-conversation.tsx';
import { defaultSessionLaneStore, useSessionLane } from './session-lane-store.ts';
import { installTestDom } from './test-support/test-dom.mjs';

test('a hidden conversation draws nothing of what streams, draws a turn that ends once, and stands current when shown', async (t) => {
  const { root } = installTestDom(t, { rootId: 'root', globals: { React } });
  t.after(() => defaultSessionLaneStore.clear());
  const sessionId = 'hidden-stream';
  const draws = { hidden: 0, shown: 0 };
  const text = {};
  function Reader({ name }) {
    draws[name] += 1;
    text[name] = useSessionLane(sessionId)?.streamingTail?.text;
    return null;
  }
  const show = (hidden) =>
    act(async () =>
      root.render(
        ['hidden', 'shown'].map((name) =>
          React.createElement(
            HideableConversation,
            { key: name, hidden: name === 'hidden' && hidden, selectionKey: name, sessionId },
            React.createElement(Reader, { name })
          )
        )
      )
    );
  const stream = (said, busy = true, fields = {}) =>
    act(async () => {
      defaultSessionLaneStore.apply({
        sessionId,
        frameSource: 'live',
        snapshot: {
          sessionId,
          busy,
          turnId: 'turn',
          items: [],
          ...fields,
          streamingTail: busy ? { kind: 'assistant', id: 'tail', text: said, streaming: true } : null,
        },
      });
      await new Promise((resolve) => setTimeout(resolve, 40));
    });
  await stream('one');
  await show(false);
  await show(true);
  Object.assign(draws, { hidden: 0, shown: 0 });
  for (const said of ['two', 'three', 'four']) await stream(said);
  assert.ok(draws.shown >= 3, 'the frames do arrive');
  assert.equal(draws.hidden, 0);
  await show(false);
  assert.equal(text.hidden, 'four');
  await show(true);
  await stream('five', true, { toolApproval: { id: 'ask' } });
  draws.hidden = 0;
  await stream('six', true, { toolApprovalResult: { id: 'ask' } });
  assert.equal(draws.hidden, 1, 'a request answered elsewhere within the turn');
  const relayed = (...handoffQuestions) => ({ toolApprovalResult: { id: 'ask' }, handoffQuestions });
  await stream('seven', true, relayed({ id: 'first' }, { id: 'second' }));
  assert.equal(draws.hidden, 2, 'questions relayed from another session');
  await stream('eight', true, relayed({ id: 'first' }, { id: 'second', record: 'Red' }));
  assert.equal(draws.hidden, 3, 'one of them answered elsewhere');
  draws.hidden = 0;
  await stream('', false, { toolApprovalResult: { id: 'ask' } });
  assert.equal(draws.hidden, 1);
  assert.equal(text.hidden, undefined);
});
