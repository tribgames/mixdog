// How a failed turn reads in the transcript: the latest one is a notice with
// its remedy, an older one a quiet line, and a stop the composer card owns
// only marks where the turn stopped.
import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import { installTestDom } from './test-support/test-dom.mjs';
import { projectSettledTranscriptRows } from './transcript-rows.ts';
import { transcriptRowNode } from './conversation-support.tsx';
import { OPEN_MODEL_PICKER_EVENT } from './model-picker-event.ts';

const RESET = new Date(2031, 0, 1, 14, 30).getTime();
const FAILURES = {
  overloaded: { errorDetails: 'API 529 overloaded_error: Overloaded', errorKind: { kind: 'overloaded', status: 529 } },
  auth: { errorDetails: 'API 401: invalid x-api-key', errorKind: { kind: 'auth', status: 401 } },
  quota: {
    errorDetails: 'API 429: usage limit reached',
    errorKind: { kind: 'quota_exhausted', status: 429, resetAt: RESET },
    quota: { provider: 'openai', model: 'gpt', resetAt: RESET },
  },
  debug: { errorDetails: 'Io(Os { code: 5, kind: PermissionDenied, message: "Access is denied." })' },
};

// Several failures: each after the first is a turn a hidden prompt opened (a wake kickoff), so no row stands between them.
async function renderFailure(t, failure, { later = false } = {}) {
  const failures = Array.isArray(failure) ? failure : [failure];
  const items = [
    { kind: 'user', id: 'u1', text: 'first' },
    ...failures.map((entry, index) => ({ kind: 'turndone', id: `d${index + 1}`, status: 'failed', ...entry })),
  ];
  if (later) {
    items.push(
      { kind: 'user', id: 'u2', text: 'second' },
      { kind: 'assistant', id: 'a2', text: 'ok' },
      { kind: 'turndone', id: 'dl', status: 'complete' }
    );
  }
  let turn = '';
  const turnKeys = items.map((item) => {
    if (item.kind === 'user') turn = `turn:${item.id}`;
    else if (item.kind === 'turndone' && item.id !== 'd1' && item.status === 'failed') turn = `turn:wake-${item.id}`;
    return turn;
  });
  const rows = projectSettledTranscriptRows({
    sessionKey: 's',
    items,
    turnKeys,
    failedTurns: new Set(['turn:u1', ...failures.slice(1).map((_, index) => `turn:wake-d${index + 2}`)]),
  }).rows;
  const retried = [];
  const node = transcriptRowNode(
    rows.find((row) => row._tag === 'Error'),
    {
      disclosureScope: 's',
      optimisticActivityStartedAt: 0,
      readOnly: false,
      renderAssistantRow: () => null,
      retryDisabled: false,
      settledItems: items,
      settledTurnKeys: turnKeys,
      snapshot: { sessionId: 's' },
      onRetryTurn: (key) => retried.push(key),
      onOpenSettings() {},
    }
  );
  const { root } = installTestDom(t, {
    rootId: 'root',
    expose: ['navigator', 'HTMLElement', 'MutationObserver', 'CustomEvent'],
  });
  await act(async () => root.render(React.createElement(React.Fragment, null, node)));
  const notice = document.querySelector('.transcript-error-notice');
  const button = (label) => [...notice.querySelectorAll('button')].find((entry) => entry.textContent === label);
  const expand = async () => {
    const expander = button('Show details');
    assert.ok(expander, 'the notice offers its details');
    assert.equal(notice.querySelector('.error-notice-details'), null, 'nothing beyond the headline before expanding');
    await act(async () => expander.click());
    return notice.querySelector('.error-notice-details').textContent;
  };
  return { notice, button, expand, retried };
}

test('the latest overload is muted, heads alone and offers Retry with Switch model beside it', async (t) => {
  const { notice, button, expand, retried } = await renderFailure(t, FAILURES.overloaded);
  assert.equal(notice.dataset.severity, 'transient');
  assert.equal(notice.querySelector('.error-notice-copy').textContent, 'The provider is busy right now.');
  assert.doesNotMatch(notice.textContent, /overloaded_error/);
  const requests = [];
  const claim = (event) => {
    event.preventDefault();
    requests.push(event.type);
  };
  window.addEventListener(OPEN_MODEL_PICKER_EVENT, claim);
  await act(async () => button('Switch model').click());
  assert.deepEqual(requests, [OPEN_MODEL_PICKER_EVENT]);
  await act(async () => button('Retry').click());
  assert.deepEqual(retried, ['turn:u1']);
  assert.match(await expand(), /Try again in a moment, or switch to another model\./);
  assert.deepEqual(rawDetails(notice), ['API 529 overloaded_error: Overloaded'], 'the provider sentence is detail');
});
const rawDetails = (notice) => [...notice.querySelectorAll('.error-notice-details pre')].map((pre) => pre.textContent);
