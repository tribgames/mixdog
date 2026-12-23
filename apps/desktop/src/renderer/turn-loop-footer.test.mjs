import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import { withSessionWork, workOf } from './test-support/session-work.mjs';
import { installTestDom } from './test-support/test-dom.mjs';
import { desktopConversationShellSnapshotsEqual, paneConversationView } from './desktop-snapshot-store';
import { formatTurnDuration } from './text-format';
import { CompletionStatus, LiveActivity } from './transcript-status';
import { TranscriptResponseFooter } from './transcript-row';
import { liveLoopOf, TurnLoopContext, turnLoopOf } from './turn-loop';

const NOW = 1_800_000_000_000;
const LOOP = NOW - 300_000;
/** The loop's first turn: it started agents, which still ran as it ended. */
const first = {
  kind: 'turndone',
  id: 'end-1',
  status: 'complete',
  toolCount: 3,
  elapsedMs: 40_000,
  at: LOOP + 40_000,
  loopStartedAt: LOOP,
  backgroundRemaining: true,
};
/** A later turn of the loop that closed it: it ran no tool for four seconds. */
const last = {
  kind: 'turndone',
  id: 'end-3',
  status: 'complete',
  toolCount: 0,
  elapsedMs: 4_000,
  at: NOW - 10_000,
  loopStartedAt: LOOP,
  backgroundRemaining: false,
  loopSettledAt: NOW - 10_000,
};
const reply = { kind: 'assistant', id: 'reply-1', text: 'Started the agents.', at: LOOP + 39_000 };
const report = { kind: 'tool', id: 'report-1', name: 'agent', args: { type: 'result', surface: 'agent' } };
const message = { kind: 'user', id: 'user-2', text: 'meanwhile' };
/** The core's runtime `turnLoop` while two agents of the loop run. */
const agentsRunning = { startedAt: LOOP, turnId: 't1', running: 2, queued: 0, shells: 0, reports: 0 };
/** The core's runtime `turnLoop` once the agents finished and their report is on its way. */
const reportOnItsWay = { startedAt: LOOP, turnId: 't1', running: 0, queued: 0, shells: 0, reports: 1 };

function mount(t) {
  let now = NOW;
  t.mock.method(Date, 'now', () => now);
  const dom = installTestDom(t, { rootId: 'root', globals: { React } });
  /** `snapshot`: the core's live fields; `running`: a turn runs. */
  const show = (items, { snapshot = {}, running = false } = {}, ...children) =>
    act(async () =>
      dom.root.render(
        React.createElement(
          TurnLoopContext.Provider,
          { value: turnLoopOf(items, liveLoopOf(snapshot, running)) },
          ...children
        )
      )
    );
  return { ...dom, show, advance: (ms) => (now += ms) };
}

const statuses = (document) => [...document.querySelectorAll('.turn-status')].map((node) => node.textContent);
const runningSpinner = (startedAt, loopStartedAt) => ({
  sessionId: 's',
  busy: true,
  spinner: { active: true, mode: 'responding', startedAt, ...(loopStartedAt ? { loopStartedAt } : {}) },
});

test('a turn ending with its agents still running names the work the core counts, with no loop clock and no end time', async (t) => {
  const { document, show } = mount(t);
  const footer = React.createElement(TranscriptResponseFooter, { item: reply, completion: first });
  await show([first], { snapshot: { turnLoop: agentsRunning } }, footer);
  assert.deepEqual(statuses(document), ['Waiting on 2 agents']);
  assert.equal(document.querySelector('.response-time'), null, 'a loop still running has no end time');
});

test('an end stored before loops were recorded keeps today’s waiting row and its end time', async (t) => {
  const { document, show } = mount(t);
  const { loopStartedAt, backgroundRemaining, ...old } = first;
  await show(
    [old],
    {},
    withSessionWork(
      old,
      workOf({ agent: 2 }),
      React.createElement(TranscriptResponseFooter, { item: reply, completion: old })
    )
  );
  assert.deepEqual(statuses(document), ['Waiting on 2 agents']);
  assert.ok(document.querySelector('.response-time'));
});

