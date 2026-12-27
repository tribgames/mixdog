import { renderCount, resetRenderCount } from './test-support/react-render-count.mjs';
import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import { installPhonePaneDom } from './test-support/phone-pane-dom.mjs';
// What the window draws again when one thing of a long conversation with many agents changes, counted per component on
// the real PaneConversation.

const PANE = 'pane-isolation';
const AGENTS = 100;
const NOW = Date.now();
const LOOP = NOW - 600_000;

/** The conversation, its list, its rows and the message box. */
const CONVERSATION = [
  'PaneConversation',
  'Conversation',
  'ConversationTranscript',
  'TranscriptList',
  'TranscriptAssistantRow',
  'TranscriptRow',
  'ConversationComposerDock',
  'ComposerDock',
  'Composer',
];
/** Everything that shows a part of the session's running state. The changed files and Git are left out: they are drawn
 *  as reads of their own land. */
const READOUTS = [
  'TranscriptResponseFooter',
  'CompletionStatus',
  'ComposerIsland',
  'AgentsSegment',
  'ShellsSegment',
  'BranchIslandSegment',
  'PaneGoalIsland',
  'SessionGoalIsland',
  'PaneContextIndicator',
  'ContextUsageIndicator',
  'PaneCodingUsageReadout',
  'ComposerUsageReadout',
  'SessionRail',
  'SessionRailCategories',
  'InfoSection',
  'RailUsageRow',
  'ContextSection',
  'GoalSection',
  'TodoSection',
  'AgentsSection',
  'ShellsSection',
  'OutputsSection',
];
const FOOTER = ['CompletionStatus', 'TranscriptResponseFooter'];

/** 2,000 settled rows; the last turn ended with its agents still at work. */
function longTranscript(legacy) {
  const items = [];
  for (let turn = 0; turn < 500; turn += 1) {
    const at = LOOP - (500 - turn) * 60_000;
    const last = turn === 499;
    items.push(
      { kind: 'user', id: `u${turn}`, text: `question ${turn}`, at },
      { kind: 'tool', id: `t${turn}`, name: 'read', status: 'done', result: 'ok', completedAt: at + 1_000 },
      { kind: 'assistant', id: `a${turn}`, text: `answer ${turn}`, at: at + 2_000 },
      {
        kind: 'turndone',
        id: `d${turn}`,
        status: 'completed',
        elapsedMs: 30_000,
        toolCount: 1,
        at: at + 30_000,
        ...(legacy ? {} : { loopStartedAt: last ? LOOP : at, ...(last ? {} : { loopSettledAt: at + 30_000 }) }),
      }
    );
  }
  return items;
}

const worker = (index, progress = 0) => ({
  tag: `agent-${index}`,
  agent: 'worker',
  status: 'running',
  stage: 'running',
  startedAt: LOOP,
  turnStartedAt: LOOP,
  progressAt: LOOP + progress,
  toolCalls: progress,
});
const poolRow = (index, progress = 0) => ({
  ...worker(index, progress),
  sessionId: `sess-agent-${index}`,
  ownerSessionId: 'isolation',
  parentSessionId: 'isolation',
  createdAt: LOOP,
});
const range = (count, make) => Array.from({ length: count }, (_, index) => make(index));
const shell = (id) => ({ taskId: id, command: `run ${id}`, startedAt: LOOP });
const plan = (completed) => ({
  completed,
  total: 4,
  phases: [
    {
      name: 'Work',
      tasks: range(4, (index) => ({ content: `step ${index}`, status: index < completed ? 'completed' : 'pending' })),
    },
  ],
});
const loopOf = (running, shells) => ({ startedAt: LOOP, turnId: '', running, queued: 0, shells, reports: 0 });

