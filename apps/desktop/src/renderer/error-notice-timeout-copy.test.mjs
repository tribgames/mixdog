import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';

import { ipcErrorEnvelope, ipcErrorFromEnvelope } from '../shared/coded-error';
import { coreErrorForWindow } from '../shared/core-lanes/core-error';
import i18n from './i18n';
import { localizeDiskCriticalError, localizeErrorCopy, localizeErrorRecovery } from './error-notice-copy';
import { errorSummary } from './ErrorNotice.tsx';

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

test('the core’s refusal on an almost full disk is localized wherever a failure is worded, with what is free', async () => {
  const refused = 'The disk is almost full (2.0 GB free). Free up space, then try again.';
  await i18n.changeLanguage('ko');
  try {
    for (const error of [
      refused,
      `[local-provider] ${refused}`,
      new Error(`Error invoking remote method 'x': Error: ${refused}`),
    ])
      assert.equal(errorSummary(error), '디스크가 거의 찼습니다(2.0 GB 남음). 공간을 확보한 뒤 다시 시도하세요.');
    assert.equal(localizeDiskCriticalError('No space left on device'), null);
  } finally {
    await i18n.changeLanguage('en');
  }
});

test('the refusal is worded from its code and free bytes, whatever its sentence says, on every way to a window', async () => {
  const shown = (code, detail) =>
    coreErrorForWindow({
      detail: { kind: 'rpc', data: { reason: 'domainError', domain: 'media', code, message: 'reworded', detail } },
    });
  await i18n.changeLanguage('ko');
  try {
    for (const code of ['MEDIA_DISK_CRITICAL', 'LOCAL_PROVIDER_DISK_CRITICAL'])
      for (const [freeBytes, free] of [
        [2 * 1024 ** 3, '2.0 GB'],
        [0, '0 B'],
      ]) {
        const direct = shown(code, { type: 'diskCritical', freeBytes });
        const bridged = new Error(ipcErrorFromEnvelope(structuredClone(ipcErrorEnvelope(direct))).message);
        for (const error of [direct, bridged, { message: 'reworded', code, details: { freeBytes } }])
          assert.equal(errorSummary(error), `디스크가 거의 찼습니다(${free} 남음). 공간을 확보한 뒤 다시 시도하세요.`);
      }
    const older = Object.assign(new Error('The disk is almost full (2.0 GB free). Free up space, then try again.'), {
      code: 'MEDIA_DISK_CRITICAL',
    });
    assert.equal(errorSummary(older), '디스크가 거의 찼습니다(2.0 GB 남음). 공간을 확보한 뒤 다시 시도하세요.');
  } finally {
    await i18n.changeLanguage('en');
  }
});

test('a rate limit’s wait reads as the wait the provider reported, never as a countdown from now', async () => {
  const wait = (params) => localizeErrorRecovery({ recovery: '', recoveryTemplate: 'Try again in {{wait}}.', params });
  assert.equal(wait({ wait: '2m', waitMs: '90000' }), 'The provider asked to wait 1m 30s before retrying.');
  assert.equal(wait({ wait: '45s', waitMs: '44500' }), 'The provider asked to wait 45s before retrying.');
  assert.equal(wait({ wait: '2m' }), 'The provider asked to wait 2m before retrying.');
  await i18n.changeLanguage('ko');
  try {
    assert.equal(wait({ wait: '2m', waitMs: '90000' }), '프로바이더가 다시 시도하기 전 1분 30초 대기를 요청했습니다.');
  } finally {
    await i18n.changeLanguage('en');
  }
});