test('each turn of a loop, a turn an agent’s report woke included, ends in its own working time', async (t) => {
  const { document, show } = mount(t);
  await show(
    [first, report, last],
    {},
    React.createElement(CompletionStatus, { item: first }),
    React.createElement(CompletionStatus, { item: last })
  );
  assert.deepEqual(statuses(document), ['Worked for 40s', 'Worked for 4s']);
});

test('each reply of a settled loop shows when its own turn ended; the last one, when the loop settled', async (t) => {
  const { document, show } = mount(t);
  // The first turn ended the day before the loop settled.
  const earlier = { ...first, at: LOOP - 86_400_000 + 40_000, loopStartedAt: LOOP - 86_400_000 };
  const closing = { ...last, loopStartedAt: earlier.loopStartedAt };
  const settledAt = NOW - 2_000;
  const done = { kind: 'loopdone', id: 'done-1', loopStartedAt: earlier.loopStartedAt, loopSettledAt: settledAt };
  const lastReply = { kind: 'assistant', id: 'reply-3', text: 'All reported.', at: closing.at - 1_000 };
  await show(
    [earlier, report, closing, done],
    {},
    React.createElement(TranscriptResponseFooter, { item: reply, completion: earlier }),
    React.createElement(TranscriptResponseFooter, { item: lastReply, completion: closing })
  );
  const times = [...document.querySelectorAll('.response-time')].map((node) => node.getAttribute('datetime'));
  assert.deepEqual(times, [new Date(earlier.at).toISOString(), new Date(settledAt).toISOString()]);
  assert.deepEqual(statuses(document), ['Worked for 40s', 'Worked for 4s']);
});

test('a loop whose first turn is not among the rows held ends its last turn in that turn’s own time', async (t) => {
  const { document, show } = mount(t);
  await show([report, last], {}, React.createElement(CompletionStatus, { item: last }));
  assert.deepEqual(statuses(document), ['Worked for 4s']);
});

test('a session opened cold mid-loop counts the running turn from its own start', async (t) => {
  const { document, show } = mount(t);
  const snapshot = runningSpinner(NOW - 5_000, LOOP);
  // Cold: only the running turn's rows are held, no end of the loop among them.
  await show([report], { snapshot, running: true }, React.createElement(LiveActivity, { snapshot, turnKey: 'turn-2' }));
  const meta = document.querySelector('.live-activity-meta').textContent;
  assert.ok(meta.startsWith(formatTurnDuration(5_000)), meta);
});

test('a session opened cold mid-loop waits on the agents the core counts, before the agent list is read', async (t) => {
  const { document, show } = mount(t);
  await show(
    [first],
    { snapshot: { turnLoop: agentsRunning } },
    React.createElement(CompletionStatus, { item: first })
  );
  assert.deepEqual(statuses(document), ['Waiting on 2 agents']);
});

test('while an agent’s report is on its way, and once its turn runs, the earlier turn shows its own end', async (t) => {
  const { document, show } = mount(t);
  await show(
    [first],
    { snapshot: { turnLoop: reportOnItsWay } },
    React.createElement(CompletionStatus, { item: first })
  );
  assert.deepEqual(statuses(document), ['Worked for 40s']);
  const snapshot = { ...runningSpinner(NOW - 5_000, LOOP), turnLoop: reportOnItsWay };
  await show(
    [first, report],
    { snapshot, running: true },
    React.createElement(CompletionStatus, { item: first }),
    React.createElement(LiveActivity, { snapshot, turnKey: 'turn-2' })
  );
  assert.deepEqual(statuses(document), ['Worked for 40s']);
  const meta = document.querySelector('.live-activity-meta').textContent;
  assert.ok(meta.startsWith(formatTurnDuration(5_000)), meta);
});

test('a message sent while the agents run is a turn of its own, counted from its own start', async (t) => {
  const { document, show } = mount(t);
  const snapshot = { ...runningSpinner(NOW - 2_000, LOOP), turnLoop: agentsRunning };
  await show(
    [first, message],
    { snapshot, running: true },
    React.createElement(LiveActivity, { snapshot, turnKey: 'turn-2' })
  );
  assert.ok(document.querySelector('.live-activity-meta').textContent.startsWith(formatTurnDuration(2_000)));
  const second = { ...first, id: 'end-2', elapsedMs: 8_000, at: NOW - 1_000 };
  await show(
    [first, message, second],
    { snapshot: { turnLoop: agentsRunning } },
    React.createElement(CompletionStatus, { item: first }),
    React.createElement(CompletionStatus, { item: second })
  );
  assert.deepEqual(statuses(document), ['Worked for 40s', 'Waiting on 2 agents']);
});

