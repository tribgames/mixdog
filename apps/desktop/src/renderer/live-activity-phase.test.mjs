import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test, { after, mock } from 'node:test';
import React, { act } from 'react';
import { installTestDom } from './test-support/test-dom.mjs';

const { restore } = installTestDom(null);
after(restore);
const { createRoot } = await import('react-dom/client');
const { ENTERED_ACTIVITY_TURN_LIMIT, LiveActivity } = await import('./transcript-status.tsx');
const { BandDividerContext } = await import('./transcript-primitives.tsx');
const { default: i18n } = await import('./i18n.ts');
const { appendLiveTranscriptRows, projectSettledTranscriptRows, submissionIdentity } = await import(
  './transcript-rows.ts'
);

// Fake setTimeout and Date so the phase pacing is driven by ticks, not real sleeps.
const sleep = async (ms) => mock.timers.tick(ms);
/** The live output count's steps toward a new figure, 500 ms of them. */
const countUp = async () => {
  for (let step = 0; step < 5; step += 1) await act(async () => sleep(100));
};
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

test('the working verb holds when the core takes over a just-sent turn whose start it stamps a moment later', async (t) => {
  fakeClock(t);
  const { host, render } = mount(t);
  const shimmer = () => host.querySelector('.live-activity [data-component="text-shimmer"]')?.textContent ?? '';
  await act(async () => sleep(800));
  const submit = Date.now();
  // A first message: the band shows before the session and the turn have their ids.
  await render({ snapshot: {}, optimisticStartedAt: submit, turnKey: 'pending' });
  const sent = shimmer();
  assert.ok(sent);
  await act(async () => sleep(400));
  await render({
    snapshot: { sessionId: 's', busy: true, spinner: { active: true, mode: 'requesting', startedAt: submit + 400 } },
    optimisticStartedAt: submit,
    turnKey: 'm1',
  });
  assert.equal(shimmer(), sent);
  await render({
    snapshot: { sessionId: 's', busy: true, spinner: { active: true, mode: 'requesting', startedAt: submit + 400 } },
    optimisticStartedAt: 0,
    turnKey: 'm1',
  });
  assert.equal(shimmer(), sent);
});

test('the readout keeps its count and clock while the band closes after the core drops its activity', async (t) => {
  fakeClock(t);
  const { host, render } = mount(t);
  const meta = () => host.querySelector('.live-activity-meta')?.textContent ?? '';
  const startedAt = Date.now() - 2_000;
  await render({
    snapshot: {
      sessionId: 's',
      busy: true,
      spinner: { active: true, mode: 'responding', startedAt, outputTokens: 366 },
    },
    turnKey: 'live',
  });
  assert.equal(meta(), '2s · 366 tokens');
  // The turn takes its settled key as the activity goes; the band stays a moment longer.
  await render({ snapshot: { sessionId: 's', busy: true }, turnKey: 'settled' });
  assert.equal(meta(), '2s · 366 tokens');
  // Nothing else re-renders the band meanwhile: its own clock carries the held start on.
  await act(async () => sleep(1_000));
  assert.equal(meta(), '3s · 366 tokens', 'the clock keeps running from the same start');
  // Another session's band never shows this one's readout.
  await render({ snapshot: { sessionId: 'other', busy: true }, turnKey: 'x' });
  assert.doesNotMatch(meta(), /366/);
});

