import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import { act } from 'react';
import { createRoot } from 'react-dom/client';
import { installTestDom } from './test-support/test-dom.mjs';

async function withKorean(t) {
  const { default: i18n } = await import('./i18n.ts');
  const previous = i18n.language;
  t.after(() => i18n.changeLanguage(previous));
  i18n.addResourceBundle(
    'ko',
    'translation',
    JSON.parse(readFileSync(new URL('./locales/ko.json', import.meta.url), 'utf8'))
  );
  await i18n.changeLanguage('ko');
}

test('failed transcript turn with errorKind.failureNotice localizes headline and preserves raw detail only when present', async (t) => {
  const { restore } = installTestDom(null, {
    html: '<!doctype html><html><body><main id="root"></main></body></html>',
    expose: ['navigator', 'Element', 'HTMLElement', 'Node', 'CustomEvent', 'MutationObserver'],
  });
  await withKorean(t);
  const { transcriptRowNode } = await import('./conversation-support.tsx');
  const root = createRoot(document.getElementById('root'));
  try {
    const signedOutRow = {
      _tag: 'Error',
      item: { kind: 'turndone', status: 'failed' },
      failures: [
        {
          turnKey: 'turn-1',
          item: {
            kind: 'turndone',
            status: 'failed',
            detail: 'Antigravity is signed out. Sign in to it in Settings.',
            errorDetails: 'RPC -32000: OAuth refresh token expired',
            errorKind: {
              kind: 'auth',
              code: '',
              status: 0,
              retryAfterMs: null,
              resetAt: null,
              failureNotice: {
                code: 'acp-agent-signed-out',
                params: { agent: 'Antigravity' },
                detail: 'RPC -32000: OAuth refresh token expired',
              },
            },
          },
        },
      ],
    };
    const render = (row) =>
      transcriptRowNode(row, {
        disclosureScope: 'sess-1',
        optimisticActivityStartedAt: 0,
        readOnly: false,
        retryDisabled: false,
        settledItems: [],
        latestCompletion: undefined,
        settledTurnKeys: [],
        snapshot: { sessionId: 'sess-1', items: [] },
        onRetryTurn() {},
        onOpenSettings() {},
      });
    await act(async () => root.render(render(signedOutRow)));
    const notice = document.querySelector('.transcript-error-notice');
    assert.match(notice.textContent, /Antigravity 로그인이 해제되었습니다\. 설정에서 로그인하세요\./);
    assert.doesNotMatch(notice.textContent, /OAuth refresh token expired/);
    const toggle = notice.querySelector('button[aria-expanded="false"]');
    assert.ok(toggle, 'offers Show details for raw ACP auth cause');
    await act(async () => toggle.click());
    assert.equal(
      notice.querySelector('.error-notice-details pre')?.textContent,
      'RPC -32000: OAuth refresh token expired'
    );

    const offRow = {
      _tag: 'Error',
      item: { kind: 'turndone', status: 'failed' },
      failures: [
        {
          turnKey: 'turn-2',
          item: {
            kind: 'turndone',
            status: 'failed',
            detail: 'ACP agents are turned off in Settings.',
            errorDetails: 'ACP agents are turned off in Settings.',
            errorKind: {
              kind: 'unknown',
              code: '',
              status: 0,
              retryAfterMs: null,
              resetAt: null,
              failureNotice: { code: 'acp-agent-off', params: {} },
            },
          },
        },
      ],
    };
    await act(async () => root.render(render(offRow)));
    const offNotice = document.querySelector('.transcript-error-notice');
    assert.match(offNotice.textContent, /설정에서 ACP 에이전트가 꺼져 있습니다\./);
    assert.equal(
      offNotice.querySelector('button[aria-expanded]'),
      null,
      'no Show details button when failureNotice has no raw detail'
    );

    // A superseded coded failure with raw detail keeps its coded Korean summary inside ErrorMarker.
    const laterTurnItem = { kind: 'user', text: 'next prompt' };
    const renderSuperseded = (row) =>
      transcriptRowNode(row, {
        disclosureScope: 'sess-1',
        optimisticActivityStartedAt: 0,
        readOnly: false,
        retryDisabled: false,
        settledItems: [row.item, laterTurnItem],
        latestCompletion: undefined,
        settledTurnKeys: [],
        snapshot: { sessionId: 'sess-1', items: [row.item, laterTurnItem] },
        onRetryTurn() {},
        onOpenSettings() {},
      });
    await act(async () => root.render(renderSuperseded(signedOutRow)));
    const marker = document.querySelector('.error-marker.transcript-error-notice');
    assert.ok(marker, 'superseded failure renders as ErrorMarker');
    const markerToggle = marker.querySelector('button[aria-expanded="false"]');
    assert.ok(markerToggle, 'superseded ErrorMarker offers Show details');
    await act(async () => markerToggle.click());
    assert.match(
      marker.querySelector('.error-notice-recovery')?.textContent ?? '',
      /Antigravity 로그인이 해제되었습니다\. 설정에서 로그인하세요\./,
      'superseded ErrorMarker shows coded Korean summary instead of recomputing from raw error'
    );
    assert.equal(
      marker.querySelector('.error-notice-details pre')?.textContent,
      'RPC -32000: OAuth refresh token expired',
      'superseded ErrorMarker preserves raw detail'
    );
  } finally {
    await act(async () => root.unmount());
    restore();
  }
});