test('a loop that closed between turns dates its last turn’s footer at the loop’s settlement, in that turn’s own time', async (t) => {
  const { document, show } = mount(t);
  const settledAt = LOOP + 200_000;
  const done = { kind: 'loopdone', id: 'done-1', loopStartedAt: LOOP, loopSettledAt: settledAt };
  await show([first, done], {}, React.createElement(TranscriptResponseFooter, { item: reply, completion: first }));
  assert.deepEqual(statuses(document), ['Worked for 40s']);
  assert.ok(document.querySelector('.response-time'), 'a closed loop shows when it ended');
});

test('a reply whose loop settled past midnight is filed under the day its footer’s time is of', async (t) => {
  const dom = installTestDom(t, {
    rootId: 'root',
    globals: { React },
    expose: ['navigator', 'Node', 'Element', 'HTMLElement', 'MutationObserver'],
  });
  dom.window.matchMedia = () => ({ matches: false, addEventListener() {}, removeEventListener() {} });
  const { preloadSyncMarkdownParser } = await import('./markdown-worker-client.ts');
  const { useConversationRowRenderer } = await import('./use-conversation-row-renderer.ts');
  const { useTranscriptRows } = await import('./use-conversation-rows.ts');
  await preloadSyncMarkdownParser();
  const asked = new Date(2026, 9, 19, 23, 50).getTime();
  const ended = new Date(2026, 9, 19, 23, 59).getTime();
  const settledAt = new Date(2026, 9, 20, 0, 5).getTime();
  // The reply ends with its agents still at work; they finish after midnight, and no turn follows.
  const items = [
    { kind: 'user', id: 'u1', text: 'Run the agents', at: asked },
    { kind: 'assistant', id: 'a1', text: 'Started the agents.', at: ended },
    {
      kind: 'turndone',
      id: 'd1',
      status: 'completed',
      at: ended,
      elapsedMs: ended - asked,
      loopStartedAt: asked,
      backgroundRemaining: true,
      finalAssistantId: 'a1',
    },
    { kind: 'loopdone', id: 'done-1', loopStartedAt: asked, loopSettledAt: settledAt },
  ];
  const sessionId = 'sess_loop_day';
  function Rows() {
    const { settledTurnKeys, transcriptRows } = useTranscriptRows({
      identity: sessionId,
      sessionKey: sessionId,
      settledItems: items,
      settledRowItems: items,
      failedTurnKeys: undefined,
      precomputedTurnKeys: undefined,
      pendingItems: [],
      liveItem: null,
      busy: false,
      commandBusy: false,
      commandActivityVisible: false,
      optimisticActivityStartedAt: 0,
    });
    const { renderTranscriptRow, turnLoop } = useConversationRowRenderer({
      snapshot: { sessionId },
      disclosureScope: sessionId,
      readOnly: false,
      transitioning: false,
      renderAssistantRow: undefined,
      onOpenSettings() {},
      settledItems: items,
      settledTurnKeys,
      optimisticActivityStartedAt: 0,
      submit: async () => true,
      questionCard: null,
      historyStart: true,
    });
    return React.createElement(
      TurnLoopContext.Provider,
      { value: turnLoop },
      transcriptRows.map((row, index) =>
        React.createElement(
          'div',
          { key: row.key, 'data-row': row.item?.id ?? row.key },
          renderTranscriptRow(row, index, transcriptRows)
        )
      )
    );
  }
  await act(async () => dom.root.render(React.createElement(Rows)));
  const reply = dom.document.querySelector('[data-row="a1"]');
  const time = reply.querySelector('.response-time');
  assert.equal(time?.getAttribute('datetime'), new Date(settledAt).toISOString(), 'the footer: when the loop settled');
  assert.equal(
    reply.querySelector('.transcript-day-divider time')?.getAttribute('datetime'),
    '2026-10-20',
    'the divider above it: that time’s day'
  );
});

