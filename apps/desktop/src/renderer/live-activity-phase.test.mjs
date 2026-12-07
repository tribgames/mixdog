import assert from 'node:assert/strict';
import test, { after, mock } from 'node:test';
import React, { act } from 'react';
import { installTestDom } from './test-support/test-dom.mjs';

const { restore } = installTestDom(null);
after(restore);
const { createRoot } = await import('react-dom/client');
const { ENTERED_ACTIVITY_TURN_LIMIT, LiveActivity } = await import('./transcript-status.tsx');
const { BandDividerContext } = await import('./transcript-primitives.tsx');
const { appendLiveTranscriptRows, projectSettledTranscriptRows, submissionIdentity } = await import(
  './transcript-rows.ts'
);

// Fake setTimeout and Date so the phase pacing is driven by ticks, not real sleeps.
const sleep = async (ms) => mock.timers.tick(ms);
const fakeClock = (t) => {
  mock.timers.enable({ apis: ['setTimeout', 'Date'], now: 1_000_000 });
  t.after(() => mock.timers.reset());
};

function mount(t) {
  const host = document.createElement('div');
  document.body.append(host);
  const root = createRoot(host);
  t.after(() => act(async () => root.unmount()));
  const render = (props) => act(async () => root.render(React.createElement(LiveActivity, props)));
  return { host, root, render };
}

const spinner = (fields) => ({ spinner: { active: true, startedAt: Date.now() - 2_000, ...fields } });

test('a new phase paints after 150 ms, once the painted one stood 650 ms', async (t) => {
  fakeClock(t);
  const { host, render } = mount(t);
  const mode = () => host.querySelector('.live-activity')?.getAttribute('data-mode') ?? null;
  await render({ snapshot: spinner({ mode: 'compacting' }) });
  assert.equal(mode(), 'compacting', 'the first phase paints at once');
  await render({ snapshot: spinner({ mode: 'tool-use' }) });
  assert.equal(mode(), 'compacting', 'a switch waits');
  await act(async () => sleep(400));
  assert.equal(mode(), 'compacting', 'the painted phase stands 650 ms');
  await act(async () => sleep(350));
  assert.equal(mode(), 'tool-use', 'then the new phase paints');
  // A phase one publication long never paints.
  await act(async () => sleep(700));
  await render({ snapshot: spinner({ mode: 'thinking' }) });
  await render({ snapshot: spinner({ mode: 'tool-use' }) });
  await act(async () => sleep(250));
  assert.equal(mode(), 'tool-use', 'the brief phase was skipped');
  // After the dwell, a switch takes only the 150 ms delay.
  await render({ snapshot: spinner({ mode: 'thinking' }) });
  await act(async () => sleep(100));
  assert.equal(mode(), 'tool-use');
  await act(async () => sleep(120));
  assert.equal(mode(), 'thinking');
});

test('a task wait paints as waiting for tasks, and the working verb returns once it settles', async (t) => {
  fakeClock(t);
  const { host, render } = mount(t);
  const band = () => host.querySelector('.live-activity');
  await render({ snapshot: spinner({ mode: 'tool-use' }) });
  await act(async () => sleep(700));
  await render({ snapshot: spinner({ mode: 'task-wait' }) });
  await act(async () => sleep(200));
  assert.equal(band()?.getAttribute('data-mode'), 'task-wait');
  assert.match(band()?.textContent ?? '', /Waiting for tasks/);
  await act(async () => sleep(700));
  await render({ snapshot: spinner({ mode: 'tool-use' }) });
  await act(async () => sleep(200));
  assert.equal(band()?.getAttribute('data-mode'), 'tool-use');
  assert.doesNotMatch(band()?.textContent ?? '', /Waiting for tasks/);
});

test('a phase withdrawn before it paints never paints later; the painted phase stays', async (t) => {
  fakeClock(t);
  const { host, render } = mount(t);
  const mode = () => host.querySelector('.live-activity')?.getAttribute('data-mode') ?? null;
  await render({ snapshot: spinner({ mode: 'compacting' }) });
  await render({ snapshot: spinner({ mode: 'tool-use' }) });
  await render({ snapshot: {} });
  await act(async () => sleep(900));
  assert.equal(mode(), 'compacting', 'the withdrawn phase did not paint');
  await render({ snapshot: spinner({ mode: 'thinking' }) });
  await render({ snapshot: { commandStatus: { active: true, mode: 'resuming', startedAt: Date.now() } } });
  await act(async () => sleep(900));
  assert.equal(mode(), 'compacting', 'a resume cancels the pending phase too');
});

