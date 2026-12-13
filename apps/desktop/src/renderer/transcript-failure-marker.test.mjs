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
import { ErrorNotice, errorWithKind } from './ErrorNotice.tsx';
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

test('an older failure is one muted past-tense line with its notice behind Show details and no retry', async (t) => {
  const { notice, button } = await renderFailure(t, FAILURES.overloaded, { later: true });
  // The same expander label as the full notice's.
  assert.equal(notice.textContent, 'Turn failedShow details');
  assert.equal(notice.dataset.severity, undefined, 'an older failure carries no red or muted severity of its own');
  assert.equal(button('Retry'), undefined);
  await act(async () => button('Show details').click());
  assert.match(notice.textContent, /The provider is busy right now\./);
});

test('the latest overload is muted, heads alone and offers Retry with Switch model beside it', async (t) => {
  const { notice, button, expand, retried } = await renderFailure(t, FAILURES.overloaded);
  assert.equal(notice.dataset.severity, 'transient');
  assert.equal(notice.querySelector('.error-notice-copy').textContent, 'The provider is busy right now.');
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
});

test('a provider failure names the provider the turn ran on, keeping its severity, its next step behind details', async (t) => {
  const named = {
    ...FAILURES.overloaded,
    errorKind: { ...FAILURES.overloaded.errorKind, providerName: 'Team proxy' },
  };
  const { notice, expand } = await renderFailure(t, named);
  assert.match(notice.textContent, /^Team proxy is busy right now\./);
  assert.equal(notice.dataset.severity, 'transient');
  assert.match(await expand(), /Try again in a moment/);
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
  const { notice, expand } = await renderFailure(t, FAILURES.debug);
  assert.doesNotMatch(notice.textContent, /PermissionDenied/);
  assert.equal(notice.querySelector('.error-notice-copy').textContent, 'Something went wrong.');
  const details = await expand();
  assert.match(details, /Try again\./);
  assert.match(notice.querySelector('pre').textContent, /PermissionDenied/);
});

const COMPACT_CAUSE = 'Provider is rate-limited (retry in 90s): Rate limit reached for gpt-5-mini';
const compactFailure = (detail, cause = '') => ({
  errorDetails: `agent compact failed (openai-oauth/gpt-5-mini, stage=pre_send)${cause ? `: ${cause}` : ''}`,
  detail,
  errorKind: { kind: 'unknown', code: '', status: 0 },
});
const detailLines = (notice) => [...notice.querySelectorAll('.error-notice-details p')].map((line) => line.textContent);
const rawDetails = (notice) => [...notice.querySelectorAll('.error-notice-details pre')].map((pre) => pre.textContent);
const headlineOf = (notice) => notice.querySelector('.error-notice-copy').textContent;

test('a failed compaction heads with one line naming its route; the cause stays out until the reader expands it', async (t) => {
  const toggles = [];
  const { notice, button } = await renderFailure(
    t,
    compactFailure(`Compact failed on OpenAI OAuth gpt-5-mini: ${COMPACT_CAUSE}`, COMPACT_CAUSE)
  );
  notice.addEventListener('mixdog:transcript-disclosure-toggle', (event) => toggles.push(event.detail.opening));
  const headline = notice.querySelector('.error-notice-headline');
  assert.equal(headline.firstElementChild.textContent, 'Compact failed');
  assert.equal(headline.querySelector('.error-notice-context').textContent, 'OpenAI OAuth gpt-5-mini');
  assert.equal(notice.querySelector('.error-notice-details'), null);
  assert.doesNotMatch(notice.textContent, /Rate limit reached|rate-limited|1m 30s/);
  const expander = button('Show details');
  assert.equal(expander.getAttribute('aria-expanded'), 'false');
  await act(async () => expander.click());
  assert.equal(expander.getAttribute('aria-expanded'), 'true');
  assert.deepEqual(toggles, [true], 'the transcript hears the opening before it lands, to keep the row in place');
  assert.deepEqual(detailLines(notice).slice(0, 4), [
    'Compact failed on OpenAI OAuth gpt-5-mini.',
    'Provider is rate-limited',
    'The provider asked to wait 1m 30s before retrying.',
    'Rate limit reached for gpt-5-mini',
  ]);
  await act(async () => expander.click());
  assert.equal(notice.querySelector('.error-notice-details'), null);
});