test('response phases preserve the turn-total clock and normal verbs until stalled, keeping priority overrides', async (t) => {
  mock.timers.enable({ apis: ['setTimeout', 'setInterval', 'Date'], now: 2_000_000 });
  const { setInterval: prevSet, clearInterval: prevClear } = window;
  window.setInterval = (...args) => globalThis.setInterval(...args);
  window.clearInterval = (id) => globalThis.clearInterval(id);
  i18n.addResourceBundle(
    'ko',
    'translation',
    JSON.parse(readFileSync(new URL('./locales/ko.json', import.meta.url), 'utf8'))
  );
  await i18n.changeLanguage('ko');
  t.after(async () => {
    window.setInterval = prevSet;
    window.clearInterval = prevClear;
    mock.timers.reset();
    await i18n.changeLanguage('en');
  });

  const { host, render } = mount(t);
  const shimmer = (el = host) => el.querySelector('.live-activity [data-component="text-shimmer"]')?.textContent ?? '';
  const meta = (el = host) => el.querySelector('.live-activity-meta')?.textContent ?? '';
  const status = (el = host) => el.querySelector('.live-activity-status')?.textContent ?? '';
  const quiet = (el = host) => el.querySelector('.live-activity-quiet')?.textContent ?? '';
  const turnStart = Date.now() - 300_000;
  // What the core keeps on the turn's spinner across its frames (its output, its waits on the person): nothing yet.
  let standing = {};
  const show = (fields, extra = {}) =>
    render({
      snapshot: { busy: true, ...extra, spinner: { active: true, startedAt: turnStart, ...standing, ...fields } },
    });

  // Short waiting keeps the ordinary progress verb and turn-total clock.
  await show({ mode: 'requesting', response: { phase: 'waiting', since: Date.now() - 2_000 } });
  const band = host.querySelector('.live-activity');
  const normalVerb = shimmer();
  assert.notEqual(normalVerb, '응답 대기 중');
  assert.equal(meta(), '5분');
  await act(async () => sleep(1_000));
  assert.equal(meta(), '5분 1초');

  // Normal reasoning keeps the ordinary verb, full meta, turn-total clock, and isolated summary.
  await show(
    {
      mode: 'thinking',
      thinking: true,
      outputTokens: 420,
      response: { phase: 'thinking', since: Date.now() - 500 },
    },
    { effort: 'high', thinking: { publicSummary: 'Comparing two branches' } }
  );
  // The core keeps the turn's output on the spinner from here on; the row counts up to it.
  standing = { outputTokens: 420 };
  await countUp();
  assert.equal(host.querySelector('.live-activity'), band);
  assert.equal(shimmer(), normalVerb);
  assert.equal(meta(), '5분 1초 · 420 토큰 · 생각 중');
  assert.doesNotMatch(status(), /Comparing two branches/);
  assert.ok(host.querySelector('.live-activity-reasoning details.thinking-disclosure'));
  await act(async () => sleep(2_000));
  assert.equal(meta(), '5분 3초 · 420 토큰 · 생각 중');

  // A new model request after a tool call never restarts the clock or flips to "응답 대기 중".
  await show({ mode: 'tool-use', response: null });
  await act(async () => sleep(10_000));
  assert.equal(meta(), '5분 13초 · 420 토큰');
  await show({ mode: 'requesting', response: { phase: 'waiting', since: Date.now() - 100 } });
  await act(async () => sleep(1_000));
  assert.equal(host.querySelector('.live-activity')?.getAttribute('data-mode'), 'requesting');
  assert.equal(shimmer(), normalVerb);
  assert.equal(meta(), '5분 14초 · 420 토큰');

  // While the turn waits on an approval its clock hides, and the wait the core names stays out of the time after it.
  standing = { outputTokens: 420, pausedSince: Date.now() };
  await show(
    { mode: 'requesting', response: { phase: 'waiting', since: Date.now() - 1_100 } },
    { toolApproval: { id: 'a1' } }
  );
  await act(async () => sleep(5_000));
  assert.equal(meta(), '420 토큰');
  standing = { outputTokens: 420, pausedMs: 5_000, pausedSince: 0 };
  await show({ mode: 'requesting', response: { phase: 'waiting', since: Date.now() - 6_100 } });
  await act(async () => sleep(1_000));
  assert.equal(meta(), '5분 15초 · 420 토큰');

  // model-thinking (with or without response) keeps its prior label and the turn-total clock when not stalled.
  await show({ mode: 'model-thinking', response: { phase: 'waiting', since: Date.now() - 1_000 } });
  await act(async () => sleep(1_000));
  assert.deepEqual([shimmer(), meta()], ['모델 생각 중', '5분 16초 · 420 토큰']);
  await show({ mode: 'model-thinking', response: null });
  assert.deepEqual([shimmer(), meta()], ['모델 생각 중', '5분 16초 · 420 토큰']);

  // Stalled quiet phase holds one verb without a silence duration, keeping the turn-total clock and tokens.
  await show({ mode: 'responding', response: { phase: 'quiet', since: Date.now() - 45_000 } });
  const quietVerb = host.querySelector('.live-activity [data-slot="text-shimmer-char"]');
  assert.deepEqual([shimmer(), meta()], ['계속 생각 중', '5분 16초 · 420 토큰']);
  await act(async () => sleep(1_000));
  assert.deepEqual([shimmer(), meta()], ['계속 생각 중', '5분 17초 · 420 토큰']);
  assert.equal(
    host.querySelector('.live-activity [data-slot="text-shimmer-char"]'),
    quietVerb,
    'the sweep is not restarted'
  );
  await show({
    mode: 'responding',
    outputTokens: 1_200,
    thinking: true,
    response: { phase: 'quiet', since: Date.now() - 45_000 },
  });
  await countUp();
  assert.deepEqual([shimmer(), meta()], ['계속 생각 중', '5분 18초 · 1.2k 토큰']);
  assert.equal(status().match(/생각 중/g)?.length, 1, 'only the verb says it is thinking');

  // Stalled waiting (quiet cue active) shows "응답 대기 중", keeps turn-total clock, tokens and quiet cue, and suppresses stale
  // thinking.
  await show(
    {
      mode: 'requesting',
      response: { phase: 'waiting', since: Date.now() - 150_000 },
      quiet: { since: Date.now() - 150_000, wait: 'provider', warnMs: 600_000 },
    },
    { thinking: { publicSummary: 'Prior summary' } }
  );
  await act(async () => sleep(1_000));
  assert.deepEqual([shimmer(), meta(), quiet()], ['응답 대기 중', '5분 19초 · 1.2k 토큰', '프로바이더 대기 2분째']);
  assert.doesNotMatch(status(), /생각 중/);
  assert.ok(host.querySelector('.live-activity-reasoning details.thinking-disclosure'));

  // Without startedAt, neither a short wait nor quiet fabricates a clock from response.since.
  const noStart = mount(t);
  await noStart.render({
    snapshot: {
      busy: true,
      spinner: { active: true, mode: 'requesting', response: { phase: 'waiting', since: Date.now() - 10_000 } },
    },
  });
  await act(async () => sleep(1_000));
  assert.notEqual(shimmer(noStart.host), '응답 대기 중');
  assert.equal(meta(noStart.host), '');
  await noStart.render({
    snapshot: {
      busy: true,
      spinner: { active: true, mode: 'responding', response: { phase: 'quiet', since: Date.now() - 10_000 } },
    },
  });
  await act(async () => sleep(1_000));
  assert.equal(shimmer(noStart.host), '계속 생각 중');
  assert.equal(meta(noStart.host), '');

  // English equivalents, legacy dispatch-only model-thinking, malformed payload, compaction clock, and priority modes.
  await act(async () => i18n.changeLanguage('en'));
  const stalledQuiet = { phase: 'quiet', since: Date.now() - 45_000 };
  const shortWaiting = { phase: 'waiting', since: Date.now() - 32_000 };
  for (const [label, fields, extra, wantVerb, wantMeta, wantQuiet = ''] of [
    ['en-short-waiting', { mode: 'requesting', response: shortWaiting }, {}, /^(?!Waiting for response$)/, '5m'],
    [
      'en-stalled-waiting',
      {
        mode: 'requesting',
        response: { phase: 'waiting', since: Date.now() - 150_000 },
        quiet: { since: Date.now() - 150_000, wait: 'provider', warnMs: 600_000 },
      },
      {},
      /^Waiting for response$/,
      '5m',
      'waiting on provider for 2m',
    ],
    ['en-quiet', { mode: 'responding', response: stalledQuiet }, {}, /^Still thinking$/, '5m'],
    ['legacy-dispatch', { mode: 'model-thinking', startedAt: Date.now() - 15_000 }, {}, /^Model thinking$/, '15s'],
    [
      'malformed',
      { mode: 'responding', startedAt: Date.now() - 15_000, response: { phase: 'bad', since: 0 } },
      {},
      /^(?!Waiting for response$)/,
      '15s',
    ],
    ['stopping', { mode: 'requesting', stopping: true, response: stalledQuiet }, {}, /Stopping…/, '5m'],
    ['tool-use', { mode: 'tool-use', response: stalledQuiet }, {}, /^(?!Still thinking)/, '5m'],
    [
      'approval',
      { mode: 'requesting', response: stalledQuiet },
      { toolApproval: { id: 'a1' } },
      /^(?!Still thinking)/,
      '5m',
    ],
    [
      'compacting',
      { mode: 'compacting', compactingStartedAt: Date.now() - 8_000, response: stalledQuiet },
      {},
      /Compacting conversation/,
      '8s',
    ],
    [
      'reconnecting',
      { mode: 'reconnecting', attempt: 2, max: 5, reasonClass: 'overloaded', retryInMs: 5_000, response: stalledQuiet },
      {},
      /Provider overloaded/,
      '5m',
    ],
  ]) {
    const m = mount(t);
    await m.render({
      snapshot: { busy: true, ...extra, spinner: { active: true, startedAt: Date.now() - 300_000, ...fields } },
    });
    assert.match(shimmer(m.host), wantVerb, label);
    assert.equal(meta(m.host), wantMeta, label);
    assert.equal(quiet(m.host), wantQuiet, label);
  }
});

