import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';

import i18n from './i18n';
import { localizeSessionNotice } from './session-notice';

const ko = JSON.parse(readFileSync(new URL('./locales/ko.json', import.meta.url), 'utf8'));
i18n.addResourceBundle('ko', 'translation', ko);

test("the heartbeat's coded breaker warning shows in the reader's language with count and raw detail", async () => {
  const unusable = {
    code: 'heartbeat-breaker-tripped',
    params: { kind: 'parse', count: '3' },
    detail: 'unusable reply',
    text: 'Heartbeat: the Maintainer model gave 3 unusable replies in a row, so heartbeat checks no longer ask it until Mixdog restarts or its model changes. Only failing routines wake Mixy meanwhile.',
  };
  const failed = {
    code: 'heartbeat-breaker-tripped',
    params: { kind: 'provider', count: '5' },
    detail: '503 upstream unavailable',
    text: 'Heartbeat: the Maintainer model gave 5 failed calls in a row, so heartbeat checks no longer ask it until Mixdog restarts or its model changes. Only failing routines wake Mixy meanwhile.',
  };
  assert.deepEqual(localizeSessionNotice(unusable), {
    code: 'heartbeat-breaker-tripped',
    text: 'Heartbeat: the Maintainer model gave 3 unusable replies in a row, so heartbeat checks no longer ask it until the app restarts or its model changes. Only failing routines wake Mixy meanwhile.',
    detail: 'unusable reply',
  });
  await i18n.changeLanguage('ko');
  try {
    assert.deepEqual(localizeSessionNotice(unusable), {
      code: 'heartbeat-breaker-tripped',
      text: '하트비트: Maintainer 모델이 3회 연속으로 사용할 수 없는 응답을 반환하여, 앱을 다시 시작하거나 모델을 변경할 때까지 하트비트 점검에서 더 이상 요청하지 않습니다. 그동안에는 실패가 이어지는 루틴만 Mixy를 깨웁니다.',
      detail: 'unusable reply',
    });
    assert.deepEqual(localizeSessionNotice(failed), {
      code: 'heartbeat-breaker-tripped',
      text: '하트비트: Maintainer 모델 호출이 5회 연속으로 실패하여, 앱을 다시 시작하거나 모델을 변경할 때까지 하트비트 점검에서 더 이상 요청하지 않습니다. 그동안에는 실패가 이어지는 루틴만 Mixy를 깨웁니다.',
      detail: '503 upstream unavailable',
    });
    assert.equal(localizeSessionNotice({ text: unusable.text }), null, 'uncoded English text is not regex-matched');
  } finally {
    await i18n.changeLanguage('en');
  }
});