test('compacting counts its own duration, and a turn of an open loop its own start', async (t) => {
  const { document, show, advance } = mount(t);
  const preTurn = {
    sessionId: 's',
    busy: true,
    spinner: { active: true, mode: 'compacting', startedAt: NOW - 4_000, loopStartedAt: LOOP },
    turnLoop: agentsRunning,
  };
  await show(
    [first],
    { snapshot: preTurn, running: true },
    React.createElement(LiveActivity, { snapshot: preTurn, turnKey: 'turn-c1' })
  );
  assert.ok(
    document.querySelector('.live-activity-meta').textContent.startsWith(formatTurnDuration(4_000)),
    `pre-turn compaction ignores loop start: ${document.querySelector('.live-activity-meta').textContent}`
  );

  const responding = { ...runningSpinner(NOW - 20_000, LOOP), turnLoop: agentsRunning };
  await show(
    [first],
    { snapshot: responding, running: true },
    React.createElement(LiveActivity, { snapshot: responding, turnKey: 'turn-c2' })
  );
  assert.ok(
    document.querySelector('.live-activity-meta').textContent.startsWith(formatTurnDuration(20_000)),
    'responding counts from the turn’s own start'
  );

  advance(2_000);
  const midTurn = {
    sessionId: 's',
    busy: true,
    spinner: { active: true, mode: 'compacting', startedAt: NOW - 20_000, loopStartedAt: LOOP },
    turnLoop: agentsRunning,
  };
  await show(
    [first],
    { snapshot: midTurn, running: true },
    React.createElement(LiveActivity, { snapshot: midTurn, turnKey: 'turn-c2' })
  );
  advance(3_000);
  await show(
    [first],
    { snapshot: midTurn, running: true },
    React.createElement(LiveActivity, { snapshot: midTurn, turnKey: 'turn-c2' })
  );
  assert.ok(
    document.querySelector('.live-activity-meta').textContent.startsWith(formatTurnDuration(3_000)),
    `mid-turn compaction counts from compaction entry: ${document.querySelector('.live-activity-meta').textContent}`
  );

  const commandCompact = {
    sessionId: 's',
    commandBusy: true,
    commandStatus: { active: true, mode: 'compacting', verb: 'Compacting conversation', startedAt: NOW + 3_000 },
    turnLoop: agentsRunning,
  };
  advance(5_000);
  await show(
    [first],
    { snapshot: commandCompact, running: true },
    React.createElement(LiveActivity, { snapshot: commandCompact, turnKey: 'cmd-c1' })
  );
  assert.ok(
    document.querySelector('.live-activity-meta').textContent.startsWith(formatTurnDuration(7_000)),
    `standalone compaction counts from command start: ${document.querySelector('.live-activity-meta').textContent}`
  );
});

