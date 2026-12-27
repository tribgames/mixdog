import assert from 'node:assert/strict';
import test from 'node:test';
import { installTestDom } from './test-support/test-dom.mjs';

const { restore } = installTestDom(null, { expose: ['HTMLElement'] });
test.after(() => restore());
window.matchMedia = () => ({ matches: false, addEventListener() {}, removeEventListener() {} });

const { default: React, act } = await import('react');
const { createRoot } = await import('react-dom/client');
const { sessionCostItem, sessionCostOf, useSessionCost } = await import('./session-ledger-cost.ts');

const answer = (costUsd, more = {}) => ({ turns: 4, costUsd, costUnpricedTurns: 0, unmeasuredTurns: 0, ...more });

test('the cost is the priced requests’, its tooltip telling a lower bound, and none when nothing is priced', () => {
  assert.deepEqual(sessionCostOf(answer(2207.4)), { usd: 2207.4, floor: false });
  assert.deepEqual(sessionCostOf(answer(2, { costUnpricedTurns: 1 })), { usd: 2, floor: true });
  assert.deepEqual(sessionCostOf(answer(2, { unmeasuredTurns: 1 })), { usd: 2, floor: true });
  for (const nothing of [null, answer(0), answer(0, { costUnpricedTurns: 4 })])
    assert.equal(sessionCostOf(nothing), null);

  assert.equal(sessionCostItem(null), null);
  const exact = sessionCostItem({ usd: 2207.4, floor: false });
  assert.deepEqual([exact.text, exact.label], ['$2,207.40', '$2,207.40 est. cost']);
  assert.match(sessionCostItem({ usd: 2, floor: true }).label, /^\$2\.00 est\. cost\n.*lower bound/);
});

test('readers of one session share a read, asked again when a request of it moved its totals', async (t) => {
  t.mock.timers.enable({ apis: ['Date', 'setTimeout'], now: 1_800_000_000_000 });
  let cost = 1;
  let fails = false;
  let reads = 0;
  window.mixdogDesktop = {
    invokeCapability: async () => {
      reads += 1;
      if (fails) throw new Error('the ledger is being built');
      return { value: answer(cost) };
    },
  };
  const shown = {};
  function Reader({ name, output, live, work }) {
    shown[name] =
      useSessionCost('s1', { stats: { usageReadout: { output }, costUsd: 99 }, ...work }, live)?.usd ?? null;
    return null;
  }
  const root = createRoot(document.createElement('div'));
  t.after(() => act(async () => root.unmount()));
  const render = (output, live = true, work = {}) =>
    act(async () =>
      root.render(['a', 'b'].map((name) => React.createElement(Reader, { key: name, name, output, live, work })))
    );
  await render(10);
  assert.deepEqual([shown, reads], [{ a: 1, b: 1 }, 1]);

  cost = 2;
  await render(20);
  await render(30);
  assert.deepEqual([shown.a, reads], [1, 1], 'inside the bound one follow-up waits');
  await act(async () => t.mock.timers.tick(4_000));
  assert.deepEqual([shown, reads], [{ a: 2, b: 2 }, 2]);

  fails = true;
  await render(40);
  await act(async () => t.mock.timers.tick(4_000));
  await act(async () => t.mock.timers.tick(60_000));
  assert.deepEqual([shown.a, reads], [2, 3], 'a failed read keeps the figure and is not repeated by itself');

  fails = false;
  cost = 3;
  await render(50, false);
  assert.equal(reads, 3, 'a reader that waits for the turn to settle asks nothing');
  await render(50);
  assert.deepEqual([shown.a, reads], [3, 4]);

  // A turn aborted, or a compaction done, before the next read may start: billed, and no total of the readout moved.
  for (const work of [{ busy: true }, { commandBusy: true }]) {
    await act(async () => t.mock.timers.tick(4_000));
    cost += 1;
    const before = reads;
    await render(50, true, work);
    await render(50);
    await act(async () => t.mock.timers.tick(4_000));
    assert.deepEqual([shown.a, reads - before], [cost, 2]);
  }

  // Work that ran while no reader was active, or none was there, is told by no total either.
  const away = [
    async () => {
      await render(50, false);
      await render(50, false, { busy: true });
      await render(50, false);
    },
    () => act(async () => root.render(null)),
  ];
  for (const leave of away) {
    await leave();
    await act(async () => t.mock.timers.tick(4_000));
    cost += 1;
    const before = reads;
    await render(50);
    await act(async () => t.mock.timers.tick(4_000));
    assert.deepEqual([shown.a, shown.b, reads - before], [cost, cost, 1]);
  }
});
