import assert from 'node:assert/strict';
import test from 'node:test';
import { formatCompactElapsed, formatElapsed } from './text-format.ts';
import { uiTimeUnit } from './ui-format.ts';

test('the standard form names seconds, zero-pads seconds once minutes show, and adds hours and days', () => {
  assert.equal(formatElapsed(0), '');
  assert.equal(formatElapsed(999), '');
  assert.equal(formatElapsed(5_000), '5s');
  assert.equal(formatElapsed(53_900), '53s');
  assert.equal(formatElapsed(60_000), '1m');
  assert.equal(formatElapsed(65_000), '1m 05s');
  assert.equal(formatElapsed(600_000), '10m');
  assert.equal(formatElapsed(3_599_999), '59m 59s');
  assert.equal(formatElapsed(3_600_000), '1h');
  assert.equal(formatElapsed(3_601_000), '1h 00m 01s');
  assert.equal(formatElapsed(3_660_000), '1h 01m');
  assert.equal(formatElapsed(3_725_000), '1h 02m 05s');
  assert.equal(formatElapsed(86_400_000), '1d');
  assert.equal(formatElapsed(273_600_000), '3d 04h');
  assert.equal(formatElapsed(259_500_000), '3d 00h 05m');
});

test('the compact form reads m:ss, h:mm:ss past an hour, and 0:00 under a second', () => {
  assert.equal(formatCompactElapsed(0), '0:00');
  assert.equal(formatCompactElapsed(999), '0:00');
  assert.equal(formatCompactElapsed(5_000), '0:05');
  assert.equal(formatCompactElapsed(65_900), '1:05');
  assert.equal(formatCompactElapsed(3_599_000), '59:59');
  assert.equal(formatCompactElapsed(3_725_000), '1:02:05');
  assert.equal(formatCompactElapsed(36_000_000), '10:00:00');
  assert.equal(formatCompactElapsed(-5_000), '0:00');
  assert.equal(formatCompactElapsed(Number.NaN), '0:00');
});

test('zero padding follows the active locale unit style', async () => {
  const { default: i18next } = await import('./i18n.ts');
  // Unit words come from the runtime's CLDR data (e.g. de "2 Std." or "2h"),
  // so the expectation is composed from the locale's own unit formatter.
  const previous = i18next.language;
  try {
    for (const language of ['ko', 'zh-CN', 'de', 'fr', 'ru']) {
      await i18next.changeLanguage(language);
      const text = formatElapsed(7_389_000);
      assert.equal(
        text,
        [uiTimeUnit(2, 'hour'), uiTimeUnit(3, 'minute', true), uiTimeUnit(9, 'second', true)].join(' '),
        language
      );
      assert.match(text, /03\D+09/, language);
    }
  } finally {
    await i18next.changeLanguage(previous);
  }
});
