import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';

import i18n from './i18n';
import { localizedFailureHeadline, localizedTurnFailureReason, turnFailureParts } from './transcript-failure-text';

const ko = JSON.parse(readFileSync(new URL('./locales/ko.json', import.meta.url), 'utf8'));
i18n.addResourceBundle('ko', 'translation', ko);

test('fixed runtime failure sentences are localized and keep their diagnostic code', async () => {
  await i18n.changeLanguage('ko');
  assert.equal(
    localizedTurnFailureReason('Connection to the provider was lost (UND_ERR_SOCKET).'),
    '프로바이더 연결이 끊어졌습니다 (UND_ERR_SOCKET)'
  );
  assert.equal(localizedTurnFailureReason('Connection to the provider was lost.'), '프로바이더 연결이 끊어졌습니다');
  assert.equal(
    localizedTurnFailureReason('Provider is temporarily unavailable (503).'),
    '프로바이더를 일시적으로 사용할 수 없습니다 (503)'
  );
  assert.equal(localizedTurnFailureReason('Context too large.'), '컨텍스트가 너무 큽니다');
  assert.equal(
    localizedTurnFailureReason('Provider is rate-limited (retry in 90s).'),
    '프로바이더 요청이 일시적으로 제한되었습니다 (1분 30초 후 다시 시도)'
  );
  assert.equal(
    localizedTurnFailureReason('Provider is rate-limited (retry in 45s).'),
    '프로바이더 요청이 일시적으로 제한되었습니다 (45초 후 다시 시도)'
  );
  await i18n.changeLanguage('en');
  assert.equal(
    localizedTurnFailureReason('Provider is rate-limited (retry in 90s).'),
    'Provider is rate-limited (retry in 1m 30s)'
  );
  assert.equal(localizedTurnFailureReason('Could not reach the provider.'), 'Could not reach the provider');
});

test('provider-thinking, agent-watchdog and dropped-stream turn failures are localized', async () => {
  await i18n.changeLanguage('ko');
  try {
    assert.equal(
      localizedTurnFailureReason('Model still thinking: no output in 465s; Antigravity sent nothing yet; attempts: 2.'),
      '모델이 아직 응답을 생성하는 중입니다(465s 동안 출력 없음, Antigravity 응답 대기 중 · 시도 2회).'
    );
    assert.equal(
      localizedTurnFailureReason('Model still thinking: no output in 1m; the provider sent nothing yet'),
      '모델이 아직 응답을 생성하는 중입니다(1m 동안 출력 없음, 프로바이더 응답 대기 중).'
    );
    assert.equal(
      localizedTurnFailureReason('Agent watchdog stopped the run: no model response in 481s.'),
      '481s 동안 모델 응답이 없어 실행을 중지했습니다.'
    );
    assert.equal(
      localizedTurnFailureReason('Connection to the provider was lost (TRUNCATED_STREAM).'),
      '프로바이더 연결이 끊어졌습니다 (TRUNCATED_STREAM)'
    );
  } finally {
    await i18n.changeLanguage('en');
  }
  assert.equal(
    localizedTurnFailureReason('Agent watchdog stopped the run: no model response in 481s.'),
    'Agent watchdog stopped the run: no model response in 481s.'
  );
});

test('a fixed reason heading a notice keeps the sentence end it was written with', async () => {
  await i18n.changeLanguage('ko');
  try {
    assert.equal(
      localizedFailureHeadline('Connection to the provider was lost (UND_ERR_SOCKET).'),
      '프로바이더 연결이 끊어졌습니다 (UND_ERR_SOCKET).'
    );
    assert.equal(localizedFailureHeadline('Provider authentication failed'), '프로바이더 인증에 실패했습니다');
  } finally {
    await i18n.changeLanguage('en');
  }
});

test('free-form reasons pass through verbatim', async () => {
  await i18n.changeLanguage('ko');
  assert.equal(
    localizedTurnFailureReason('agent compact failed (stage=pre_send)'),
    'agent compact failed (stage=pre_send)'
  );
  assert.equal(localizedTurnFailureReason(''), '');
});

