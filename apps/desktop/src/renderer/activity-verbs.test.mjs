import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import i18n, { SUPPORTED_UI_LANGUAGES } from './i18n';
import {
  LOCALIZED_ACTIVITY_VERBS,
  activityVerb,
  activityVerbPool,
  reconnectActivityVerb,
  thinkingEffortLabel,
} from './activity-verbs';
import { SPINNER_VERBS } from '../../../../src/tui/spinner-verbs.mjs';

const MODES = [
  'requesting',
  'thinking',
  'tool-use',
  'tool-input',
  'responding',
  'compacting',
  'auto-clear',
  'resuming',
  'task-wait',
  'model-thinking',
  'reconnecting',
  'stopping',
];
const RUNTIME_VERBS = [
  '',
  'Working',
  'Reconnecting... 2/3',
  'Connection lost · retry 1/3 in 15s',
  'Rate-limited — waiting ~12s for the provider window',
  'Sign-in expired — switching to the next account',
  'Waiting for the local model',
];
const NON_LATIN = new Set(['ko', 'ja', 'ru', 'zh-CN', 'zh-TW']);
const catalog = (language) => JSON.parse(readFileSync(new URL(`./locales/${language}.json`, import.meta.url), 'utf8'));

async function switchLanguage(language) {
  if (language !== 'en') i18n.addResourceBundle(language, 'translation', catalog(language));
  await i18n.changeLanguage(language);
}

test('every localized spinner key exists in all 11 locales', () => {
  const keys = [
    ...LOCALIZED_ACTIVITY_VERBS,
    'Working',
    'Reconnecting…',
    'Reconnecting… {{attempt}} · retry in {{time}}',
    'Waiting on the provider’s request limit…',
    'Waiting on the provider’s request limit… {{attempt}} · retry in {{time}}',
    'Provider overloaded…',
    'Provider server error…',
    'Provider rejected the sign-in…',
    'Safety filter refused the reply…',
    'No response from the provider yet…',
    'Provider stopped sending data…',
    'retry in {{time}}',
    'Compacting conversation',
    'Auto-clearing conversation',
    'Resuming conversation',
    'Waiting for tasks',
    'Waiting for response',
    'No new response',
    'Model thinking',
    'model thinking',
    'Thinking (spinner)',
    'Stopping…',
  ];
  for (const { value: language } of SUPPORTED_UI_LANGUAGES) {
    if (language === 'en') continue;
    const entries = catalog(language);
    for (const key of keys) assert.ok(String(entries[key] || '').trim(), `${language}/${key}`);
  }
});

test('a stopping turn names the stop, whatever the turn was doing', async () => {
  await switchLanguage('en');
  for (const now of [0, 31_000, 400_000]) {
    assert.equal(
      activityVerb({ mode: 'stopping', runtimeVerb: 'Working', anchor: 1_000, now: 1_000 + now }),
      'Stopping…'
    );
  }
});

test('non-English UI never yields an English verb in any mode', async () => {
  try {
    for (const { value: language } of SUPPORTED_UI_LANGUAGES) {
      if (language === 'en') continue;
      await switchLanguage(language);
      for (const mode of MODES) {
        for (const runtimeVerb of RUNTIME_VERBS) {
          for (const now of [0, 31_000, 95_000, 400_000]) {
            const verb = activityVerb({ mode, runtimeVerb, anchor: 1_000, now: 1_000 + now });
            assert.ok(verb.trim(), `${language}/${mode}`);
            if (NON_LATIN.has(language))
              assert.doesNotMatch(verb, /[A-Za-z]/, `${language}/${mode}/${runtimeVerb}: ${verb}`);
            else assert.ok(!SPINNER_VERBS.includes(verb), `${language}/${mode}: ${verb}`);
          }
        }
      }
      const label = thinkingEffortLabel('');
      if (NON_LATIN.has(language)) assert.doesNotMatch(label, /[A-Za-z]/, `${language}: ${label}`);
    }
  } finally {
    await i18n.changeLanguage('en');
  }
});