async function mountLong(t, { mobile = false, rail = false, legacy = false } = {}) {
  const sessionId = 'isolation';
  const pane = await installPhonePaneDom(t, { mobile });
  globalThis.getComputedStyle = pane.dom.window.getComputedStyle.bind(pane.dom.window);
  t.after(() => delete globalThis.getComputedStyle);
  const { PaneKeyContext } = await import('./pane-key-context.ts');
  const { PanePresentationContext } = await import('./pane-presentation.ts');
  const { publishSessionRailSlot } = await import('./session-rail-layout.ts');
  const { voidReaderPlace } = await import('./transcript-list-reader-place.ts');
  const { preloadSessionGoalIsland } = await import('./app-snapshot-views.tsx');
  const { sessionRailModule } = await import('./conversation-pane-composer-dock.tsx');
  await (await import('./markdown-body-loader.ts')).preloadMarkdownBody();
  await preloadSessionGoalIsland();
  if (rail) await sessionRailModule.load();
  const { document } = pane.dom.window;
  let listener = () => {};
  let revision = 1;
  const poolEntry = (value) => ({ section: 'agentPool', key: null, revision: ++revision, value });
  pane.dom.window.mixdogDesktop = {
    sections: {
      core: async () => false,
      snapshot: async () => ({ status: 'ready', entries: [poolEntry(range(AGENTS, (index) => poolRow(index)))] }),
      subscribe: (next) => {
        listener = next;
        return () => {};
      },
    },
    invokeCapability: async () => ({ value: null }),
    moveTranscriptWindow: async () => false,
  };
  const railHost = document.createElement('div');
  document.body.append(railHost);
  if (rail) publishSessionRailSlot(PANE, { element: railHost, sessionId, draftId: '' });
  pane.defaultSessionLaneStore.setShownSessionIds([sessionId]);
  t.after(() => {
    publishSessionRailSlot(PANE, null);
    pane.defaultSessionLaneStore.setShownSessionIds([]);
    voidReaderPlace(PANE, sessionId);
    delete pane.dom.window.mixdogDesktop;
  });
  const settle = async () => {
    for (let round = 0; round < 8; round += 1) {
      await act(async () => {
        await new Promise((resolve) => setImmediate(resolve));
        for (const [id, callback] of [...pane.frames]) {
          pane.frames.delete(id);
          callback(performance.now());
        }
      });
    }
  };
  let lane = {
    sessionId,
    provider: 'openai-oauth',
    model: 'test-model',
    busy: false,
    items: longTranscript(legacy),
    agentWorkers: range(AGENTS, (index) => worker(index)),
    agentJobs: [],
    activeTools: null,
    shellJobs: { count: 0, jobs: [] },
    turnLoop: legacy ? null : loopOf(AGENTS, 0),
    goal: { id: 'g', objective: 'Ship it', title: 'Ship', status: 'paused' },
    todo: plan(0),
    displayContextWindow: 200_000,
    contextWindow: 200_000,
    stats: {
      currentContextTokens: 20_000,
      currentContextSource: 'last_api_request',
      currentContextUpdatedAt: 1,
      usageReadout: { input: 1_000, output: 300, cacheRead: 500, cacheWrite: 0, requestMs: 10_000 },
    },
  };
  /** One event of the session, and what it drew again. */
  const event = async (change, pool) => {
    resetRenderCount();
    await act(async () => {
      if (change) {
        lane = { ...lane, ...change };
        pane.defaultSessionLaneStore.apply({ sessionId, frameSource: 'live', snapshot: lane });
      }
      if (pool) listener({ kind: 'sections', changes: [{ section: 'agentPool', key: null, entry: poolEntry(pool) }] });
    });
    await settle();
    return renderCount().names;
  };
  // The pane switches to the session: prepared over its current state, then shown.
  const conversation = React.createElement(pane.PaneConversation, { ...pane.props(sessionId), paneLeafId: PANE });
  const show = (preparing) =>
    act(async () =>
      pane.root.render(
        React.createElement(
          PaneKeyContext.Provider,
          { value: PANE },
          React.createElement(
            PanePresentationContext.Provider,
            { value: { preparing, visit: 1, ready() {}, keep() {} } },
            conversation
          )
        )
      )
    );
  await show(true);
  await event({});
  await show(false);
  await settle();
  const all = (selector) => [...document.querySelectorAll(selector)];
  let visibility = 'visible';
  Object.defineProperty(document, 'visibilityState', { configurable: true, get: () => visibility });
  /** The window minimised or the phone page sent to the background, and back. */
  const visible = async (next) => {
    await act(async () => {
      visibility = next ? 'visible' : 'hidden';
      document.dispatchEvent(new pane.dom.window.Event('visibilitychange'));
    });
    await settle();
  };
  const clears = {
    'the lane ended': () =>
      pane.defaultSessionLaneStore.apply({ sessionId, frameSource: 'live', snapshot: null, laneEnd: 'gone' }),
    'the store emptied': () => pane.defaultSessionLaneStore.clear(),
  };
  const clearLane = async (how) => {
    await act(async () => clears[how]());
    assert.ok(pane.defaultSessionLaneStore.get(sessionId) === null);
    await settle();
  };
  /** Every text written and every restore painted until the returned call, those replaced before a paint too. */
  const watch = () => {
    const seen = [];
    const note = (records) => {
      for (const { type, target, addedNodes, oldValue } of records) {
        if (type === 'childList') for (const node of addedNodes) seen.push(node.textContent);
        else if (type === 'characterData') seen.push(oldValue, target.data);
        else if (oldValue === 'true' || target.hasAttribute('data-transcript-entering')) seen.push('entering');
      }
    };
    const observer = new pane.dom.window.MutationObserver(note);
    observer.observe(document.body, {
      subtree: true,
      childList: true,
      characterData: true,
      characterDataOldValue: true,
      attributes: true,
      attributeOldValue: true,
      attributeFilter: ['data-transcript-entering'],
    });
    return () => {
      note(observer.takeRecords());
      observer.disconnect();
      return seen;
    };
  };
  return {
    pane,
    document,
    lane: () => lane,
    event,
    settle,
    visible,
    clears: Object.keys(clears),
    clearLane,
    watch,
    place: () => ({
      top: document.querySelector('.transcript').scrollTop,
      rows: all('.transcript-virtual-row').map((row) => row.dataset.rowKey ?? row.dataset.key),
    }),
    turnEnd: () => all('.turn-status').at(-1)?.textContent ?? '',
    endTimes: () => all('.response-time').length,
    text: (selector) => document.querySelector(selector)?.textContent ?? '',
  };
}

