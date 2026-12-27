import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import React, { act } from 'react';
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

test('coded transcript notice renders in Korean with Show details for raw error, and uncoded notices fall back', async (t) => {
  const { restore } = installTestDom(null, {
    html: '<!doctype html><html><body><main id="root"></main></body></html>',
    expose: ['navigator', 'Element', 'HTMLElement', 'Node', 'CustomEvent', 'MutationObserver'],
  });
  await withKorean(t);
  const { TranscriptRow } = await import('./transcript-row.tsx');
  const root = createRoot(document.getElementById('root'));
  try {
    const codedItem = {
      kind: 'notice',
      id: 'n-1',
      tone: 'warn',
      text: 'Mixdog could not summarize the conversation mid-turn for Antigravity (timed out); continuing in the current session.',
      code: 'acp-mid-turn-summary-failed',
      params: { agent: 'Antigravity', reason: 'timeout' },
      detail: 'The operation was aborted due to timeout',
    };
    await act(async () => root.render(React.createElement(TranscriptRow, { item: codedItem, sessionId: 'sess-1' })));

    const notice = document.querySelector('.notice.warn');
    assert.ok(notice, 'renders warn notice');
    assert.match(
      notice.textContent,
      /Antigravity의 대화를 턴 도중 요약하지 못했습니다\(시간 초과\)\. 현재 세션에서 계속 진행합니다\./
    );
    assert.doesNotMatch(
      notice.textContent,
      /The operation was aborted due to timeout/,
      'raw detail stays hidden until expanded'
    );
    const toggle = notice.querySelector('button[aria-expanded="false"]');
    assert.ok(toggle, 'offers Show details toggle');
    assert.match(toggle.textContent, /세부 정보 보기/);
    await act(async () => toggle.click());
    const pre = notice.querySelector('.error-notice-details pre');
    assert.equal(pre?.textContent, 'The operation was aborted due to timeout');

    // Coded safety refusal localizes via code with no Show details button when no raw detail is attached.
    const codedRefusal = {
      kind: 'notice',
      id: 'n-2',
      tone: 'warn',
      code: 'safety-refusal',
      params: {},
      text: 'The model refused to respond (safety refusal) — retry or rephrase your prompt.',
    };
    await act(async () => root.render(React.createElement(TranscriptRow, { item: codedRefusal, sessionId: 'sess-1' })));
    assert.doesNotMatch(document.querySelector('.notice').textContent, /safety refusal/);
    assert.equal(document.querySelector('.notice button'), null, 'no Show details button without detail');

    // Uncoded English safety refusal is not matched by English string.
    const uncodedRefusal = {
      kind: 'notice',
      id: 'n-2b',
      tone: 'warn',
      text: 'The model refused to respond (safety refusal) — retry or rephrase your prompt.',
    };
    await act(async () =>
      root.render(React.createElement(TranscriptRow, { item: uncodedRefusal, sessionId: 'sess-1' }))
    );
    assert.equal(
      document.querySelector('.notice').textContent,
      'The model refused to respond (safety refusal) — retry or rephrase your prompt.'
    );

    // Coded route-recovered notice renders as a ModelSwitchDivider in Korean.
    const routeRecovered = {
      kind: 'notice',
      id: 'n-2c',
      tone: 'info',
      code: 'route-recovered',
      params: { from: 'GPT-6.2', to: 'Claude 5' },
      text: 'Claude 5 is available again — switched back from GPT-6.2.',
    };
    await act(async () =>
      root.render(React.createElement(TranscriptRow, { item: routeRecovered, sessionId: 'sess-1' }))
    );
    assert.match(document.querySelector('.compaction-divider[role="status"]').textContent, /Claude 5.*GPT-6\.2/);

    // Coded route-switched notice with refusal detail renders ModelSwitchDivider plus Show details disclosure.
    const routeSwitchedWithDetail = {
      kind: 'notice',
      id: 'n-2d',
      tone: 'info',
      code: 'route-switched',
      params: { from: 'Antigravity', to: 'Claude 5', reason: 'unavailable' },
      detail: 'Antigravity is not installed: `ag` was not found.',
      text: 'Antigravity unavailable — switched to Claude 5.',
    };
    await act(async () =>
      root.render(React.createElement(TranscriptRow, { item: routeSwitchedWithDetail, sessionId: 'sess-1' }))
    );
    assert.match(document.querySelector('.compaction-divider[role="status"]').textContent, /Antigravity.*Claude 5/);
    const dividerToggle = document.querySelector('.model-switch-divider-group button[aria-expanded="false"]');
    assert.ok(dividerToggle, 'route-switched divider with detail offers Show details');
    await act(async () => dividerToggle.click());
    assert.equal(
      document.querySelector('.model-switch-divider-group .error-notice-details pre')?.textContent,
      'Antigravity is not installed: `ag` was not found.'
    );

    const unknownCode = {
      kind: 'notice',
      id: 'n-3',
      tone: 'info',
      code: 'future-unrecognized-code',
      text: 'Fallback plain notice text',
    };
    await act(async () => root.render(React.createElement(TranscriptRow, { item: unknownCode, sessionId: 'sess-1' })));
    assert.equal(document.querySelector('.notice').textContent, 'Fallback plain notice text');

    // A notice of the omitted-images family that says more than this version knows keeps its own text.
    const olderMedia = {
      kind: 'notice',
      id: 'n-4',
      tone: 'warn',
      code: 'provider-images-not-sent',
      params: { count: '2', model: 'gpt-5', kind: 'audio', scope: 'history' },
      text: '2 audio files of earlier messages were left out for gpt-5.',
    };
    await act(async () => root.render(React.createElement(TranscriptRow, { item: olderMedia, sessionId: 'sess-1' })));
    assert.equal(document.querySelector('.notice').textContent, olderMedia.text);
    const images = { ...olderMedia, params: { count: '2', model: 'gpt-5' } };
    await act(async () => root.render(React.createElement(TranscriptRow, { item: images, sessionId: 'sess-1' })));
    assert.match(document.querySelector('.notice').textContent, /이미지 2장을 보내지 못했습니다/);

    // Wire StatusRow item (as restored from Rust core) projects code, params, and detail through protocol-client.
    const { itemRows } = await import('../../../../packages/protocol-client/src/rows.ts');
    const [projected] = itemRows({
      type: 'statusRow',
      id: 'n-wire',
      kind: 'notice',
      meta: {
        detail: 'The operation was aborted due to timeout',
        ext: {
          tone: 'warn',
          text: 'Mixdog could not summarize the conversation mid-turn for Antigravity (timed out); continuing in the current session.',
          code: 'acp-mid-turn-summary-failed',
          params: { agent: 'Antigravity', reason: 'timeout' },
        },
      },
    });
    assert.equal(projected.code, 'acp-mid-turn-summary-failed');
    assert.deepEqual(projected.params, { agent: 'Antigravity', reason: 'timeout' });
    assert.equal(projected.detail, 'The operation was aborted due to timeout');
    await act(async () => root.render(React.createElement(TranscriptRow, { item: projected, sessionId: 'sess-1' })));
    assert.match(
      document.querySelector('.notice.warn').textContent,
      /Antigravity의 대화를 턴 도중 요약하지 못했습니다\(시간 초과\)\. 현재 세션에서 계속 진행합니다\./
    );
  } finally {
    await act(async () => root.unmount());
    restore();
  }
});