test('the verb pool follows the active language and updates on a switch', async () => {
  try {
    await i18n.changeLanguage('en');
    assert.equal(activityVerbPool(), SPINNER_VERBS);
    assert.equal(thinkingEffortLabel('High'), 'Thinking (High)');
    await switchLanguage('ko');
    assert.equal(activityVerbPool(), LOCALIZED_ACTIVITY_VERBS);
  } finally {
    await i18n.changeLanguage('en');
  }
});

test('reconnect text keeps English as authored and localizes the counter and an advised wait', async () => {
  try {
    await i18n.changeLanguage('en');
    assert.equal(reconnectActivityVerb('Connection lost · retry 1/3 in 15s'), 'Connection lost · retry 1/3 in 15s');
    await switchLanguage('ko');
    assert.equal(reconnectActivityVerb('Reconnecting... 2/3'), `${catalog('ko')['Reconnecting…']} 2/3`);
    assert.equal(
      reconnectActivityVerb('Connection interrupted · retry 1/5 in 210s'),
      '다시 연결 중… 1/5 · 3분 30초 후 재시도'
    );
    assert.equal(
      reconnectActivityVerb('Rate limited by the provider · retry 9/10 in 5s'),
      '요청 한도 초과로 대기 중… 9/10 · 5초 후 재시도'
    );
  } finally {
    await i18n.changeLanguage('en');
  }
});

test('each retry reason has its own wording and only a lost connection says reconnecting', async () => {
  try {
    await switchLanguage('ko');
    const reconnecting = catalog('ko')['Reconnecting…'];
    const reasons = {
      'Provider overloaded': '프로바이더 혼잡으로 대기 중… 2/5 · 15초 후 재시도',
      'Provider server error': '프로바이더 서버 오류… 2/5 · 15초 후 재시도',
      'Provider rejected the sign-in': '프로바이더 로그인 거부됨… 2/5 · 15초 후 재시도',
      'No progress 10m': '프로바이더 응답 끊김… 2/5 · 15초 후 재시도',
      'No first response 30s': '프로바이더 응답 대기 중… 2/5 · 15초 후 재시도',
      'Connection interrupted': '다시 연결 중… 2/5 · 15초 후 재시도',
    };
    for (const [reason, expected] of Object.entries(reasons)) {
      const verb = reconnectActivityVerb(`${reason} · retry 2/5 in 15s`);
      assert.equal(verb, expected, reason);
      assert.equal(verb.startsWith(reconnecting), reason === 'Connection interrupted', reason);
    }
  } finally {
    await i18n.changeLanguage('en');
  }
});

test('a retry after a safety-filter refusal reads as a refusal, not a lost connection', async () => {
  try {
    await switchLanguage('ko');
    const verb = reconnectActivityVerb('Safety filter refused the reply · retry 1/3 in 2s');
    assert.equal(verb, '안전 정책으로 응답 거부됨… 1/3 · 2초 후 재시도');
    assert.ok(!verb.includes(catalog('ko')['Reconnecting…']));
  } finally {
    await i18n.changeLanguage('en');
  }
});

test('a retry with no end shows the attempt number alone', async () => {
  try {
    await switchLanguage('ko');
    assert.equal(reconnectActivityVerb('Connection interrupted · retry 7 in 60s'), '다시 연결 중… 7 · 1분 후 재시도');
  } finally {
    await i18n.changeLanguage('en');
  }
});

test('a reconnect countdown anchors to the local clock whatever the runtime clock skew', async () => {
  try {
    await switchLanguage('ko');
    const published = 'Connection interrupted · retry 1/5 in 210s';
    const runtimeRetryAt = 9_000_000 + 210_000;
    for (const skew of [0, -300_000, 300_000]) {
      const start = 9_000_000 + skew;
      const retryKey = `${runtimeRetryAt}:${skew}`;
      const paint = (now, language) =>
        activityVerb({
          mode: 'reconnecting',
          runtimeVerb: published,
          retryKey,
          retryInMs: 210_000,
          anchor: 1,
          now,
          language,
        });
      assert.equal(paint(start), '다시 연결 중… 1/5 · 3분 30초 후 재시도', `skew ${skew}`);
      assert.equal(paint(start + 1_000), '다시 연결 중… 1/5 · 3분 29초 후 재시도', `skew ${skew}`);
      assert.equal(paint(start + 150_000), '다시 연결 중… 1/5 · 1분 후 재시도', `skew ${skew}`);
      assert.equal(paint(start + 205_500), '다시 연결 중… 1/5 · 5초 후 재시도', `skew ${skew}`);
      assert.equal(paint(start + 210_001), `${catalog('ko')['Reconnecting…']} 1/5`, `skew ${skew}`);
    }
  } finally {
    await i18n.changeLanguage('en');
  }
});