// Finding 1: every turn failure heads with its fixed reason alone.
test('a too-large latest message heads with the fact alone; sizes, cause and remedy wait behind details', async (t) => {
  const sizes =
    'The latest message cannot fit this model: it needs about 471,912 tokens, but the 500,000-token window leaves 357,142 for it.';
  const rest =
    'Its attachments alone are about 464,128 tokens. Shorten the message or move large pasted text into a file the model can read.';
  const { notice, expand } = await renderFailure(t, {
    errorDetails: `agent compact failed (anthropic/opus, stage=pre_send): The latest message cannot fit this model (LATEST_TURN_EXCEEDS_CONTEXT): ${sizes.slice('The latest message cannot fit this model: '.length)} ${rest}`,
    detail: `${sizes} ${rest}`,
    errorKind: { kind: 'unknown', code: '', status: 0 },
  });
  assert.equal(headlineOf(notice), 'The latest message cannot fit this model.');
  assert.doesNotMatch(notice.textContent, /471,912|Shorten/);
  const details = await expand();
  assert.ok(details.includes(sizes), details);
  assert.match(details, /Its attachments alone are about 464,128 tokens\./);
  assert.match(details, /Shorten the message/);
});

const RATE_WORDS =
  'OpenAI 429: Rate limit reached for gpt-5 in organization org-demo on requests per min (RPM): Limit 500, Used 500.';

test('a typed rate limit heads alone; the wait it reported and the provider sentence are detail', async (t) => {
  const { notice, expand } = await renderFailure(t, {
    errorDetails: RATE_WORDS,
    detail: 'Provider is rate-limited (retry in 90s).',
    errorKind: { kind: 'rate_limited', code: '', status: 429, retryAfterMs: 90_000 },
  });
  assert.equal(headlineOf(notice), 'The provider is temporarily limiting requests.');
  assert.doesNotMatch(notice.textContent, /1m 30s|Try again|org-demo/);
  const details = await expand();
  assert.match(details, /The provider asked to wait 1m 30s before retrying\./);
  assert.doesNotMatch(details, /Try again in/);
  assert.deepEqual(rawDetails(notice), [RATE_WORDS]);
});

test('an overload heads alone; the provider sentence is detail', async (t) => {
  const { notice, expand } = await renderFailure(t, FAILURES.overloaded);
  assert.doesNotMatch(notice.textContent, /overloaded_error/);
  await expand();
  assert.deepEqual(rawDetails(notice), ['API 529 overloaded_error: Overloaded']);
});

test('a notice that does not collapse keeps a busy or rate-limited provider sentence to itself', async (t) => {
  const { root } = installTestDom(t, { rootId: 'root', expose: ['navigator', 'HTMLElement', 'MutationObserver'] });
  await act(async () =>
    root.render(
      React.createElement(
        React.Fragment,
        null,
        React.createElement(ErrorNotice, {
          error: errorWithKind(FAILURES.overloaded.errorDetails, FAILURES.overloaded.errorKind),
        }),
        React.createElement(ErrorNotice, {
          error: errorWithKind(RATE_WORDS, { kind: 'rate_limited', status: 429, retryAfterMs: 90_000 }),
        })
      )
    )
  );
  const notices = [...document.querySelectorAll('.error-notice')];
  assert.equal(notices.length, 2);
  for (const notice of notices) {
    assert.equal(notice.querySelector('button'), null, 'no Show details, as before');
    assert.doesNotMatch(notice.textContent, /overloaded_error|org-demo/);
  }
});