test('coded runtime toast localizes in Korean and offers Show details for raw detail', async (t) => {
  const { restore } = installTestDom(null, {
    html: '<!doctype html><html><body><main id="root"></main></body></html>',
    expose: ['navigator', 'Element', 'HTMLElement', 'Node', 'CustomEvent', 'MutationObserver'],
  });
  await withKorean(t);
  const { DesktopToastRegion } = await import('./desktop-toasts.tsx');
  const root = createRoot(document.getElementById('root'));
  try {
    await act(async () =>
      root.render(
        React.createElement(DesktopToastRegion, {
          toasts: [
            {
              id: 't-1',
              tone: 'warn',
              text: 'Goal resume failed (timed out).',
              code: 'goal-resume-failed',
              params: { reason: 'timeout' },
              detail: 'ETIMEDOUT while resuming goal',
            },
          ],
          bridgeError: '',
          onDismissBridgeError() {},
        })
      )
    );

    const toast = document.querySelector('.mx-toast');
    assert.ok(toast, 'renders toast');
    assert.match(toast.textContent, /목표를 재개하지 못했습니다\(시간 초과\)\./);
    assert.doesNotMatch(toast.textContent, /ETIMEDOUT while resuming goal/);
    const toggle = toast.querySelector('button[aria-expanded="false"]');
    assert.ok(toggle, 'offers Show details toggle on warn toast');
    await act(async () => toggle.click());
    assert.equal(toast.querySelector('.error-notice-details pre')?.textContent, 'ETIMEDOUT while resuming goal');

    // Grouped toast mixing a record with detail and a record without detail shows only the raw detail
    // and never inflates total (which would falsely display "Recent errors" or offset numbering).
    await act(async () =>
      root.render(
        React.createElement(DesktopToastRegion, {
          toasts: [
            {
              id: 't-mix-1',
              tone: 'warn',
              text: 'Goal resume failed (timed out).',
              code: 'goal-resume-failed',
              params: { reason: 'timeout' },
              detail: 'ETIMEDOUT on first attempt',
            },
            {
              id: 't-mix-2',
              tone: 'warn',
              text: 'Goal resume failed (timed out).',
              code: 'goal-resume-failed',
              params: { reason: 'timeout' },
            },
          ],
          bridgeError: '',
          onDismissBridgeError() {},
        })
      )
    );
    const mixedToast = [...document.querySelectorAll('.mx-toast')].at(-1);
    const mixedToggle = mixedToast.querySelector('button[aria-expanded]');
    assert.ok(mixedToggle, 'mixed group still offers Show details for the record that had one');
    if (mixedToggle.getAttribute('aria-expanded') === 'false') {
      await act(async () => mixedToggle.click());
    }
    const detailItems = [...mixedToast.querySelectorAll('.error-notice-details pre')].map((el) => el.textContent);
    assert.deepEqual(detailItems, ['1. ETIMEDOUT while resuming goal', '2. ETIMEDOUT on first attempt']);
    assert.equal(
      mixedToast.querySelector('.error-notice-details span'),
      null,
      'must not show Recent errors when detailCount === details.length'
    );

    // Coded allow-not-saved toast localizes in Korean; uncoded English text is not matched.
    await act(async () =>
      root.render(
        React.createElement(DesktopToastRegion, {
          toasts: [
            {
              id: 't-allow-coded',
              tone: 'warn',
              code: 'allow-not-saved',
              params: {},
              text: 'Allowed this once. The setting could not be saved.',
            },
          ],
          bridgeError: '',
          onDismissBridgeError() {},
        })
      )
    );
    const allowToast = [...document.querySelectorAll('.mx-toast')].at(-1);
    assert.match(allowToast.textContent, /한 번만 허용했습니다\. 설정을 저장하지 못했습니다\./);
  } finally {
    await act(async () => root.unmount());
    restore();
  }
});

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

