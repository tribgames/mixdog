import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import { createRoot } from 'react-dom/client';
import { installTestDom } from './test-support/test-dom.mjs';
import { ErrorNotice } from './ErrorNotice.tsx';
import { DesktopToastRegion, showDesktopToast } from './desktop-toasts.tsx';
import { groupToasts, reduceToasts } from './desktop-toast-state.ts';
import { projectSettledTranscriptRows } from './transcript-rows.ts';
import { ConnectDeviceDialog } from './settings/connection-dialogs.tsx';
import { updateClaimQueue } from './remote-claim-store.ts';
import RemoteBrowserPane from './RemoteBrowserPane.tsx';

const failure = (index) =>
  `Anthropic OAuth API 400: ${JSON.stringify({
    error: {
      type: 'invalid_request_error',
      message: `image dimensions exceed max allowed size for many-image requests (${index})`,
    },
  })}`;

function host(records, toasts) {
  return reduceToasts(records, { type: 'host', toasts });
}

test('notification identity merges repeat failures only inside the same operation', () => {
  let records = host(
    [],
    [
      { id: 1, text: failure(54), tone: 'error', scope: 'session:a' },
      { id: 2, text: failure(62), tone: 'error', scope: 'session:a' },
      { id: 3, text: failure(54), tone: 'error', scope: 'session:b' },
    ]
  );
  assert.deepEqual(
    groupToasts(records).map((group) => group.count),
    [2, 1]
  );
  records = host(records, [{ id: 2, text: failure(62), tone: 'error', scope: 'session:a' }]);
  assert.deepEqual(
    groupToasts(records).map((group) => group.count),
    [2, 1]
  );
});

test('state failures close on recovery while event failures survive source TTL', () => {
  const records = host(
    [],
    [
      { id: 'connection', text: 'connection stopped', tone: 'error', lifetime: 'state' },
      { id: 'operation', text: 'save failed', tone: 'error' },
    ]
  );
  assert.deepEqual(
    groupToasts(host(records, [])).map((entry) => entry.text),
    ['save failed']
  );
});

test('turn-owned failures never produce a second desktop notification', () => {
  assert.equal(groupToasts(host([], [{ id: 1, text: 'failed', tone: 'error', owner: 'transcript' }])).length, 0);
});

test('dismissed snapshots do not reappear, but a new occurrence is visible', () => {
  const toast = { id: 1, text: 'save failed', tone: 'error' };
  let records = host([], [toast]);
  records = reduceToasts(records, { type: 'dismiss', ids: ['host:1'] });
  assert.equal(groupToasts(host(records, [toast])).length, 0);
  assert.equal(groupToasts(host(records, [{ ...toast, id: 2 }])).length, 1);
});

test('consecutive failed continuation turns share one stable row and preserve every reason', () => {
  const items = Array.from({ length: 6 }, (_, index) => ({
    id: `d${index}`,
    kind: 'turndone',
    status: 'failed',
    detail: failure(index),
  }));
  const turnKeys = items.map((_, index) => `t${index}`);
  const rows = projectSettledTranscriptRows({ sessionKey: 'a', items, turnKeys, failedTurns: new Set(turnKeys) }).rows;
  assert.equal(rows.length, 1);
  assert.equal(rows[0]._tag, 'Error');
  assert.equal(rows[0].failures.length, 6);
  assert.equal(rows[0].turnKey, 't5');
  const first = projectSettledTranscriptRows({
    sessionKey: 'a',
    items: items.slice(0, 1),
    turnKeys: ['t0'],
    failedTurns: new Set(['t0']),
  }).rows;
  assert.equal(first[0].key, rows[0].key);
});

test('visible prompts and progress separate error runs instead of folding unrelated work', () => {
  for (const middle of [
    { kind: 'user', text: 'new request' },
    { kind: 'assistant', text: 'progress' },
  ]) {
    const items = [
      { id: 1, kind: 'turndone', status: 'failed', detail: 'first' },
      { id: 2, ...middle },
      { id: 3, kind: 'turndone', status: 'failed', detail: 'second' },
    ];
    const rows = projectSettledTranscriptRows({
      sessionKey: 'a',
      items,
      turnKeys: ['a', 'b', 'b'],
      failedTurns: new Set(['a', 'b']),
    }).rows;
    assert.equal(rows.filter((row) => row._tag === 'Error').length, 2);
  }
});

async function withDom(run) {
  const { dom, restore } = installTestDom(null, {
    jsdom: { url: 'http://localhost/' },
    expose: ['navigator', 'HTMLElement', 'MutationObserver'],
  });
  const root = createRoot(document.getElementById('root'));
  const render = async (element) => act(async () => root.render(element));
  try {
    await run({ dom, render });
  } finally {
    await act(async () => root.unmount());
    restore();
  }
}

