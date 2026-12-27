import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import { createRoot } from 'react-dom/client';
import { JSDOM } from 'jsdom';
import { _runIdleReclaimForTest } from './idle-reclaim.ts';
import { islandUsageSummary, MIN_READ_GAP_MS, useIslandSessionUsage } from './island-session-usage.ts';

globalThis.IS_REACT_ACT_ENVIRONMENT = true;

const LEAD = 'lead-session';

function mountProbe(context) {
  context.mock.timers.enable({ apis: ['setTimeout', 'setInterval', 'Date'], now: 1_000_000 });
  const dom = new JSDOM('<!doctype html><html><body><main></main></body></html>', { url: 'https://mixdog.test/' });
  const original = { window: globalThis.window, document: globalThis.document };
  globalThis.window = dom.window;
  globalThis.document = dom.window.document;
  const root = createRoot(dom.window.document.querySelector('main'));
  context.after(async () => {
    await act(async () => root.unmount());
    dom.window.close();
    globalThis.window = original.window;
    globalThis.document = original.document;
  });
  let latest;
  function Probe({ sessionId = LEAD, cue = '0|', agents = ['agent-a'], open = true, children }) {
    latest = useIslandSessionUsage(sessionId, agents, open, cue);
    return children;
  }
  return {
    render: (props) => act(async () => root.render(React.createElement(Probe, props))),
    value: () => latest,
    window: dom.window,
  };
}

const snapshot = (turns) => ({ sessionId: LEAD, turns });

/** A host whose getSessionUsage answers when the test says so. */
function slowHost(window) {
  const reads = [];
  window.mixdogDesktop = {
    invokeCapability(request) {
      if (request.capability !== 'getSessionUsage') return Promise.resolve({ value: [] });
      reads.push(request);
      return new Promise((resolve, reject) => {
        request.answer = (value) => resolve({ value });
        request.fail = reject;
      });
    },
  };
  return reads;
}

test('an idle reclaim drops remembered usage, not the open panel or its pending answer', async (context) => {
  const { render, value, window } = mountProbe(context);
  const reads = slowHost(window);
  const sessionId = 'idle-usage';
  await render({ sessionId });
  await act(async () => reads[0].answer({ sessionId, turns: 2 }));
  await render({ sessionId, key: 'next' });
  assert.equal(value().turns, 2);
  _runIdleReclaimForTest();
  await act(async () => reads[1].answer({ sessionId, turns: 3 }));
  assert.equal(value().turns, 3);
  await render({ sessionId, key: 'later', open: false });
  assert.equal(value(), null);
});

test('deleted sessions do not pass usage to a new panel through a late ledger read', async (context) => {
  const { render, value, window } = mountProbe(context);
  const reads = slowHost(window);
  const { useSessionPaneSurfaces } = await import('./use-session-pane-surfaces.ts');
  let surfaces;
  function Shell() {
    surfaces = useSessionPaneSurfaces();
    return null;
  }
  const sessionId = 'deleted-usage';
  await render({ sessionId, children: React.createElement(Shell) });
  assert.equal(reads[0].sessionId, sessionId);
  await act(async () => surfaces.releaseDeletedSessionSurfaces(sessionId));
  await act(async () => reads[0].answer({ sessionId, turns: 7 }));
  await render({ sessionId, key: 'replacement', open: false });
  assert.equal(value(), null);
});

test('a failed read keeps the last figures and frees the next one', async (context) => {
  const { render, value, window } = mountProbe(context);
  const reads = slowHost(window);
  await render({});
  await act(async () => reads[0].answer(snapshot(5)));
  await act(async () => context.mock.timers.tick(MIN_READ_GAP_MS));
  await render({ cue: '1|' });
  await act(async () => reads[1].fail(new Error('worker down')));
  assert.equal(value().turns, 5);
  await act(async () => context.mock.timers.tick(MIN_READ_GAP_MS));
  await render({ cue: '2|' });
  assert.equal(reads.length, 3);
});

/** A getSessionUsage snapshot in the ledger's terms. */
const ledger = ({
  turns = 2,
  tokens,
  input = tokens,
  output = 0,
  cacheRead = 0,
  cacheWrite = 0,
  costUsd = 0,
  unpriced = 0,
  unmeasured = 0,
}) => ({
  turns,
  input,
  output,
  cacheRead,
  cacheWrite,
  tokens,
  unmeasuredTurns: unmeasured,
  costUsd,
  costKnownTurns: turns - unpriced,
  costUnpricedTurns: unpriced,
});

const figures = (summary) => ({
  agents: summary.agentTokens,
  hit: summary.cacheHitRate,
  cost: summary.costUsd,
  costFloor: summary.costFloor,
  agentsFloor: summary.agentsFloor,
});

test("the summary is the agents' own usage: the Lead's figures are no part of it", () => {
  const summary = islandUsageSummary(
    {
      ...ledger({ tokens: 9_000, input: 1_000, cacheRead: 8_000, costUsd: 7 }),
      agents: ledger({ tokens: 1_000, input: 800, cacheRead: 200, costUsd: 0.5 }),
    },
    []
  );
  assert.deepEqual(figures(summary), { agents: 1_000, hit: 0.2, cost: 0.5, costFloor: false, agentsFloor: false });
});

