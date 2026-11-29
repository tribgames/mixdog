// How a failed turn reads in the transcript: the latest one is a notice with
// its remedy, an older one a quiet line, and a stop the composer card owns
// only marks where the turn stopped.
import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import { installTestDom } from './test-support/test-dom.mjs';
import { projectSettledTranscriptRows } from './transcript-rows.ts';
import { transcriptRowNode } from './conversation-support.tsx';
import { DesktopToastRegion, showErrorToast } from './desktop-toasts.tsx';
import { OPEN_MODEL_PICKER_EVENT } from './model-picker-event.ts';
import { quotaResetLabel } from './quota-continue.ts';
import { resetSidebarReferenceCache, updateSidebarReference } from './sidebar-reference-cache.ts';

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

async function renderFailure(t, failure, { later = false } = {}) {
  const items = [
    { kind: 'user', id: 'u1', text: 'first' },
    { kind: 'turndone', id: 'd1', status: 'failed', ...failure },
  ];
  if (later) {
    items.push(
      { kind: 'user', id: 'u2', text: 'second' },
      { kind: 'assistant', id: 'a2', text: 'ok' },
      { kind: 'turndone', id: 'd2', status: 'complete' }
    );
  }
  let turn = '';
  const turnKeys = items.map((item) => {
    if (item.kind === 'user') turn = `turn:${item.id}`;
    return turn;
  });
  const rows = projectSettledTranscriptRows({
    sessionKey: 's',
    items,
    turnKeys,
    failedTurns: new Set(['turn:u1']),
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
  return { notice, button, retried };
}

test('an older failure is one muted past-tense line with its notice behind Show details and no retry', async (t) => {
  const { notice, button } = await renderFailure(t, FAILURES.overloaded, { later: true });
  // The same expander label as the full notice's.
  assert.equal(notice.textContent, 'Turn failedShow details');
  assert.equal(notice.dataset.severity, undefined, 'an older failure carries no red or muted severity of its own');
  assert.equal(button('Retry'), undefined);
  await act(async () => button('Show details').click());
  assert.match(notice.textContent, /The provider is busy right now\./);
});

test('the latest overload is muted and offers Retry with Switch model beside it', async (t) => {
  const { notice, button, retried } = await renderFailure(t, FAILURES.overloaded);
  assert.equal(notice.dataset.severity, 'transient');
  assert.equal(button('Show details'), undefined, 'the busy headline says all the body does');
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
});

test('a provider failure names the provider the turn ran on, keeping its severity and next step', async (t) => {
  const named = {
    ...FAILURES.overloaded,
    errorKind: { ...FAILURES.overloaded.errorKind, providerName: 'Team proxy' },
  };
  const { notice } = await renderFailure(t, named);
  assert.match(notice.textContent, /^Team proxy is busy right now\./);
  assert.ok(notice.querySelector('.error-notice-recovery'), 'the next step stays under the named headline');
  assert.equal(notice.dataset.severity, 'transient');
});

test('a failure the user must act on is marked red', async (t) => {
  const { notice } = await renderFailure(t, FAILURES.auth);
  assert.equal(notice.dataset.severity, 'action');
});

test('a usage-limit stop the composer card explains is only a marker with its reset time', async (t) => {
  const { notice } = await renderFailure(t, FAILURES.quota);
  assert.equal(notice.textContent, `Usage limit reached · resets at ${quotaResetLabel(RESET)}`);
  assert.equal(notice.querySelectorAll('button').length, 0, 'no Retry and no details: the card owns the remedy');
});

test('an unknown failure never heads with its raw text', async (t) => {
  const { notice, button } = await renderFailure(t, FAILURES.debug);
  assert.doesNotMatch(notice.textContent, /PermissionDenied/);
  assert.match(notice.textContent, /^Something went wrong\.Try again\./);
  await act(async () => button('Show details').click());
  assert.match(notice.querySelector('pre').textContent, /PermissionDenied/);
});

test('the fallbacks a failed turn skipped read as one muted line naming them, reasons in its tooltip', async (t) => {
  const skippedFallbacks = [
    { route: 'b', provider: 'custom-1', providerName: 'Team proxy', model: 'm1', reason: 'not signed in' },
    { route: 'c', provider: 'anthropic', providerName: 'Anthropic', model: 'claude', reason: 'usage limit reached' },
  ];
  const { notice } = await renderFailure(t, { ...FAILURES.overloaded, skippedFallbacks });
  const lines = [...notice.querySelectorAll('.error-notice-footnote')];
  assert.equal(lines.length, 1);
  assert.equal(lines[0].textContent, 'Skipped fallback: Team proxy · m1, Anthropic · claude');
  assert.equal(lines[0].title, 'Team proxy · m1 — not signed in\nAnthropic · claude — usage limit reached');
});

test('a sign-in expiry names a custom provider by the name the user gave it, not its generated id', async (t) => {
  const { root } = installTestDom(t, { rootId: 'root', expose: ['navigator', 'HTMLElement', 'MutationObserver'] });
  updateSidebarReference('providerSetup', { api: [{ id: 'custom-f738', name: 'Team proxy' }] });
  t.after(() => resetSidebarReferenceCache());
  let raise = () => {};
  window.mixdogDesktop = {
    subscribeDesktopNotices: (listener) => {
      raise = listener;
      return () => {};
    },
  };
  await act(async () =>
    root.render(React.createElement(DesktopToastRegion, { toasts: [], bridgeError: '', onDismissBridgeError() {} }))
  );
  await act(async () =>
    raise({ key: 'provider-sign-in:custom-f738', code: 'provider-sign-in-expired', params: { name: 'custom-f738' } })
  );
  const toast = document.querySelector('.mx-toast');
  assert.match(toast.textContent, /Your Team proxy sign-in has expired/);
  assert.doesNotMatch(toast.textContent, /custom-f738/);
});

test("an app's own sentence heads its error toast as written", async (t) => {
  const { root } = installTestDom(t, { rootId: 'root', expose: ['navigator', 'HTMLElement', 'MutationObserver'] });
  await act(async () =>
    root.render(React.createElement(DesktopToastRegion, { toasts: [], bridgeError: '', onDismissBridgeError() {} }))
  );
  await act(async () => showErrorToast('Only files this conversation links can be downloaded.'));
  const toast = document.querySelector('.mx-toast');
  assert.match(toast.textContent, /^Only files this conversation links can be downloaded\./);
  assert.doesNotMatch(toast.textContent, /Something went wrong/);
});

test('an error toast heads with its fixed line, keeps the raw error in details and runs its action', async (t) => {
  const { root } = installTestDom(t, { rootId: 'root', expose: ['navigator', 'HTMLElement', 'MutationObserver'] });
  await act(async () =>
    root.render(React.createElement(DesktopToastRegion, { toasts: [], bridgeError: '', onDismissBridgeError() {} }))
  );
  let runs = 0;
  await act(async () =>
    showErrorToast('Unable to open file', new Error('EACCES: permission denied'), {
      action: { label: 'Try again', run: () => runs++ },
    })
  );
  const toast = document.querySelector('.mx-toast');
  assert.match(toast.textContent, /^Unable to open file/);
  assert.doesNotMatch(toast.textContent, /EACCES/);
  const button = (label) => [...toast.querySelectorAll('button')].find((entry) => entry.textContent === label);
  await act(async () => button('Show details').click());
  assert.match(toast.querySelector('pre').textContent, /EACCES: permission denied/);
  await act(async () => button('Try again').click());
  assert.equal(runs, 1);
});