test('with no phase published, the last painted phase holds while the turn works', async (t) => {
  fakeClock(t);
  const { host, render } = mount(t);
  const mode = () => host.querySelector('.live-activity')?.getAttribute('data-mode') ?? null;
  await render({ snapshot: spinner({ mode: 'compacting' }) });
  await render({ snapshot: {} });
  await act(async () => sleep(900));
  assert.equal(mode(), 'compacting', 'held through the gap');
  await render({ snapshot: { commandStatus: { active: true, mode: 'resuming', startedAt: Date.now() } } });
  await act(async () => sleep(900));
  assert.equal(mode(), 'compacting', 'a resume mid-turn does not blank the band');
  const fresh = mount(t);
  await fresh.render({ snapshot: { commandStatus: { active: true, mode: 'resuming', startedAt: Date.now() } } });
  assert.equal(fresh.host.querySelector('.live-activity'), null, 'a resume with nothing painted paints nothing');
});

test('a stop the core accepted paints stopping at once and through later phases, and goes with the flag', async (t) => {
  fakeClock(t);
  const { host, render } = mount(t);
  const band = () => host.querySelector('.live-activity');
  await render({ snapshot: spinner({ mode: 'tool-use' }) });
  await render({ snapshot: spinner({ mode: 'tool-use', stopping: true }) });
  assert.equal(band()?.getAttribute('data-mode'), 'stopping', 'no wait for the phase pacing');
  assert.match(band()?.textContent ?? '', /Stopping…/);
  // The tool that ignores the abort goes on reporting phases.
  await render({ snapshot: spinner({ mode: 'requesting', stopping: true }) });
  await act(async () => sleep(900));
  assert.equal(band()?.getAttribute('data-mode'), 'stopping');
  await render({ snapshot: spinner({ mode: 'requesting' }) });
  assert.equal(
    band()?.getAttribute('data-mode'),
    'requesting',
    'nothing of the stop is left once the core withdraws it'
  );
  assert.doesNotMatch(band()?.textContent ?? '', /Stopping/);
});

test('the compacting state ends in the render its divider stands above the band', async (t) => {
  fakeClock(t);
  const { host, root } = mount(t);
  const render = (divider, props) =>
    act(async () =>
      root.render(
        React.createElement(BandDividerContext.Provider, { value: divider }, React.createElement(LiveActivity, props))
      )
    );
  const band = () => host.querySelector('.live-activity');
  // An earlier compaction's divider above the band says nothing about this one.
  await render('divider:k0', { snapshot: spinner({ mode: 'compacting' }) });
  assert.match(band()?.textContent ?? '', /Compacting conversation/);
  // The divider lands before the runtime reports the next phase.
  await render('divider:k1', { snapshot: spinner({ mode: 'compacting' }) });
  assert.doesNotMatch(band()?.textContent ?? '', /Compacting conversation/);
  assert.notEqual(band()?.getAttribute('data-mode'), 'compacting');
  await render('divider:k1', { snapshot: spinner({ mode: 'requesting' }) });
  assert.equal(band()?.getAttribute('data-mode'), 'requesting');
  // The next phase and the divider in one render: the painted phase does not dwell.
  const other = mount(t);
  const renderOther = (divider, props) =>
    act(async () =>
      other.root.render(
        React.createElement(BandDividerContext.Provider, { value: divider }, React.createElement(LiveActivity, props))
      )
    );
  await renderOther('', { snapshot: spinner({ mode: 'compacting' }) });
  await renderOther('divider:k1', { snapshot: spinner({ mode: 'tool-use' }) });
  assert.equal(other.host.querySelector('.live-activity')?.getAttribute('data-mode'), 'tool-use');
});

test('the entrance plays once per turn, not again when the band remounts', async (t) => {
  const animated = (host) => host.querySelector('.live-activity-status')?.getAttribute('data-animate') === 'true';
  const props = (turnKey) => ({
    snapshot: { sessionId: 'enter-s', ...spinner({ mode: 'requesting', startedAt: Date.now() + 5_000 }) },
    turnKey,
  });
  const first = mount(t);
  await first.render(props('enter-t'));
  assert.equal(animated(first.host), true, 'work that starts on screen enters');
  await act(async () => first.root.unmount());
  const again = mount(t);
  await again.render(props('enter-t'));
  assert.equal(animated(again.host), false, 'a remount of the same turn does not replay it');
  const next = mount(t);
  await next.render(props('enter-next'));
  assert.equal(animated(next.host), true, 'the next turn enters');
});