const drawn = (names, parts) => parts.filter((name) => names[name]).sort();

const rowsWith = (row, patches) => range(AGENTS, (index) => ({ ...row(index), ...patches[index] }));

const SURFACES = [
  { name: 'desktop', options: {}, agents: '.composer-island-seg-agents', shells: '.composer-island-seg-shell' },
  {
    name: 'phone',
    options: { mobile: true },
    agents: '.composer-island-seg-agents',
    shells: '.composer-island-seg-shell',
  },
  {
    name: 'desktop with the session panel',
    options: { rail: true },
    agents: '[data-category="agents"]',
    shells: '[data-category="shells"]',
  },
];

for (const { name, options, agents, shells } of SURFACES) {
  test(`${name}: agents, shells, the plan and usage draw only what shows them; the conversation, its list and the message box are not drawn`, async (t) => {
    const view = await mountLong(t, options);
    const rail = Boolean(options.rail);
    const step = async (label, { lane, pool }, readouts) => {
      const names = await view.event(lane, pool);
      assert.deepEqual(drawn(names, CONVERSATION), [], label);
      assert.deepEqual(drawn(names, READOUTS), [...readouts].sort(), label);
    };
    assert.equal(view.turnEnd(), '100 agents running');
    assert.match(view.text(agents), /100/);

    const working = { 3: { progressAt: NOW, toolCalls: 9 } };
    await step(
      'an agent progresses',
      { lane: { agentWorkers: rowsWith(worker, working) }, pool: rowsWith(poolRow, working) },
      []
    );
    const billed = { 3: { ...working[3], ledgerToken: 'ledger-2' } };
    await step('an agent’s call is billed', { pool: rowsWith(poolRow, billed) }, []);

    const ended = { 3: { status: 'completed', stage: 'done' } };
    const agentsShown = rail ? ['SessionRailCategories', 'AgentsSection'] : ['ComposerIsland', 'AgentsSegment'];
    await step(
      'an agent ends',
      { lane: { agentWorkers: rowsWith(worker, ended), turnLoop: loopOf(99, 0) }, pool: rowsWith(poolRow, ended) },
      [...FOOTER, ...agentsShown]
    );
    assert.equal(view.turnEnd(), '99 agents running');
    assert.match(view.text(agents), /99/);

    const failed = { ...ended, 4: { status: 'failed', stage: 'error' } };
    await step(
      'an agent fails',
      { lane: { agentWorkers: rowsWith(worker, failed), turnLoop: loopOf(98, 0) }, pool: rowsWith(poolRow, failed) },
      [...FOOTER, ...agentsShown]
    );
    assert.equal(view.turnEnd(), '98 agents running');

    const shellsShown = rail ? ['SessionRailCategories', 'ShellsSection'] : ['ComposerIsland', 'ShellsSegment'];
    await step(
      'a shell job starts',
      { lane: { shellJobs: { count: 1, jobs: [shell('j1')] }, turnLoop: loopOf(98, 1) } },
      [...FOOTER, ...shellsShown]
    );
    assert.equal(view.turnEnd(), '1 command · 98 agents running');
    assert.match(view.text(shells), /1/);

    await step(
      'a step is done',
      { lane: { todo: plan(1) } },
      rail ? ['TodoSection'] : ['PaneGoalIsland', 'SessionGoalIsland']
    );
    assert.match(rail ? view.text('[data-category="todo"]') : view.text('.session-goal-island'), /1\/4/);

    const { stats } = view.lane();
    const measured = { ...stats, currentContextTokens: 60_000, currentContextUpdatedAt: 2 };
    await step(
      'the context is measured',
      { lane: { stats: measured } },
      rail ? ['ContextSection'] : ['PaneContextIndicator', 'ContextUsageIndicator']
    );
    assert.match(rail ? view.text('[data-category="context"]') : view.text('.session-context-indicator'), /60K/i);

    await step(
      'a call is billed',
      { lane: { stats: { ...measured, usageReadout: { ...stats.usageReadout, input: 9_000 } } } },
      rail ? ['RailUsageRow'] : ['PaneCodingUsageReadout', 'ComposerUsageReadout']
    );
    assert.match(rail ? view.text('.session-rail-usage') : view.text('.composer-usage-readout'), /9\.8k/i);

    await step('a tool starts', { lane: { activeTools: { shell: { count: 1, startedAt: NOW } } } }, []);

    // Its last work ends: the branch can be switched again, and the turn reads as done.
    const finished = [{ ...shell('j1'), status: 'completed', exitCode: 0, finishedAt: NOW }];
    const idle = Object.fromEntries(range(AGENTS, (index) => [index, { status: 'completed', stage: 'done' }]));
    await step(
      'everything ends',
      {
        lane: {
          agentWorkers: rowsWith(worker, idle),
          shellJobs: { count: 0, jobs: [], finished },
          turnLoop: loopOf(0, 0),
        },
        pool: rowsWith(poolRow, idle),
      },
      [
        ...FOOTER,
        ...agentsShown,
        ...shellsShown.slice(1),
        'BranchIslandSegment',
        ...(rail ? ['InfoSection', 'RailUsageRow', 'GoalSection'] : ['PaneGoalIsland', 'SessionGoalIsland']),
      ]
    );
    assert.equal(view.turnEnd(), 'Worked for 30s');
  });
}