test('an open thinking block names Thinking only beside the plain working word: a tool, status or stop word wins', async (t) => {
  fakeClock(t);
  const meta = (host) => host.querySelector('.live-activity-meta')?.textContent ?? '';
  const shimmer = (host) => host.querySelector('.live-activity [data-component="text-shimmer"]')?.textContent ?? '';
  for (const [label, fields, wantMeta, wantVerb] of [
    ['responding', { mode: 'responding' }, '5m · Thinking'],
    ['thinking', { mode: 'thinking' }, '5m · Thinking'],
    ['tool-use', { mode: 'tool-use' }, '5m'],
    ['tool-input', { mode: 'tool-input' }, '5m'],
    ['compacting', { mode: 'compacting', compactingStartedAt: Date.now() - 8_000 }, '8s', /^Compacting conversation$/],
    ['task-wait', { mode: 'task-wait' }, '5m'],
    ['reconnecting', { mode: 'reconnecting', attempt: 2, max: 5, reasonClass: 'overloaded' }, '5m'],
    ['stopping', { mode: 'responding', stopping: true }, '5m', /^Stopping…$/],
  ]) {
    const { host, render } = mount(t);
    await render({
      snapshot: { busy: true, spinner: { active: true, startedAt: Date.now() - 300_000, thinking: true, ...fields } },
    });
    assert.equal(meta(host), wantMeta, label);
    if (wantVerb) assert.match(shimmer(host), wantVerb, label);
  }
});