test('the record of entered turns keeps the most recent ones; a working turn stays in it', async (t) => {
  const animated = (host) => host.querySelector('.live-activity-status')?.getAttribute('data-animate') === 'true';
  const props = (turnKey) => ({
    snapshot: { sessionId: 'bound-s', ...spinner({ mode: 'requesting', startedAt: Date.now() + 5_000 }) },
    turnKey,
  });
  const old = mount(t);
  await old.render(props('old'));
  await act(async () => old.root.unmount());
  const working = mount(t);
  await working.render(props('working'));
  for (let index = 0; index < ENTERED_ACTIVITY_TURN_LIMIT; index += 1) {
    const other = document.createElement('div');
    const root = createRoot(other);
    await act(async () => root.render(React.createElement(LiveActivity, props(`other-${index}`))));
    await act(async () => root.unmount());
    // The working band commits again as it ticks.
    if (index % 32 === 31) await working.render(props('working'));
  }
  const oldAgain = mount(t);
  await oldAgain.render(props('old'));
  assert.equal(animated(oldAgain.host), true, 'a turn past the bound is forgotten');
  const workingAgain = mount(t);
  await workingAgain.render(props('working'));
  assert.equal(animated(workingAgain.host), false, 'the working turn does not replay');
});

test('hard state-machine phase transitions switch immediately without dwell delay', async (t) => {
  fakeClock(t);
  const { host, render } = mount(t);
  const mode = () => host.querySelector('.live-activity')?.getAttribute('data-mode') ?? null;
  await render({ snapshot: spinner({ mode: 'requesting' }) });
  assert.equal(mode(), 'requesting');
  await render({ snapshot: spinner({ mode: 'thinking' }) });
  assert.equal(mode(), 'thinking', 'requesting -> thinking lands immediately');
  await render({ snapshot: spinner({ mode: 'tool-use' }) });
  assert.equal(mode(), 'tool-use', 'thinking -> tool-use lands immediately');
  await render({ snapshot: spinner({ mode: 'responding' }) });
  assert.equal(mode(), 'responding', 'tool-use -> responding lands immediately');
  await render({ snapshot: spinner({ mode: 'tool-use' }) });
  assert.equal(mode(), 'tool-use', 'responding -> tool-use lands immediately');
});

test('LiveActivity stays mounted throughout an active turn and isolates reasoning disclosure', async (t) => {
  fakeClock(t);
  const { host, render } = mount(t);
  await render({ snapshot: { busy: true } });
  assert.ok(host.querySelector('.live-activity'), 'busy turn keeps status row mounted even without spinner');
  await render({ snapshot: { busy: true, commandStatus: { active: true, mode: 'resuming' } } });
  assert.ok(host.querySelector('.live-activity'), 'busy turn never collapses to null on resuming commandStatus');
  await render({
    snapshot: { busy: true, thinking: { publicSummary: 'Checking the layout math' }, ...spinner({ mode: 'thinking' }) },
  });
  const reasoningSlot = host.querySelector('.live-activity-reasoning[data-slot="live-activity-reasoning"]');
  assert.ok(reasoningSlot, 'reasoning disclosure mounts in its isolated overlay container');
  assert.ok(reasoningSlot.querySelector('details.thinking-disclosure'), 'details lives inside the isolated container');
  assert.equal(
    host.querySelector('.live-activity-status details.thinking-disclosure'),
    null,
    'status row remains status-only'
  );
});