test('a connection failure heads with its sentence; the diagnostic code is detail even when raw and sentence agree', async (t) => {
  const sentence = 'Connection to the provider was lost (ERR_HTTP2_GOAWAY_SESSION).';
  const { notice, expand } = await renderFailure(t, {
    errorDetails: sentence,
    detail: sentence,
    errorKind: { kind: 'transient', code: 'err_http2_goaway_session', status: 0 },
  });
  assert.equal(headlineOf(notice), 'Connection to the provider was lost.');
  assert.doesNotMatch(notice.textContent, /GOAWAY/);
  const details = await expand();
  assert.match(details, /ERR_HTTP2_GOAWAY_SESSION/);
  assert.match(details, /Check the connection, then try again\./);
});

test('a provider that sent nothing in time heads with that fact; the wait and attempt count are detail', async (t) => {
  const { notice, expand } = await renderFailure(t, {
    errorDetails: 'first byte timed out after 30000ms',
    detail: 'Model still thinking: no output in 30s; Anthropic OAuth sent nothing yet; attempts: 2.',
    errorKind: { kind: 'unknown', code: '', status: 0 },
  });
  assert.equal(headlineOf(notice), 'The provider did not respond in time.');
  assert.doesNotMatch(notice.textContent, /attempts/);
  const details = await expand();
  assert.match(details, /no output in 30s; Anthropic OAuth sent nothing yet; attempts: 2\./);
  assert.match(details, /first byte timed out after 30000ms/);
});

// Finding 2: nothing the notice exposed before is replaced.
test('a failed compaction keeps its raw diagnostic and the classified next step behind details', async (t) => {
  const cause = 'The request exceeds the size limit.';
  const { notice, expand } = await renderFailure(
    t,
    compactFailure(`Compact failed on OpenAI OAuth gpt-5-mini: ${cause}`, cause)
  );
  const details = await expand();
  assert.match(details, /Remove some attachments or shorten the message, then try again\./);
  assert.deepEqual(rawDetails(notice), [`agent compact failed (openai-oauth/gpt-5-mini, stage=pre_send): ${cause}`]);
});

test('an older failed compaction keeps its route, cause and raw diagnostic behind its marker', async (t) => {
  const { notice, button } = await renderFailure(
    t,
    compactFailure(`Compact failed on OpenAI OAuth gpt-5-mini: ${COMPACT_CAUSE}`, COMPACT_CAUSE),
    { later: true }
  );
  assert.equal(notice.textContent, 'Turn failedShow details');
  await act(async () => button('Show details').click());
  assert.match(notice.textContent, /Compact failed · OpenAI OAuth gpt-5-mini/);
  assert.ok(detailLines(notice).includes('Rate limit reached for gpt-5-mini'));
  assert.match(rawDetails(notice).join('\n'), /stage=pre_send/);
});

// Finding 4: a route cut short on the headline is read in full behind details.
test('a bare compaction failure offers its full route and raw diagnostic behind details', async (t) => {
  const { notice, expand } = await renderFailure(t, compactFailure('Compact failed on OpenAI OAuth gpt-5-mini.'));
  assert.equal(notice.querySelector('.error-notice-headline').firstElementChild.textContent, 'Compact failed');
  const details = await expand();
  assert.deepEqual(detailLines(notice).slice(0, 1), ['Compact failed on OpenAI OAuth gpt-5-mini.']);
  assert.match(details, /agent compact failed \(openai-oauth\/gpt-5-mini, stage=pre_send\)/);
});

test('a group of failures ending in a compaction keeps the earlier reasons behind details', async (t) => {
  const { notice, expand } = await renderFailure(t, [
    { errorDetails: 'API 529 overloaded_error: Overloaded', errorKind: { kind: 'overloaded', status: 529 } },
    compactFailure(`Compact failed on OpenAI OAuth gpt-5-mini: ${COMPACT_CAUSE}`, COMPACT_CAUSE),
  ]);
  assert.equal(notice.dataset.count, '2');
  await expand();
  const raw = rawDetails(notice).join('\n');
  assert.match(raw, /API 529 overloaded_error: Overloaded/);
  assert.match(raw, /stage=pre_send/);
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