test('compacting elapsed survives unmount/remount and respects core compactingStartedAt', async (t) => {
  const { document, show, advance } = mount(t);
  const turnStart = NOW - 2 * 3_600_000;
  const loopStart = NOW - 3 * 3_600_000;
  const running = {
    sessionId: 's-remount',
    busy: true,
    spinner: { active: true, mode: 'responding', startedAt: turnStart, loopStartedAt: loopStart },
    turnLoop: { ...agentsRunning, startedAt: loopStart },
  };
  await show(
    [first],
    { snapshot: running, running: true },
    React.createElement(LiveActivity, { snapshot: running, turnKey: 'turn-r1' })
  );

  advance(2_000);
  const compacting = {
    ...running,
    spinner: { active: true, mode: 'compacting', startedAt: turnStart, loopStartedAt: loopStart },
  };
  await show(
    [first],
    { snapshot: compacting, running: true },
    React.createElement(LiveActivity, { snapshot: compacting, turnKey: 'turn-r1' })
  );

  // Switch away (unmount LiveActivity), let 4s pass, then return.
  await show([first], { snapshot: compacting, running: true });
  advance(4_000);
  await show(
    [first],
    { snapshot: compacting, running: true },
    React.createElement(LiveActivity, { snapshot: compacting, turnKey: 'turn-r1' })
  );
  assert.ok(
    document.querySelector('.live-activity-meta').textContent.startsWith(formatTurnDuration(4_000)),
    `remounted mid-turn compaction keeps its own start: ${document.querySelector('.live-activity-meta').textContent}`
  );

  // Cold mount with core-published compactingStartedAt uses that exact timestamp.
  const published = {
    sessionId: 's-cold-compact',
    busy: true,
    spinner: {
      active: true,
      mode: 'compacting',
      startedAt: turnStart,
      compactingStartedAt: NOW + 1_000,
      loopStartedAt: loopStart,
    },
    turnLoop: { ...agentsRunning, startedAt: loopStart },
  };
  await show(
    [first],
    { snapshot: published, running: true },
    React.createElement(LiveActivity, { snapshot: published, turnKey: 'turn-cold' })
  );
  assert.ok(
    document.querySelector('.live-activity-meta').textContent.startsWith(formatTurnDuration(5_000)),
    `cold mount uses compactingStartedAt: ${document.querySelector('.live-activity-meta').textContent}`
  );

  // Repeated standalone `/compact` after a failed/skipped unmount starts fresh from the new command's startedAt.
  const cmd1Start = NOW + 10_000;
  const cmd1 = {
    sessionId: 's-cmd-repeat',
    commandBusy: true,
    commandStatus: { active: true, mode: 'compacting', verb: 'Compacting conversation', startedAt: cmd1Start },
    turnLoop: agentsRunning,
  };
  advance(4_000);
  await show(
    [first],
    { snapshot: cmd1, running: true },
    React.createElement(LiveActivity, { snapshot: cmd1, turnKey: 'same-turn' })
  );
  // Unmount without divider or next phase (e.g. failed/skipped `/compact`).
  await show([first], { snapshot: cmd1, running: false });
  advance(30_000);
  const cmd2Start = NOW + 40_000;
  const cmd2 = {
    sessionId: 's-cmd-repeat',
    commandBusy: true,
    commandStatus: { active: true, mode: 'compacting', verb: 'Compacting conversation', startedAt: cmd2Start },
    turnLoop: agentsRunning,
  };
  advance(2_000);
  await show(
    [first],
    { snapshot: cmd2, running: true },
    React.createElement(LiveActivity, { snapshot: cmd2, turnKey: 'same-turn' })
  );
  assert.ok(
    document.querySelector('.live-activity-meta').textContent.startsWith(formatTurnDuration(2_000)),
    `second standalone /compact does not inherit prior failed start: ${document.querySelector('.live-activity-meta').textContent}`
  );
});

test('a wait on the person hides the live clock, in a band mounted mid-wait too, and stays out of the turn’s time', async (t) => {
  const { document, show, advance } = mount(t);
  const start = NOW;
  const turnAt = (fields) => ({
    sessionId: 's-wait',
    busy: true,
    spinner: { active: true, mode: 'responding', startedAt: start, loopStartedAt: start, ...fields },
  });
  const band = (snapshot) =>
    show([], { snapshot, running: true }, React.createElement(LiveActivity, { snapshot, turnKey: 'turn-w' }));
  const meta = () => document.querySelector('.live-activity-meta')?.textContent ?? '';
  // 10 s of work, then an approval the core counts from its start.
  advance(10_000);
  const waiting = { ...turnAt({ mode: 'tool-approval', pausedSince: start + 10_000 }), toolApproval: { id: 'a1' } };
  await band(waiting);
  assert.equal(meta(), '', 'no clock while the turn waits');
  advance(60_000);
  await show([], { snapshot: waiting, running: true });
  await band(waiting);
  assert.equal(meta(), '', 'nor in a band mounted mid-wait');
  // Decided: 5 s more of work.
  const resumed = turnAt({ pausedMs: 60_000, pausedSince: 0 });
  await band(resumed);
  assert.equal(meta(), formatTurnDuration(10_000), 'the clock comes back where it stopped');
  advance(5_000);
  await band(resumed);
  assert.equal(meta(), formatTurnDuration(15_000));
  // The core drops its activity a moment before the band closes.
  await band({ sessionId: 's-wait', busy: true });
  assert.equal(meta(), formatTurnDuration(15_000), 'the closing frame');
  const end = {
    kind: 'turndone',
    id: 'end-w',
    status: 'complete',
    toolCount: 1,
    elapsedMs: 15_000,
    at: start + 75_000,
  };
  await show([end], {}, React.createElement(CompletionStatus, { item: end }));
  assert.deepEqual(statuses(document), [`Worked for ${formatTurnDuration(15_000)}`]);
});