test('one error surface keeps diagnostics collapsed and retry respects busy state', async () =>
  withDom(async ({ dom, render }) => {
    let retries = 0;
    const element = (busy) =>
      React.createElement(ErrorNotice, {
        errors: [failure(54), failure(62)],
        retryDisabled: busy,
        onRetry: () => retries++,
      });
    await render(element(true));
    assert.equal(document.querySelectorAll('.error-notice').length, 1);
    assert.equal(document.querySelector('pre'), null);
    assert.match(document.body.textContent, /×2/);
    const retry = [...document.querySelectorAll('button')].find((button) => button.textContent === 'Retry');
    await act(async () => retry.click());
    assert.equal(retries, 0);
    await render(element(false));
    await act(async () => retry.click());
    assert.equal(retries, 1);
    await act(async () =>
      document.querySelector('[aria-expanded]').dispatchEvent(new dom.window.MouseEvent('click', { bubbles: true }))
    );
    assert.equal(document.querySelectorAll('pre').length, 2);
    assert.match(document.querySelectorAll('pre')[1].textContent, /\(62\)/);
  }));

test('a fixed tool-surface overflow reads as its own headline with the sizes in details', async () =>
  withDom(async ({ dom, render }) => {
    const reason = [
      'Error: Tool definitions and system context leave no room for conversation history (TOOL_SURFACE_EXCEEDS_CONTEXT).',
      'anthropic-oauth/fixture-model: context window 8,000 tokens, compaction boundary 8,000 tokens.',
      'Fixed per-request overhead: tool definitions 9,800 tokens (3 tools), protected system context 6 tokens, configured headroom 0 tokens; nothing remains for conversation history.',
      'Compacting the conversation history cannot reduce these.',
      'Use a model with a larger context window, or send a smaller eager tool surface (disable MCP servers or custom tools this session does not need).',
      'Largest tool definitions: huge_a (5,600 tokens), huge_b (4,200 tokens).',
    ].join('\n');
    await render(React.createElement(ErrorNotice, { errors: [reason] }));
    const text = document.body.textContent;
    assert.match(
      text,
      /Tool definitions and system context leave no room for conversation history \(TOOL_SURFACE_EXCEEDS_CONTEXT\)/
    );
    assert.doesNotMatch(text, /Context too large|conversation is too long|Compact the conversation/);
    await act(async () =>
      document.querySelector('[aria-expanded]').dispatchEvent(new dom.window.MouseEvent('click', { bubbles: true }))
    );
    const details = [...document.querySelectorAll('pre')].map((pre) => pre.textContent).join('\n');
    assert.match(details, /Largest tool definitions: huge_a \(5,600 tokens\)/);
    assert.match(details, /cannot reduce these/);
  }));

test('opening toast details does not dismiss the error and recovered bridge clears', async () =>
  withDom(async ({ render }) => {
    let dismissed = 0;
    const props = { toasts: [], bridgeError: failure(54), onDismissBridgeError: () => dismissed++ };
    await render(React.createElement(DesktopToastRegion, props));
    await act(async () => document.querySelector('[aria-expanded]').click());
    assert.equal(document.querySelectorAll('.mx-toast').length, 1);
    assert.equal(dismissed, 0);
    await render(React.createElement(DesktopToastRegion, { ...props, bridgeError: '' }));
    assert.equal(document.querySelectorAll('.mx-toast').length, 0);
    await act(async () => {
      showDesktopToast(failure(54), 'error', { scope: 'job' });
      showDesktopToast(failure(62), 'error', { scope: 'job' });
    });
    assert.equal(document.querySelectorAll('.mx-toast').length, 1);
    assert.match(document.body.textContent, /×2/);
  }));

async function withToastClock(t, run) {
  return withDom(async ({ dom, render }) => {
    t.mock.timers.enable({ apis: ['setTimeout'] });
    dom.window.setTimeout = (...args) => globalThis.setTimeout(...args);
    dom.window.clearTimeout = (...args) => globalThis.clearTimeout(...args);
    const tick = async (ms) => act(async () => t.mock.timers.tick(ms));
    await run({ render, tick });
  });
}

test('error popups expire after 10 seconds while ordinary popups keep their 5-second lifetime', async (t) =>
  withToastClock(t, async ({ render, tick }) => {
    const props = {
      toasts: [
        { id: 'failure', text: 'save failed', tone: 'error' },
        { id: 'info', text: 'Settings saved', tone: 'info' },
      ],
      bridgeError: '',
      onDismissBridgeError: () => {},
    };
    await render(React.createElement(DesktopToastRegion, props));
    await act(async () => showDesktopToast('Renderer operation failed', 'error'));
    await tick(4999);
    assert.equal(document.querySelectorAll('.mx-toast').length, 3);
    await tick(1);
    assert.equal(document.querySelectorAll('.mx-toast').length, 2);
    assert.equal(document.querySelectorAll('.mx-toast[data-tone="error"]').length, 2);
    await tick(4999);
    assert.equal(document.querySelectorAll('.mx-toast').length, 2);
    await tick(1);
    assert.equal(document.querySelectorAll('.mx-toast').length, 0);
    await render(
      React.createElement(DesktopToastRegion, {
        ...props,
        toasts: [...props.toasts, { id: 'new-info', text: 'New notice', tone: 'info' }],
      })
    );
    assert.equal(document.querySelectorAll('.mx-toast[data-tone="error"]').length, 0);
    assert.equal(document.querySelectorAll('.mx-toast').length, 1);
  }));