test('every shared session notice code renders localized Korean copy with no uninterpolated placeholders', async (t) => {
  await withKorean(t);
  const { SESSION_NOTICE_CODES } = await import('../shared/session-notice.ts');
  const { sessionNoticeText } = await import('./session-notice.ts');
  const samples = {
    'acp-images-not-sent': { count: '2', agent: 'Antigravity', reason: 'unsupported' },
    'acp-files-not-sent': { agent: 'Antigravity', files: '"report.pdf"' },
    'acp-mid-turn-summary-failed': { agent: 'Antigravity', reason: 'timeout' },
    'acp-overflow-summary-failed': { agent: 'Antigravity', reason: 'timeout' },
    'acp-tools-unconnected': { agent: 'Antigravity' },
    'acp-session-reopened-summarized': { agent: 'Antigravity' },
    'acp-call-refused': { agent: 'Antigravity', call: 'shell' },
    'acp-call-no-approver': { agent: 'Antigravity', call: 'shell' },
    'acp-tools-excluded': { agent: 'Antigravity', count: '1', tools: 'browser' },
    'acp-stopped-early': { agent: 'Antigravity', reason: 'max_tokens' },
    'quota-turn-unresumable': {},
    'compact-nothing-to-compact': {},
    'compact-already-scheduled': {},
    'compact-scheduled': {},
    'compaction-limit-reached': { reason: 'no_progress', count: '3', limit: '3' },
    'goal-resume-failed': { reason: 'timeout' },
    'allow-not-saved': {},
    'safety-refusal': {},
    'stop-hook-cannot-continue': {},
    'stop-hook-limit-reached': { limit: '3' },
    'stop-hook-no-reason': { event: 'Stop' },
    'stop-hook-unattended': { event: 'Stop' },
    'tool-schema-excluded': { name: 'search', pointer: '/properties/q' },
    'provider-model-substituted': { from: 'claude-a', to: 'claude-b' },
    'provider-model-redirected': { from: 'gemini-2', to: 'gemini-3', date: '2026-12-01' },
    'provider-images-not-sent': { count: '2', model: 'gpt-5' },
    'attachment-not-read': { file: 'plan.docx', reason: 'timeout' },
    'route-switched': { from: 'Claude 5', to: 'GPT-6', reason: 'auth_required' },
    'route-recovered': { from: 'GPT-6', to: 'Claude 5' },
    'mcp-sign-in-started': { name: 'linear' },
    'mcp-signed-out': { name: 'linear' },
    'acp-agent-off': {},
    'acp-agent-not-installed': { agent: 'Antigravity', command: 'ag' },
    'acp-agent-version-too-old': { agent: 'Antigravity', version: '0.1', minVersion: '0.5' },
    'acp-agent-signed-out': { agent: 'Antigravity' },
    'acp-agent-version-unknown': { agent: 'Antigravity' },
    'acp-agent-unsupported': { agent: 'Antigravity', provider: 'acp-antigravity' },
    'acp-agent-start-failed': { agent: 'Antigravity' },
    'acp-agent-waiting': { agent: 'Antigravity' },
    'acp-agent-no-models': { agent: 'Antigravity' },
    'acp-session-closed-starting': { agent: 'Antigravity' },
    'acp-agent-checking': { agent: 'Antigravity' },
    'acp-agent-fault': { agent: 'Antigravity' },
    'acp-session-closed': { agent: 'Antigravity' },
    'acp-nothing-sendable': { agent: 'Antigravity' },
    'acp-summary-failed': { agent: 'Antigravity', reason: 'timeout' },
    'acp-save-failed': { subject: 'final_reply', cause: 'closed' },
    'acp-model-unsupported': {
      agent: 'Antigravity',
      provider: 'acp-antigravity',
      model: 'claude-opus',
      runnerAgent: 'Antigravity CLI',
      runnerProvider: 'acp-antigravity-cli',
    },
    'acp-no-working-folder': {},
    'acp-prompt-rebuild-failed': {},
    'heartbeat-breaker-tripped': { kind: 'provider', count: '5' },
    'disk-full-stopped': {},
    'worktree-setup': { status: 'failed' },
  };
  for (const code of SESSION_NOTICE_CODES) {
    const rendered = sessionNoticeText({ code, params: samples[code] });
    assert.ok(rendered && rendered.length > 0, `${code} must render non-empty text`);
    assert.doesNotMatch(rendered, /\{\{|\}\}/, `${code} must not leave placeholders: ${rendered}`);
    assert.match(rendered, /[가-힣]/, `${code} must render Korean text: ${rendered}`);
    assert.doesNotMatch(rendered, /이\(가\)|은\(는\)|을\(를\)/, `${code} particles must resolve: ${rendered}`);
  }
});