test('a compaction failure heads with the fixed fact and its route; full route, cause, wait and provider words are detail', async () => {
  await i18n.changeLanguage('ko');
  try {
    assert.deepEqual(
      turnFailureParts(
        'Compact failed on OpenAI OAuth gpt-5-mini: Provider is rate-limited (retry in 90s): Rate limit reached for gpt-5-mini'
      ),
      {
        headline: '대화 압축에 실패했습니다',
        route: 'OpenAI OAuth gpt-5-mini',
        detail: [
          'OpenAI OAuth gpt-5-mini로 대화 압축에 실패했습니다.',
          '프로바이더 요청이 일시적으로 제한되었습니다',
          '프로바이더가 다시 시도하기 전 1분 30초 대기를 요청했습니다.',
          'Rate limit reached for gpt-5-mini',
        ],
        known: true,
      }
    );
    assert.deepEqual(
      turnFailureParts('Compact failed on OpenAI OAuth gpt-5-mini: Access denied by the provider.').detail,
      ['OpenAI OAuth gpt-5-mini로 대화 압축에 실패했습니다.', '프로바이더에서 접근이 거부되었습니다.']
    );
    assert.deepEqual(turnFailureParts('Compact failed on OpenAI OAuth gpt-5-mini.'), {
      headline: '대화 압축에 실패했습니다',
      route: 'OpenAI OAuth gpt-5-mini',
      detail: ['OpenAI OAuth gpt-5-mini로 대화 압축에 실패했습니다.'],
      known: true,
    });
  } finally {
    await i18n.changeLanguage('en');
  }
});

// Finding 3: a summary route's cause in the app's standard error copy is never left in English.
test('a compaction cause worded by the standard error copy is localized like any other failure', async () => {
  await i18n.changeLanguage('ko');
  try {
    assert.deepEqual(
      turnFailureParts('Compact failed on OpenAI OAuth gpt-5-mini: The request exceeds the size limit.').detail,
      ['OpenAI OAuth gpt-5-mini로 대화 압축에 실패했습니다.', '요청 크기가 제한을 초과했습니다.']
    );
  } finally {
    await i18n.changeLanguage('en');
  }
});

test('a fixed reason heads alone; its reported retry wait or diagnostic code is detail', async () => {
  await i18n.changeLanguage('ko');
  try {
    assert.deepEqual(turnFailureParts('Provider is rate-limited (retry in 90s).'), {
      headline: '프로바이더 요청이 일시적으로 제한되었습니다.',
      route: '',
      detail: ['프로바이더가 다시 시도하기 전 1분 30초 대기를 요청했습니다.'],
      known: true,
    });
    assert.deepEqual(turnFailureParts('Connection to the provider was lost (ERR_HTTP2_GOAWAY_SESSION).'), {
      headline: '프로바이더 연결이 끊어졌습니다.',
      route: '',
      detail: ['ERR_HTTP2_GOAWAY_SESSION'],
      known: true,
    });
    assert.deepEqual(turnFailureParts('Context too large.'), {
      headline: '컨텍스트가 너무 큽니다.',
      route: '',
      detail: [],
      known: true,
    });
  } finally {
    await i18n.changeLanguage('en');
  }
});

// Finding 1: counts and sizes never ride on the headline.
test('a timeout and a too-large latest message head with the fixed fact; counts and sizes are detail', async () => {
  await i18n.changeLanguage('ko');
  try {
    assert.deepEqual(
      turnFailureParts('Model still thinking: no output in 465s; Antigravity sent nothing yet; attempts: 2.'),
      {
        headline: '프로바이더 응답 시간이 초과되었습니다.',
        route: '',
        detail: ['모델이 아직 응답을 생성하는 중입니다(465s 동안 출력 없음, Antigravity 응답 대기 중 · 시도 2회).'],
        known: true,
      }
    );
    const latest = turnFailureParts(
      'The latest message cannot fit this model: it needs about 471,912 tokens, but the 500,000-token window leaves 357,142 for it. Its attachments alone are about 464,128 tokens.'
    );
    assert.equal(latest.headline, '마지막 메시지가 이 모델의 컨텍스트 한도를 넘습니다.');
    assert.deepEqual(latest.detail, [
      '마지막 메시지가 이 모델의 컨텍스트 한도를 넘습니다. 약 471,912 토큰이 필요하지만 500,000 토큰 중 357,142 토큰만 남아 있습니다.',
      '첨부 파일만 해도 약 464,128 토큰입니다.',
    ]);
  } finally {
    await i18n.changeLanguage('en');
  }
});

test('an unknown reason is its own headline, as written, with nothing behind it', () => {
  assert.deepEqual(turnFailureParts('agent compact failed (stage=pre_send)'), {
    headline: 'agent compact failed (stage=pre_send)',
    route: '',
    detail: [],
    known: false,
  });
});