test('later grouped errors do not postpone the first error expiry or expire early themselves', async (t) =>
  withToastClock(t, async ({ render, tick }) => {
    await render(
      React.createElement(DesktopToastRegion, {
        toasts: [],
        bridgeError: '',
        onDismissBridgeError: () => {},
      })
    );
    await act(async () => showDesktopToast(failure(54), 'error', { scope: 'job' }));
    await tick(4000);
    await act(async () => showDesktopToast(failure(62), 'error', { scope: 'job' }));
    assert.equal(document.querySelector('.error-notice').dataset.count, '2');
    await tick(5999);
    assert.equal(document.querySelector('.error-notice').dataset.count, '2');
    await tick(1);
    assert.equal(document.querySelector('.error-notice').dataset.count, '1');
    await tick(3999);
    assert.equal(document.querySelectorAll('.mx-toast').length, 1);
    await tick(1);
    assert.equal(document.querySelectorAll('.mx-toast').length, 0);
  }));

test('state errors expire too and X still dismisses errors immediately', async (t) =>
  withToastClock(t, async ({ render, tick }) => {
    let dismissed = 0;
    const props = { toasts: [], bridgeError: 'Bridge connection failed', onDismissBridgeError: () => dismissed++ };
    await render(React.createElement(DesktopToastRegion, props));
    await tick(10000);
    assert.equal(document.querySelectorAll('.mx-toast').length, 0);
    await render(React.createElement(DesktopToastRegion, { ...props, bridgeError: '' }));
    await render(React.createElement(DesktopToastRegion, props));
    assert.equal(document.querySelectorAll('.mx-toast').length, 1);
    await act(async () => document.querySelector('.error-notice-dismiss').click());
    assert.equal(dismissed, 1);
    assert.equal(document.querySelectorAll('.mx-toast').length, 0);
    await tick(10000);
    assert.equal(document.querySelectorAll('.mx-toast').length, 0);
  }));

test('a failed remote approval stays actionable and explains the failure', async () =>
  withDom(async ({ render }) => {
    let attempts = 0;
    window.mixdogDesktop = {
      resolveRemoteClientClaim: async () => {
        attempts++;
        throw new Error('connection temporarily lost');
      },
    };
    try {
      await act(async () =>
        updateClaimQueue(() => [
          { claimId: 'c', clientId: 'client', name: '', platform: '', browser: '', expiresAt: Date.now() + 60_000 },
        ])
      );
      await render(React.createElement(ConnectDeviceDialog, { api: {}, info: null, onClose: () => {} }));
      const approve = [...document.querySelectorAll('button')].find((button) => button.textContent === 'Allow');
      await act(async () => approve.click());
      assert.equal(attempts, 1);
      // Raw text is not a headline: it explains the failure under its details.
      const notice = document.querySelector('.error-notice');
      assert.doesNotMatch(notice.textContent, /connection temporarily lost/);
      await act(async () => notice.querySelector('[aria-expanded]').click());
      assert.match(notice.textContent, /connection temporarily lost/);
      assert.equal(approve.disabled, false);
    } finally {
      await act(async () => updateClaimQueue(() => []));
    }
  }));

test('successful remote screen reads do not erase an unsuccessful user gesture', async () =>
  withDom(async ({ render }) => {
    let controls = 0;
    window.mixdogDesktop = {
      remoteBrowserStream: async () => {},
      remoteBrowserStreamAck: () => {},
      onRemoteBrowserFrame: (listener) => {
        listener({
          sessionId: 'a',
          seq: 1,
          frameId: 'frame',
          documentId: 'd',
          width: 100,
          height: 100,
          viewportWidth: 100,
          viewportHeight: 100,
          url: 'https://example.test/',
          title: 'Page',
          loading: false,
          canGoBack: false,
          canGoForward: false,
          image: { mimeType: 'image/png', data: 'AA==' },
        });
        return () => {};
      },
      remoteBrowserControl: async () => {
        controls++;
        throw new Error('gesture could not be delivered');
      },
    };
    await render(React.createElement(RemoteBrowserPane, { sessionId: 'a', active: true }));
    const reload = document.querySelector('button[aria-label="Reload"]');
    assert.ok(reload);
    await act(async () => {
      reload.click();
      await new Promise((resolve) => setTimeout(resolve, 30));
    });
    assert.equal(controls, 1);
    const notice = document.querySelector('.error-notice');
    await act(async () => notice.querySelector('[aria-expanded]').click());
    assert.match(notice.textContent, /gesture could not be delivered/);
  }));