test('compaction-limit-reached renders localized copy only for no_progress and falls back for other reasons', async (t) => {
  const { restore } = installTestDom(null, {
    html: '<!doctype html><html><body><main id="root"></main></body></html>',
    expose: ['navigator', 'Element', 'HTMLElement', 'Node', 'CustomEvent', 'MutationObserver'],
  });
  await withKorean(t);
  const { localizeSessionNotice, sessionNoticeText } = await import('./session-notice.ts');
  const { TranscriptRow } = await import('./transcript-row.tsx');
  const root = createRoot(document.getElementById('root'));
  try {
    const noProgressNotice = {
      kind: 'notice',
      id: 'n-compaction-no-progress',
      tone: 'warn',
      code: 'compaction-limit-reached',
      params: { reason: 'no_progress', count: '4', limit: '4' },
      text: 'Automatic compaction ran 4 times in quick succession without an edit or reply and is off for the rest of this turn.',
    };
    const localized = localizeSessionNotice(noProgressNotice);
    assert.ok(localized, 'no_progress reason must localize');
    assert.match(localized.text, /4회/);
    await act(async () =>
      root.render(React.createElement(TranscriptRow, { item: noProgressNotice, sessionId: 'sess-1' }))
    );
    assert.equal(document.querySelector('.notice.warn')?.textContent, localized.text);

    for (const params of [{ reason: 'cycle_limit', count: '5', limit: '5' }, { limit: '5' }]) {
      const legacyText = 'Automatic compaction reached its legacy limit (5) for this turn.';
      const legacyNotice = {
        kind: 'notice',
        id: 'n-compaction-other',
        tone: 'warn',
        code: 'compaction-limit-reached',
        params,
        text: legacyText,
      };
      assert.equal(sessionNoticeText({ code: 'compaction-limit-reached', params }), null);
      assert.equal(localizeSessionNotice(legacyNotice), null);
      await act(async () =>
        root.render(React.createElement(TranscriptRow, { item: legacyNotice, sessionId: 'sess-1' }))
      );
      assert.equal(document.querySelector('.notice.warn')?.textContent, legacyText);
    }
  } finally {
    await act(async () => root.unmount());
    restore();
  }
});