test('a turn that made no model call leaves every figure exact', () => {
  // The ledger keeps no usage for a send that reached no model: the turn after it is the only one counted.
  const summary = islandUsageSummary(
    {
      ...ledger({ turns: 0, tokens: 0, input: 0 }),
      agents: ledger({ turns: 1, tokens: 1_000, input: 200, cacheRead: 800, costUsd: 0.5 }),
    },
    []
  );
  assert.deepEqual(figures(summary), { agents: 1_000, hit: 0.8, cost: 0.5, costFloor: false, agentsFloor: false });
  // Agents that made no call have used nothing, exactly: no rate and no cost to show.
  const idle = islandUsageSummary(
    { ...ledger({ tokens: 1_000 }), agents: ledger({ turns: 0, tokens: 0, input: 0 }) },
    []
  );
  assert.deepEqual(figures(idle), { agents: 0, hit: null, cost: null, costFloor: false, agentsFloor: false });
});

test("a call whose usage was never reported keeps the ledger's figures as a floor", () => {
  const measured = { ...ledger({ tokens: 1_000, input: 500, cacheRead: 500, costUsd: 1 }) };
  const missing = islandUsageSummary(
    {
      ...measured,
      agents: ledger({ turns: 3, tokens: 1_000, input: 500, cacheRead: 500, costUsd: 1, unmeasured: 1, unpriced: 1 }),
    },
    []
  );
  // The cost of the priced turns is a floor as well.
  assert.deepEqual(figures(missing), { agents: 1_000, hit: 0.5, cost: 1, costFloor: true, agentsFloor: true });
  // The Lead's unreported call leaves the agents' figures exact.
  const leadOnly = islandUsageSummary(
    {
      ...ledger({ turns: 3, tokens: 1_000, input: 500, cacheRead: 500, unmeasured: 1, unpriced: 1 }),
      agents: measured,
    },
    []
  );
  assert.deepEqual(figures(leadOnly), { agents: 1_000, hit: 0.5, cost: 1, costFloor: false, agentsFloor: false });
  // Agents that measured nothing have no figure.
  const none = islandUsageSummary({ ...measured, agents: ledger({ turns: 1, tokens: 0, unmeasured: 1 }) }, []);
  assert.deepEqual([none.agentTokens, none.cacheHitRate, none.costUsd, none.agentsFloor], [null, null, null, true]);
});

test('a turn without a known price makes the cost a floor; nothing priced is no cost', () => {
  const exact = ledger({ tokens: 1_000, costUsd: 1 });
  const unpriced = islandUsageSummary({ ...exact, agents: ledger({ tokens: 500, costUsd: 0.5, unpriced: 1 }) }, []);
  assert.deepEqual(figures(unpriced), { agents: 500, hit: 0, cost: 0.5, costFloor: true, agentsFloor: false });
  const nothingPriced = islandUsageSummary(
    { ...ledger({ tokens: 1_000, unpriced: 2 }), agents: ledger({ tokens: 500, unpriced: 2 }) },
    []
  );
  assert.deepEqual([nothingPriced.agentTokens, nothingPriced.costUsd], [500, null]);
});

test('an agents aggregate that is a floor still gives the footer every figure it has', () => {
  // The shape of a Lead whose agents made 68 Cursor calls, which report no input or cache usage.
  const lead = ledger({
    turns: 17_228,
    tokens: 4_694_424_182,
    input: 138_338_284,
    output: 17_652_610,
    cacheRead: 4_480_459_593,
    cacheWrite: 57_973_695,
    costUsd: 3_648.2,
  });
  const agents = ledger({
    turns: 121_873,
    tokens: 21_569_478_387,
    input: 606_384_370,
    output: 101_325_598,
    cacheRead: 20_357_163_804,
    cacheWrite: 504_604_615,
    costUsd: 9_931.15,
    unmeasured: 68,
    unpriced: 68,
  });
  const summary = islandUsageSummary(
    {
      ...lead,
      agents,
      sessions: {
        cursor: ledger({ turns: 16, tokens: 8_010, input: 0, output: 8_010, unmeasured: 16, unpriced: 16 }),
        quiet: ledger({ turns: 1, tokens: 0, input: 0, unmeasured: 1, unpriced: 1 }),
        exact: ledger({ tokens: 300 }),
      },
    },
    ['cursor', 'quiet', 'exact']
  );
  const prompt = 606_384_370 + 20_357_163_804 + 504_604_615;
  assert.deepEqual(figures(summary), {
    agents: 21_569_478_387,
    hit: 20_357_163_804 / prompt,
    cost: 9_931.15,
    costFloor: true,
    agentsFloor: true,
  });
  assert.deepEqual(
    [...summary.agentRowTokens],
    [
      ['cursor', 8_010],
      ['exact', 300],
    ]
  );
  assert.deepEqual([...summary.agentRowFloors], ['cursor']);
});

test('before the first answer every figure is unknown', () => {
  const summary = islandUsageSummary(null, ['a']);
  assert.deepEqual(figures(summary), { agents: null, hit: null, cost: null, costFloor: false, agentsFloor: false });
  assert.equal(summary.agentRowTokens.size, 0);
  // An answer without the agents' part has no figure.
  assert.equal(islandUsageSummary(ledger({ tokens: 100 }), []).agentTokens, null);
});