test('a later publication of the same retry keeps its anchor', async () => {
  try {
    await switchLanguage('ko');
    const published = 'Connection interrupted · retry 1/5 in 210s';
    const late = (now, retryInMs) =>
      activityVerb({ mode: 'reconnecting', runtimeVerb: published, retryKey: 'late', retryInMs, anchor: 1, now });
    assert.equal(late(100_000, 60_000), '다시 연결 중… 1/5 · 1분 후 재시도');
    assert.equal(late(101_000, 59_000), '다시 연결 중… 1/5 · 59초 후 재시도');
  } finally {
    await i18n.changeLanguage('en');
  }
});

test('English reconnect text recounts the wait locally', async () => {
  try {
    await i18n.changeLanguage('en');
    const published = 'Rate limited by the provider · retry 1/5 in 210s';
    const english = (now) =>
      activityVerb({
        mode: 'reconnecting',
        runtimeVerb: published,
        retryKey: 'en',
        retryInMs: 210_000,
        anchor: 1,
        now,
      });
    assert.equal(english(1_000), 'Rate limited by the provider · retry 1/5 in 3m 30s');
    assert.equal(english(2_000), 'Rate limited by the provider · retry 1/5 in 3m 29s');
    assert.equal(english(181_000), 'Rate limited by the provider · retry 1/5 in 30s');
    assert.equal(english(211_000), 'Rate limited by the provider · retry 1/5');
  } finally {
    await i18n.changeLanguage('en');
  }
});

test('state-mode verbs follow the active language and never come from the pool', async () => {
  try {
    await switchLanguage('ja');
    assert.equal(activityVerb({ mode: 'resuming', anchor: 1, now: 1 }), catalog('ja')['Resuming conversation']);
    assert.equal(activityVerb({ mode: 'model-thinking', anchor: 1, now: 1 }), catalog('ja')['Model thinking']);
    i18n.addResourceBundle('de', 'translation', catalog('de'));
    await i18n.changeLanguage('de');
    assert.equal(activityVerb({ mode: 'model-thinking', anchor: 1, now: 400_000 }), 'Modell denkt nach');
    await i18n.changeLanguage('en');
    assert.equal(activityVerbPool(), SPINNER_VERBS);
    assert.equal(activityVerb({ mode: 'compacting', anchor: 1, now: 1 }), 'Compacting conversation');
    assert.equal(activityVerb({ mode: 'model-thinking', anchor: 1, now: 1 }), 'Model thinking');
  } finally {
    await i18n.changeLanguage('en');
  }
});

test('a structured first retry shows nothing: the band keeps its working verb', async () => {
  try {
    for (const language of ['en', 'ko']) {
      await switchLanguage(language);
      const verb = activityVerb({
        mode: 'reconnecting',
        runtimeVerb: 'Provider overloaded · retry 1/5 in 15s',
        retry: { reasonClass: 'overloaded', attempt: 1, max: 5 },
        retryKey: 'first',
        retryInMs: 15_000,
        anchor: 1_000,
        now: 1_000,
      });
      assert.equal(verb, activityVerb({ mode: 'requesting', anchor: 1_000, now: 1_000 }), language);
    }
  } finally {
    await i18n.changeLanguage('en');
  }
});

