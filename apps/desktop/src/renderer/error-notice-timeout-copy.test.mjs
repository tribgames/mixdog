import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';

import i18n from './i18n';
import { localizeErrorCopy, localizeErrorRecovery } from './error-notice-copy';

const ko = JSON.parse(readFileSync(new URL('./locales/ko.json', import.meta.url), 'utf8'));
i18n.addResourceBundle('ko', 'translation', ko);

test('provider-thinking and agent-watchdog timeouts are localized with their values', async () => {
  await i18n.changeLanguage('ko');
  try {
    assert.equal(
      localizeErrorCopy('Model still thinking: no output in 465s; Antigravity sent nothing yet; attempts: 2.'),
      '모델이 아직 응답을 생성하는 중입니다(465s 동안 출력 없음, Antigravity 응답 대기 중 · 시도 2회).'
    );
    assert.equal(
      localizeErrorCopy('Model still thinking: no output in 1m; the provider sent nothing yet.'),
      '모델이 아직 응답을 생성하는 중입니다(1m 동안 출력 없음, 프로바이더 응답 대기 중).'
    );
    assert.equal(
      localizeErrorCopy('Agent watchdog stopped the run: no model response in 481s.'),
      '481s 동안 모델 응답이 없어 실행을 중지했습니다.'
    );
  } finally {
    await i18n.changeLanguage('en');
  }
});

test('a rate limit’s wait reads in the standard form, and a stored one without its milliseconds as written', async () => {
  const wait = (params) => localizeErrorRecovery({ recovery: '', recoveryTemplate: 'Try again in {{wait}}.', params });
  assert.equal(wait({ wait: '2m', waitMs: '90000' }), 'Try again in 1m 30s.');
  assert.equal(wait({ wait: '45s', waitMs: '44500' }), 'Try again in 45s.');
  assert.equal(wait({ wait: '2m' }), 'Try again in 2m.');
  await i18n.changeLanguage('ko');
  try {
    assert.equal(wait({ wait: '2m', waitMs: '90000' }), '1분 30초 후에 다시 시도해 주세요.');
  } finally {
    await i18n.changeLanguage('en');
  }
});
