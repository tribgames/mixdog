import assert from 'node:assert/strict';
import test from 'node:test';
import { installTestDom } from './test-support/test-dom.mjs';

installTestDom(null, { expose: ['navigator', 'Node', 'Element', 'HTMLElement'] });
window.matchMedia = () => ({ matches: false, addEventListener() {}, removeEventListener() {} });

const { formatCompactTokens, sessionUsageTotals, outputTokensPerSecond, totalTokens, usageReadoutText } = await import(
  './composer-usage-readout.tsx'
);

// The readout measures through one canvas context for the whole module: it
// records its font sets and measured texts (7px per character).
const canvas = { sets: [], measured: [] };
{
  const context = {
    _font: '',
    get font() {
      return this._font;
    },
    set font(value) {
      canvas.sets.push(value);
      this._font = value;
    },
    measureText: (text) => {
      canvas.measured.push(text);
      return { width: text.length * 7 };
    },
  };
  const createElement = document.createElement.bind(document);
  document.createElement = (name) => (name === 'canvas' ? { getContext: () => context } : createElement(name));
}

// Session-cumulative totals as the runtime persists them (the speed sums
// already hold only the calls with positive output and positive duration).
const totals = {
  input: 1200,
  cacheRead: 38000,
  cacheWrite: 2100,
  cacheHitShare: 38000 / 41300,
  output: 800,
  speedOutputTokens: 720,
  speedMs: 15000,
};

test('tok/s is the timed output over its time; the cache hit is the conversation’s own, as the core counts it', () => {
  const usage = sessionUsageTotals({ usageReadout: totals });
  assert.equal(outputTokensPerSecond(usage), 48);
  assert.equal(usageReadoutText(usage), '42.1k 48/s 92.0%');
  // Nothing timed: the others stand without it; no cache read: no cache part.
  assert.equal(usageReadoutText({ ...usage, speedMs: 0, speedOutputTokens: 0 }), '42.1k 92.0%');
  assert.equal(usageReadoutText({ ...usage, cacheHitShare: null }), '42.1k 48/s');
  // The sums hold a compaction's summary requests, the rate does not: it is never worked out from them here.
  assert.equal(
    usageReadoutText(sessionUsageTotals({ usageReadout: { ...totals, cacheHitShare: 0.9864 } })),
    '42.1k 48/s 98.6%'
  );
  const rateOf = (cacheHitShare) =>
    usageReadoutText({ ...usage, cacheHitShare })
      .split(' ')
      .at(-1);
  assert.deepEqual([0.9997, 1].map(rateOf), ['99.9%', '100.0%'], 'only a prompt read whole is 100%');
  assert.equal(usageReadoutText(sessionUsageTotals({})), null);
  assert.equal(outputTokensPerSecond(null), null);
});

test('total tokens sum input, cache read, cache write and output; compact like 12.3k / 1.2M', () => {
  assert.equal(totalTokens(sessionUsageTotals({ usageReadout: totals })), 42100);
  assert.equal(totalTokens(null), null);
  assert.equal(totalTokens(sessionUsageTotals({ usageReadout: { input: 0, output: 0 } })), null);
  // A record saved before the output sum existed shows no total, not a short one.
  const legacy = sessionUsageTotals({ usageReadout: { ...totals, output: undefined } });
  assert.equal(totalTokens(legacy), null);
  assert.equal(usageReadoutText(legacy), '48/s 92.0%');
  const cases = [
    [0, '0'],
    [842, '842'],
    [999, '999'],
    [1000, '1k'],
    [12_345, '12.3k'],
    [999_949, '999.9k'],
    [999_950, '1M'],
    [1_200_000, '1.2M'],
    [1_234_567_890, '1.2B'],
  ];
  for (const [value, text] of cases) assert.equal(formatCompactTokens(value), text, String(value));
  assert.equal(
    usageReadoutText(
      sessionUsageTotals({
        usageReadout: { input: 700_000, cacheRead: 400_000, cacheHitShare: 4 / 11, output: 100_000 },
      })
    ),
    '1.2M 36.4%'
  );
});