test('a queued turn on a reused Thinking row resets its live clock instead of inheriting the prior turn', async (t) => {
  fakeClock(t);
  const host = document.createElement('div');
  document.body.append(host);
  const root = createRoot(host);
  t.after(() => act(async () => root.unmount()));

  const project = (items, turnKeys) =>
    projectSettledTranscriptRows({ sessionKey: 's', items, turnKeys, failedTurns: new Set() });
  const renderThinking = (row, snapshot, optimisticStartedAt = 0) =>
    act(async () =>
      root.render(
        React.createElement(LiveActivity, {
          key: row.key,
          snapshot,
          optimisticStartedAt,
          turnKey: submissionIdentity(row.turnKey),
        })
      )
    );
  const meta = () => host.querySelector('.live-activity-meta')?.textContent ?? '';

  // Turn 1 starts optimistically at t=1_000_000; its spinner arrives 1s later and keeps the submit-time head start.
  const t1Submit = Date.now();
  const pending1 = [{ kind: 'user', id: 'm1', text: 'first', pending: true, submittedAt: t1Submit }];
  let rows = appendLiveTranscriptRows({
    sessionKey: 's',
    settled: project([], []),
    pendingItems: pending1,
    thinking: true,
  });
  let thinkingRow = rows.at(-1);
  await renderThinking(thinkingRow, { sessionId: 's', busy: false }, t1Submit);

  await act(async () => sleep(1_000));
  const t1Spin = Date.now();
  const settled1 = [{ kind: 'user', id: 'm1', text: 'first' }];
  rows = appendLiveTranscriptRows({
    sessionKey: 's',
    settled: project(settled1, ['turn:m1']),
    thinking: true,
    turnRunning: true,
    prior: rows,
  });
  thinkingRow = rows.at(-1);
  await renderThinking(
    thinkingRow,
    { sessionId: 's', busy: true, spinner: { active: true, mode: 'requesting', startedAt: t1Spin } },
    0
  );
  await act(async () => sleep(3_000));
  await renderThinking(
    thinkingRow,
    { sessionId: 's', busy: true, spinner: { active: true, mode: 'thinking', startedAt: t1Spin } },
    0
  );
  assert.match(meta(), /^4s\b/, 'within one turn, the submit-time head start is preserved when the spinner arrives');

  // Message 2 queues behind Turn 1 while Turn 1 keeps running for 2m 30s total.
  const queued2 = [
    { kind: 'user', id: 'm2', text: 'second', pending: true, submittedAt: Date.now(), steer: 'pending' },
  ];
  rows = appendLiveTranscriptRows({
    sessionKey: 's',
    settled: project(settled1, ['turn:m1']),
    steerItems: queued2,
    thinking: true,
    turnRunning: true,
    prior: rows,
  });
  const queuedRow = rows.at(-1);
  assert.equal(queuedRow.key, thinkingRow.key, 'Thinking row key stays reused while follow-up queues');
  await act(async () => sleep(146_000));
  await renderThinking(
    queuedRow,
    { sessionId: 's', busy: true, spinner: { active: true, mode: 'responding', startedAt: t1Spin } },
    0
  );
  assert.match(meta(), /^2m 30s\b/, 'Turn 1 keeps its own clock while Message 2 waits in the queue');

  // Turn 1 ends and Message 2 drains immediately into Turn 2: the Thinking row key is reused across turns.
  const t2Spin = Date.now();
  const settled2 = [
    { kind: 'user', id: 'm1', text: 'first' },
    { kind: 'assistant', id: 'a1', text: 'done' },
    { kind: 'turndone', id: 'd1', status: 'done', elapsedMs: 149_000 },
    { kind: 'user', id: 'm2', text: 'second' },
  ];
  rows = appendLiveTranscriptRows({
    sessionKey: 's',
    settled: project(settled2, ['turn:m1', 'turn:m1', 'turn:m1', 'turn:m2']),
    thinking: true,
    turnRunning: true,
    prior: rows,
  });
  const turn2Row = rows.at(-1);
  assert.equal(turn2Row.key, thinkingRow.key, 'reproduces key reuse across consecutive turns');
  await renderThinking(
    turn2Row,
    { sessionId: 's', busy: true, spinner: { active: true, mode: 'requesting', startedAt: t2Spin } },
    0
  );
  await act(async () => sleep(3_000));
  await renderThinking(
    turn2Row,
    { sessionId: 's', busy: true, spinner: { active: true, mode: 'responding', startedAt: t2Spin } },
    0
  );
  assert.match(meta(), /^3s\b/, 'Turn 2 counts only from its own start, never inheriting Turn 1');
});

test('the submit-time head start applies within one turn only and resets for a later optimistic turn', async (t) => {
  fakeClock(t);
  const { host, render } = mount(t);
  const meta = () => host.querySelector('.live-activity-meta')?.textContent ?? '';

  const t1Submit = Date.now();
  await render({ snapshot: { sessionId: 's' }, optimisticStartedAt: t1Submit, turnKey: 'm1' });
  await act(async () => sleep(2_000));
  const t1Spin = Date.now();
  await render({
    snapshot: { sessionId: 's', busy: true, spinner: { active: true, mode: 'requesting', startedAt: t1Spin } },
    optimisticStartedAt: 0,
    turnKey: 'm1',
  });
  assert.match(meta(), /^2s\b/, 'Turn 1 keeps its own submit-time head start');

  await act(async () => sleep(120_000));
  const t2Submit = Date.now();
  await render({ snapshot: { sessionId: 's' }, optimisticStartedAt: t2Submit, turnKey: 'm2' });
  await act(async () => sleep(1_500));
  const t2Spin = Date.now();
  await render({
    snapshot: { sessionId: 's', busy: true, spinner: { active: true, mode: 'requesting', startedAt: t2Spin } },
    optimisticStartedAt: 0,
    turnKey: 'm2',
  });
  await act(async () => sleep(1_500));
  await render({
    snapshot: { sessionId: 's', busy: true, spinner: { active: true, mode: 'responding', startedAt: t2Spin } },
    optimisticStartedAt: 0,
    turnKey: 'm2',
  });
  assert.match(meta(), /^3s\b/, 'Turn 2 counts from Turn 2 submit only, never Turn 1');
});