test('from the second retry the status is worded from its fields, never from the engine line', async () => {
  try {
    await i18n.changeLanguage('en');
    const paint = (retry, retryInMs, runtimeVerb = 'unrelated engine words') =>
      activityVerb({
        mode: 'reconnecting',
        runtimeVerb,
        retry,
        retryKey: `k:${retry.reasonClass}`,
        retryInMs,
        anchor: 1,
        now: 5_000,
      });
    assert.equal(
      paint({ reasonClass: 'overloaded', attempt: 2, max: 5 }, 15_000),
      'Provider overloaded… 2/5 · retry in 15s'
    );
    assert.equal(paint({ reasonClass: 'stalled', attempt: 7, max: null }, 0), 'Provider stopped sending data… 7');
    assert.equal(paint({ reasonClass: 'other', attempt: 3, max: 3 }, 2_000), 'Reconnecting… 3/3 · retry in 2s');
    assert.equal(
      paint({ reasonClass: 'server_error', attempt: 2, max: 5 }, 125_000),
      'Provider server error… 2/5 · retry in 2m 05s'
    );
    await switchLanguage('ko');
    assert.equal(
      paint({ reasonClass: 'rate_limited', attempt: 2, max: 10 }, 5_000),
      '요청 한도 초과로 대기 중… 2/10 · 5초 후 재시도'
    );
  } finally {
    await i18n.changeLanguage('en');
  }
});

test('every retry still waiting keeps its countdown anchor, however many are tracked', () => {
  const text = 'Rate limited · retry 1/5 in 100s';
  const paint = (retryKey, now) => reconnectActivityVerb(text, 'en', { retryKey, retryInMs: 100_000, now });
  assert.equal(paint('kept-0', 0), 'Rate limited · retry 1/5 in 1m 40s');
  for (let index = 1; index < 40; index += 1) paint(`kept-${index}`, 0);
  // Revisiting the first retry counts down from its first sighting, not from the full wait again.
  assert.equal(paint('kept-0', 40_000), 'Rate limited · retry 1/5 in 1m');
  // A retry whose wait ended is dropped once another is read, so its key can anchor afresh.
  paint('kept-1', 101_000);
  assert.equal(paint('kept-0', 102_000), 'Rate limited · retry 1/5 in 1m 40s');
});

test('stalled response verbs localize approved states, keep non-stalled phases ordinary, and yield to priority modes', async () => {
  const verb = (mode, response, extra = {}) => activityVerb({ mode, response, anchor: 1, now: 1, ...extra });
  const waiting = { phase: 'waiting' };
  const quiet = { phase: 'quiet', elapsedMs: 45_000 };
  try {
    await switchLanguage('ko');
    assert.equal(verb('model-thinking', waiting), '응답 대기 중');
    assert.equal(verb('requesting', waiting), '응답 대기 중');
    assert.equal(verb('responding', quiet), '새 응답 없음');
    assert.equal(verb('responding', { phase: 'quiet', elapsedMs: 46_000 }), '새 응답 없음');
    assert.equal(verb('requesting', { phase: 'thinking', elapsedMs: 134_000 }), verb('requesting'));
    assert.equal(verb('requesting', { phase: 'streaming', elapsedMs: 5_000 }), verb('requesting'));
    assert.equal(verb('model-thinking', { phase: 'thinking', elapsedMs: 134_000 }), catalog('ko')['Model thinking']);
    assert.equal(verb('model-thinking', { phase: 'streaming', elapsedMs: 5_000 }), catalog('ko')['Model thinking']);
    for (const { value: language } of SUPPORTED_UI_LANGUAGES) {
      if (!NON_LATIN.has(language)) continue;
      await switchLanguage(language);
      for (const response of [waiting, quiet]) {
        assert.doesNotMatch(verb('requesting', response), /[A-Za-z]/, `${language}/${response.phase}`);
      }
    }
    await switchLanguage('en');
    assert.equal(verb('requesting', waiting), 'Waiting for response');
    assert.equal(verb('responding', { phase: 'quiet', elapsedMs: 200 }), 'No new response');
    assert.equal(verb('stopping', waiting), 'Stopping…');
    assert.equal(verb('compacting', waiting), 'Compacting conversation');
    assert.equal(verb('task-wait', waiting), 'Waiting for tasks');
    assert.equal(verb('tool-use', waiting), verb('tool-use'));
    assert.equal(
      verb('reconnecting', waiting, { retry: { reasonClass: 'overloaded', attempt: 1, max: 5 }, retryKey: 'r1' }),
      verb('requesting')
    );
  } finally {
    await i18n.changeLanguage('en');
  }
});