test('a turn an agent’s report woke counts, closes and ends in its own time', async (t) => {
  const { document, show, advance } = mount(t);
  const start = NOW;
  // Turn 1 worked 15 s and left an agent at work; its report woke turn 2 at 90 s.
  const end1 = {
    kind: 'turndone',
    id: 'end-c1',
    status: 'complete',
    toolCount: 1,
    elapsedMs: 15_000,
    at: start + 75_000,
    loopStartedAt: start,
    backgroundRemaining: true,
  };
  const running = {
    sessionId: 's-close',
    busy: true,
    spinner: { active: true, mode: 'responding', startedAt: start + 90_000, loopStartedAt: start },
  };
  advance(96_000);
  const band = (snapshot, live) =>
    show([end1], { snapshot, running: live }, React.createElement(LiveActivity, { snapshot, turnKey: 'turn-c' }));
  const meta = () => document.querySelector('.live-activity-meta')?.textContent ?? '';
  await band(running, true);
  assert.equal(meta(), formatTurnDuration(6_000), 'live');
  // Turn 2 ends and closes the loop: the core drops its activity, and no turn runs, while the band still stands.
  await band({ sessionId: 's-close', busy: true }, false);
  assert.equal(meta(), formatTurnDuration(6_000), 'the closing frame');
  const end2 = {
    kind: 'turndone',
    id: 'end-c2',
    status: 'complete',
    toolCount: 0,
    elapsedMs: 6_000,
    at: start + 96_000,
    loopStartedAt: start,
    backgroundRemaining: false,
    loopSettledAt: start + 96_000,
  };
  await show(
    [end1, report, end2],
    {},
    React.createElement(CompletionStatus, { item: end1 }),
    React.createElement(CompletionStatus, { item: end2 })
  );
  assert.deepEqual(statuses(document), ['Worked for 15s', 'Worked for 6s']);
});

test('through the pane’s shell, the open loop’s work shows between turns, and a turn an agent woke counts from its own start', async (t) => {
  const { document, show, advance } = mount(t);
  // The pane reads its lane as the conversation shell selects it: a frame equal to the last keeps the last view.
  let shell = null;
  const pane = (lane) => {
    if (!shell || !desktopConversationShellSnapshotsEqual(shell.lane, lane))
      shell = { lane, view: paneConversationView(lane) };
    return shell.view;
  };
  const between = (items) => {
    const lane = { sessionId: 's-pane', items, turnLoop: agentsRunning };
    const view = pane(lane);
    // The view says a loop is open, which marks the end it waits at; that end's footer hears what on.
    return show(
      items,
      { snapshot: { ...view, turnLoop: { ...view.turnLoop, running: 1 } } },
      withSessionWork(items.at(-1), lane, React.createElement(CompletionStatus, { item: items.at(-1) }))
    );
  };
  await between([first]);
  assert.deepEqual(statuses(document), ['Waiting on 2 agents']);
  // One agent's report wakes the next turn: its spinner shows, then the core patches the loop start in.
  const woken = { sessionId: 's-pane', busy: true, items: [first, report], turnLoop: { ...agentsRunning, running: 1 } };
  const spinner = { active: true, mode: 'responding', startedAt: NOW };
  pane({ ...woken, spinner });
  advance(3_000);
  const running = pane({ ...woken, spinner: { ...spinner, loopStartedAt: LOOP } });
  await show(
    [first, report],
    { snapshot: running, running: true },
    React.createElement(CompletionStatus, { item: first }),
    React.createElement(LiveActivity, { snapshot: running, turnKey: 'turn-2' })
  );
  assert.deepEqual(
    statuses(document),
    ['Worked for 40s'],
    'the earlier turn ends in its own time while the woken one runs'
  );
  assert.equal(document.querySelector('.live-activity-meta').textContent, formatTurnDuration(3_000));
  // It ends with the other agent still at work: the open loop's work shows again between turns.
  const second = { ...first, id: 'end-2', elapsedMs: 3_000, at: NOW + 3_000 };
  await between([first, report, second]);
  assert.deepEqual(statuses(document), ['Waiting on 2 agents']);
});