test('Thinking appears the moment a tool ends and thinking begins; a painted status word still wins', async (t) => {
  fakeClock(t);
  const { host, render } = mount(t);
  const mode = () => host.querySelector('.live-activity')?.getAttribute('data-mode') ?? null;
  const meta = () => host.querySelector('.live-activity-meta')?.textContent ?? '';
  const startedAt = Date.now() - 300_000;
  const turn = (fields, extra = {}) =>
    render({ snapshot: { busy: true, ...extra, spinner: { active: true, startedAt, ...fields } } });
  await turn({ mode: 'tool-use' });
  await act(async () => sleep(1_000));
  await turn({ mode: 'thinking', thinking: true });
  assert.equal(mode(), 'tool-use', 'the painted phase is still paced');
  assert.equal(meta(), '5m 1s · Thinking');
  await turn({ mode: 'thinking', thinking: true }, { toolApproval: { id: 'a1' } });
  assert.doesNotMatch(meta(), /Thinking/, 'an approval wins');
  await turn({ mode: 'compacting', compactingStartedAt: Date.now() });
  await act(async () => sleep(1_000));
  assert.equal(mode(), 'compacting');
  await turn({ mode: 'thinking', thinking: true });
  assert.equal(mode(), 'compacting');
  assert.doesNotMatch(meta(), /Thinking/, 'the painted compaction word wins');
});

