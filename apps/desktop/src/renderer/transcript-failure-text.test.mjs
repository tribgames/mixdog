import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';

import i18n from './i18n';
import { localizedFailureHeadline, localizedTurnFailureReason } from './transcript-failure-text';

const ko = JSON.parse(readFileSync(new URL('./locales/ko.json', import.meta.url), 'utf8'));
i18n.addResourceBundle('ko', 'translation', ko);

test('fixed runtime failure sentences are localized and keep their diagnostic code', async () => {
  await i18n.changeLanguage('ko');
  assert.equal(
    localizedTurnFailureReason('Connection to the provider was lost (UND_ERR_SOCKET).'),
    '프로바이더 연결이 끊어졌습니다 (UND_ERR_SOCKET)'
  );
  assert.equal(
    localizedTurnFailureReason('Connection to the provider was lost.'),
    '프로바이더 연결이 끊어졌습니다'
  );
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