test('the live row names time and output from 2 s on, and the output never falls across the turn’s model requests', async (t) => {
  fakeClock(t);
  const { host, render } = mount(t);
  const meta = () => host.querySelector('.live-activity-meta')?.textContent ?? '';
  const startedAt = Date.now();
  const turnAt = (fields) =>
    render({
      snapshot: { sessionId: 's', busy: true, spinner: { active: true, mode: 'responding', startedAt, ...fields } },
      turnKey: 't1',
    });
  // The first request streams: the row names nothing before 2 s.
  await turnAt({ liveCall: { outputTokens: 300 } });
  await act(async () => sleep(1_000));
  assert.equal(meta(), '');
  await act(async () => sleep(1_000));
  assert.equal(meta(), '2s · 300 tokens');
  // Its usage reads below the streamed estimate: the count holds.
  await turnAt({ outputTokens: 250, liveCall: null });
  assert.equal(meta(), '2s · 300 tokens');
  // The next request streams on top of what the turn used so far, and the count steps up to it.
  await turnAt({ outputTokens: 250, liveCall: { outputTokens: 100 } });
  await countUp();
  assert.equal(meta(), '2s · 350 tokens');
  await turnAt({ outputTokens: 1_250, liveCall: null });
  await countUp();
  assert.equal(meta(), '3s · 1.3k tokens');
});

test('the live row counts the core’s live output figure, and a bill below the estimate brings it down', async (t) => {
  fakeClock(t);
  const { host, render } = mount(t);
  const meta = () => host.querySelector('.live-activity-meta')?.textContent ?? '';
  const startedAt = Date.now() - 2_000;
  const turnAt = (fields) =>
    render({
      snapshot: { sessionId: 's', busy: true, spinner: { active: true, mode: 'responding', startedAt, ...fields } },
      turnKey: 't1',
    });
  // The core's figure wins over the older sum of the finished requests and the streaming one.
  await turnAt({ liveOutputTokens: 300, outputTokens: 0, liveCall: { outputTokens: 120 } });
  assert.equal(meta(), '2s · 300 tokens');
  // The request's bill reads below what was estimated from its stream: the count follows it down.
  await turnAt({ liveOutputTokens: 250, outputTokens: 250, liveCall: null });
  assert.equal(meta(), '2s · 250 tokens');
  // A compaction starts it over.
  await turnAt({ liveOutputTokens: 0, outputTokens: 250, liveCall: null });
  assert.equal(meta(), '2s');
});

test('the output count holds when the turn’s row takes another key mid-turn, and climbs through frequent repaints', async (t) => {
  fakeClock(t);
  const { host, render } = mount(t);
  const meta = () => host.querySelector('.live-activity-meta')?.textContent ?? '';
  const startedAt = Date.now() - 2_000;
  const turnAt = (turnKey, fields) =>
    render({
      snapshot: { sessionId: 's', busy: true, spinner: { active: true, mode: 'responding', startedAt, ...fields } },
      turnKey,
    });
  await turnAt('s:active', { liveCall: { outputTokens: 400 } });
  assert.equal(meta(), '2s · 400 tokens');
  // A tool call withdraws the streamed figure before any usage, as the woken turn's first row commits under its own key.
  await turnAt('turn-1', { outputTokens: 0, liveCall: null });
  assert.equal(meta(), '2s · 400 tokens', 'renamed mid-turn');
  await turnAt('pending:steer-1', { outputTokens: 300, liveCall: null });
  assert.equal(meta(), '2s · 400 tokens', 'a steer');
  // The next request streams while the runtime repaints the row every 50 ms: the count still climbs every 100 ms.
  for (let frame = 0; frame < 10; frame += 1) {
    await turnAt('pending:steer-1', { outputTokens: 300, liveCall: { outputTokens: 900 + frame } });
    await act(async () => sleep(50));
  }
  assert.equal(meta(), '2s · 1.2k tokens');
});
