import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import { installTestDom } from './test-support/test-dom.mjs';
import { DESKTOP_WORKSPACE_MIN_WIDTH } from '../shared/window-layout.ts';
import { SESSION_RAIL_GAP, SESSION_RAIL_MIN_WIDTH, sessionRailFit } from './session-rail-layout.ts';
import { islandAgentRows } from './agent-activity-model.ts';
import { t } from './i18n.ts';

test('at no pane width does the panel take the conversation below its floor or lie over it', () => {
  for (const pref of [SESSION_RAIL_MIN_WIDTH, 400, 560]) {
    for (let cellWidth = 1; cellWidth <= 3000; cellWidth += 1) {
      const fitted = sessionRailFit({ cellWidth, railPref: pref });
      const label = `${pref}px panel in a ${cellWidth}px pane`;
      if (fitted.width === 0) {
        assert.equal(fitted.reserve, 0, `${label}: nothing given up`);
        continue;
      }
      assert.ok(fitted.width >= SESSION_RAIL_MIN_WIDTH, `${label}: at least its minimum`);
      assert.equal(fitted.reserve, fitted.width + SESSION_RAIL_GAP, `${label}: the conversation gives up its band`);
      assert.ok(
        cellWidth - fitted.reserve >= DESKTOP_WORKSPACE_MIN_WIDTH,
        `${label}: the conversation keeps its floor`
      );
    }
  }
});

async function mount(t, element, host = {}, prepare) {
  const { document, root } = installTestDom(t, {
    rootId: 'root',
    expose: ['HTMLElement', 'Node', 'Event', 'CustomEvent', 'MutationObserver'],
  });
  window.mixdogDesktop = { invokeCapability: async () => ({ value: null }), ...host };
  prepare?.(window);
  window.matchMedia ??= () => ({ matches: false, addEventListener() {}, removeEventListener() {} });
  if (!globalThis.getComputedStyle) {
    globalThis.getComputedStyle = window.getComputedStyle.bind(window);
    t.after(() => delete globalThis.getComputedStyle);
  }
  window.requestAnimationFrame ??= globalThis.requestAnimationFrame;
  window.cancelAnimationFrame ??= globalThis.cancelAnimationFrame;
  await act(async () => root.render(element));
  return { document, root };
}

/** Opens every kind the session panel's Agents section shows folded (its default). */
async function openKinds(document) {
  for (const fold of document.querySelectorAll(
    '[data-category="agents"] .composer-island-agent-fold[aria-expanded="false"]'
  )) {
    await act(async () => fold.click());
  }
}

const LEAD = 'lead-rail';
const agent = (id, status, stage = status) => ({
  tag: id,
  sessionId: id,
  ownerSessionId: LEAD,
  parentSessionId: LEAD,
  agent: 'worker',
  status,
  stage,
});
test("the Agents section is the island's list: a fold a kind, a line an agent with its step and state, the model in its tooltip; a row opens its session", async (t) => {
  const { AgentsSection } = await import('./session-rail-jobs.tsx');
  t.mock.timers.enable({ apis: ['Date'], now: 1_800_000_000_000 });
  // The window's interval timers, run by hand.
  const intervals = [];
  const now = Date.now();
  const opened = [];
  const route = (model) => ({ provider: 'anthropic', model, effort: 'medium', fast: null, effortAuto: null });
  const pool = [
    {
      ...agent('fold-rules', 'running', 'streaming'),
      ...route('claude-opus'),
      startedAt: now - 712_000,
      turnStartedAt: now - 712_000,
      todo: { completed: 2, total: 8, current: 'Rewrite the fold rules' },
    },
    { ...agent('no-step', 'running', 'streaming'), ...route('claude-opus'), turnStartedAt: now - 4_565_000 },
    {
      ...agent('tasks', 'running', 'streaming'),
      ...route('claude-opus'),
      turnStartedAt: now - 30_000,
      awaitingTask: 'wait',
    },
    { ...agent('unconfirmed', 'cancel-unconfirmed'), ...route('claude-opus'), turnStartedAt: now - 30_000 },
    { ...agent('queued', 'running', 'resource_wait'), ...route('claude-opus') },
    {
      ...agent('ask', 'running', 'tool_running'),
      ...route('claude-opus'),
      turnStartedAt: now - 30_000,
      awaitingUser: 'approval',
    },
    {
      ...agent('audit', 'completed'),
      ...route('claude-fable'),
      turnStartedAt: now - 1_000_000,
      settledAt: now - 287_000,
    },
    { ...agent('review', 'completed'), agent: 'reviewer', ...route('claude-opus'), settledAt: now - 1_000 },
  ];
  const { document } = await mount(
    t,
    React.createElement(AgentsSection, {
      sessionId: LEAD,
      agents: islandAgentRows(pool, LEAD),
      poolRows: pool,
      busy: false,
      shellKeys: null,
      open: true,
      onToggle() {},
      onOpenSession: (sessionId) => opened.push(sessionId),
    }),
    {},
    (window) => {
      window.setInterval = (run) => intervals.push(run);
      window.clearInterval = () => {};
    }
  );
  const section = document.querySelector('[data-category="agents"]');
  const list = section.querySelector('.session-rail-bd > .composer-island-jobs.composer-island-agents.agent-pool-list');
  assert.equal(list.getAttribute('role'), 'tree');
  assert.equal(section.querySelector('[role="tablist"]'), null, 'no state tabs');
  // The session panel's kinds start folded (the island's start open); the user's own fold wins from then on.
  assert.deepEqual(
    [...list.querySelectorAll('.composer-island-agent-fold')].map((fold) => fold.getAttribute('aria-expanded')),
    ['false', 'false']
  );
  assert.equal(list.querySelectorAll('.agent-pool-row').length, 0, 'no rows under a folded kind');
  await openKinds(document);
  // One fold a kind, in the order its first agent appeared, its agents under it; the state column's holder last.
  const outline = () =>
    [...list.children].map((child) => {
      if (child.matches('.composer-island-agent-group')) {
        return `fold ${child.querySelector('.composer-island-agent-fold-name').textContent}`;
      }
      if (child.matches('.composer-island-agent-item')) {
        return child.querySelector('.agent-pool-name').textContent;
      }
      return 'sizer';
    });
  // A kind on two models is one fold: Worker on Opus and on Fable, then Reviewer.
  assert.deepEqual(outline(), [
    'fold Worker',
    'fold-rules',
    'no-step',
    'tasks',
    'unconfirmed',
    'queued',
    'ask',
    'audit',
    'fold Reviewer',
    'review',
    'sizer',
  ]);
  // A kind's line, as To-do's "Remaining 6": the kind, how many, the chevron; the route its agents share its tooltip.
  const folds = () => [...list.querySelectorAll(':scope > .composer-island-agent-group > .composer-island-agent-fold')];
  const fold = (kind) =>
    folds().find((node) => node.querySelector('.composer-island-agent-fold-name').textContent === kind);
  const parts = (node) =>
    [...node.children].map((part) =>
      part.matches('svg.composer-island-agent-fold-cv')
        ? [
            'svg',
            ['lucide-chevron-down', 'lucide-chevron-right'].filter((name) => part.classList.contains(name)).join(''),
          ]
        : [
            ['composer-island-attention', 'composer-island-mark-slot'].find((name) => part.classList.contains(name)) ??
              part.getAttribute('class').split(' ')[0],
            part.textContent,
          ]
    );
  assert.deepEqual(parts(fold('Worker')), [
    ['composer-island-agent-fold-name', 'Worker'],
    ['svg', 'lucide-chevron-down'],
    // Open, the mark of its agent waiting on the user, in the same place as folded.
    ['composer-island-attention', ''],
    ['composer-island-agent-fold-count', '6'],
  ]);
  assert.equal(fold('Worker').title, '', 'its agents run on two models: no route');
  const review = list.querySelector('[data-agent-tag="review"]');
  // Its one agent finished: nothing in progress, so neither the mark nor a count; the row is still listed.
  assert.deepEqual(parts(fold('Reviewer')), [
    ['composer-island-agent-fold-name', 'Reviewer'],
    ['svg', 'lucide-chevron-down'],
  ]);
  assert.equal(fold('Reviewer').title, review.title.split('\n')[0], "the route is the kind line's tooltip");
  assert.deepEqual(
    folds().map((node) => [
      node.getAttribute('role'),
      node.getAttribute('aria-level'),
      node.getAttribute('aria-expanded'),
    ]),
    Array.from({ length: 2 }, () => ['treeitem', '1', 'true'])
  );
  assert.equal(fold('Worker').getAttribute('aria-label'), 'Worker: 7 agents, 6 not finished');
  // A row, as a to-do row: its ring where a to-do's state circle stands (a step list or none), the dot of a step in
  // hand at its centre while the agent is not finished, the agent's own name, then its step
  // figure and its state (a running clock in the narrow `m:ss` form) in their own columns.
  const rows = [...list.querySelectorAll(':scope > .composer-island-agent-item > [role="treeitem"]')];
  const read = (row) => ({
    name: row.querySelector('.agent-pool-name').textContent,
    ring: Boolean(row.querySelector(':scope > .agent-row-ring > svg')),
    dot: Boolean(row.querySelector(':scope > .agent-row-ring > svg > [data-glyph="active"]')),
    step: row.querySelector(':scope > .agent-activity-status > .agent-row-steps')?.textContent ?? '',
    sep: Boolean(row.querySelector(':scope > .agent-activity-status > .agent-row-meta-sep')),
    time: row.querySelector(':scope > .agent-activity-status > .agent-activity-elapsed').textContent,
    working: row.hasAttribute('data-working'),
  });
  assert.deepEqual(rows.map(read), [
    { name: 'fold-rules', ring: true, dot: true, step: '2/8', sep: true, time: '11:52', working: true },
    { name: 'no-step', ring: true, dot: true, step: '', sep: false, time: '1:16:05', working: true },
    { name: 'tasks', ring: true, dot: true, step: '', sep: false, time: '0:30', working: true },
    { name: 'unconfirmed', ring: true, dot: true, step: '', sep: false, time: 'Cancel unconfirmed', working: false },
    { name: 'queued', ring: true, dot: true, step: '', sep: false, time: 'Queued', working: false },
    { name: 'ask', ring: true, dot: true, step: '', sep: false, time: 'Waiting for approval', working: false },
    { name: 'audit', ring: true, dot: false, step: '', sep: false, time: 'Idle', working: false },
    { name: 'review', ring: true, dot: false, step: '', sep: false, time: 'Idle', working: false },
  ]);
  for (const row of rows) {
    assert.deepEqual(
      [...row.children].filter((part) => !part.hidden).map((part) => part.className),
      ['agent-row-ring', 'schedules-row-copy agent-pool-heading', 'agent-activity-status'],
      'one line: ring, name, and single trailing meta cluster'
    );
  }
  assert.equal(
    rows[0].querySelector('.agent-row-steps').getAttribute('aria-label'),
    'To-do 2 of 8 done: Rewrite the fold rules'
  );
  assert.deepEqual(
    rows.map((row) => [
      row.getAttribute('aria-level'),
      row.getAttribute('aria-posinset'),
      row.getAttribute('aria-setsize'),
    ]),
    [...Array.from({ length: 7 }, (_, index) => ['2', String(index + 1), '7']), ['2', '1', '1']]
  );
  // The model is the row's tooltip and, after its state, its description, with the step in hand and a finished
  // agent's worked time.
  const described = (row) =>
    row
      .getAttribute('aria-describedby')
      .split(' ')
      .map((id) => document.getElementById(id).textContent);
  const [model, step] = rows[0].title.split('\n');
  assert.match(model, /\S/);
  assert.equal(step, 'To-do 2 of 8 done: Rewrite the fold rules');
  assert.deepEqual(described(rows[0]), ['2/8·11:52', rows[0].title]);
  const [auditModel, worked] = rows[6].title.split('\n');
  assert.notEqual(auditModel, model, 'each its own model');
  assert.equal(worked, 'Worked 11m 53s');

  // A fold folds its kind alone, its chevron and aria-expanded following; open or folded it reads as a section head:
  // kind, count, the island's mark while any is not finished (an agent waiting on the user: the attention mark, named
  // in the head when folded), the chevron last, so a toggle moves nothing on the line.
  const lineParts = () => parts(fold('Worker')).map(([kind]) => kind.split(' ')[0]);
  const openParts = lineParts();
  await act(async () => fold('Worker').click());
  assert.deepEqual(lineParts(), openParts, 'the same parts open and folded');
  assert.deepEqual(outline(), ['fold Worker', 'fold Reviewer', 'review', 'sizer']);
  assert.equal(fold('Worker').getAttribute('aria-expanded'), 'false');
  assert.ok(fold('Worker').querySelector('svg.lucide-chevron-right'));
  assert.equal(fold('Worker').getAttribute('aria-label'), 'Worker: 7 agents, 6 not finished, Needs you 1');
  assert.deepEqual(
    parts(fold('Worker')).map(([kind]) => kind.split(' ')[0]),
    ['composer-island-agent-fold-name', 'svg', 'composer-island-attention', 'composer-island-agent-fold-count'],
    'folded: kind, chevron, then the mark and the count at the end'
  );
  const mark = ':scope > :is(.composer-island-mark-slot, .composer-island-attention)';
  assert.equal(fold('Reviewer').querySelector(mark), null, 'all finished, open: no mark');
  await act(async () => fold('Reviewer').click());
  assert.equal(fold('Reviewer').querySelector(mark), null, 'all finished: no mark');
  await act(async () => fold('Reviewer').click());
  await act(async () => fold('Worker').click());
  assert.equal(outline().length, 11);
  const rowsAgain = [...list.querySelectorAll(':scope > .composer-island-agent-item > [role="treeitem"]')];
  rows.splice(0, rows.length, ...rowsAgain);
  // A row is described by its trailing meta cluster first.
  assert.equal(
    document.getElementById(rows[0].getAttribute('aria-describedby').split(' ')[0]).textContent,
    '2/8·11:52'
  );

  // A second's tick moves the working rows' clocks; their model lines do not read the catalog again.
  const storage = Object.getPrototypeOf(window.localStorage);
  const getItem = storage.getItem;
  let catalogReads = 0;
  storage.getItem = function (key) {
    if (String(key).includes('model-catalog')) catalogReads += 1;
    return getItem.call(this, key);
  };
  t.after(() => {
    storage.getItem = getItem;
  });
  await act(async () => {
    t.mock.timers.tick(1_000);
    for (const run of intervals) run();
  });
  storage.getItem = getItem;
  assert.equal(read(rows[2]).time, '0:31', 'the clock ticked');
  assert.equal(read(rows[0]).time, '11:53', 'past a minute, still minutes and seconds');
  assert.equal(catalogReads, 0, 'a tick reads the catalog zero times');
  assert.equal(read(rows[6]).time, 'Idle');

  // Any row opens its agent's session.
  await act(async () => rows[0].click());
  await act(async () => rows[6].click());
  assert.deepEqual(opened, ['fold-rules', 'audit']);
});

test("an agent's ledger total is its row's tooltip and description, a lower bound saying it is one", async (context) => {
  const { AgentsSection } = await import('./session-rail-jobs.tsx');
  const usage = (tokens, unmeasured) => ({
    turns: 2,
    input: tokens,
    output: 0,
    cacheRead: 0,
    cacheWrite: 0,
    tokens,
    unmeasuredTurns: unmeasured,
    costUsd: 0,
    costKnownTurns: 2,
    costUnpricedTurns: 0,
  });
  const answer = {
    ...usage(1_000, 0),
    agents: usage(1_700, 1),
    sessions: { floored: usage(1_500, 1), exact: usage(200, 0) },
  };
  const pool = [
    { ...agent('floored', 'completed'), settledAt: Date.now() - 1_000 },
    { ...agent('exact', 'completed'), settledAt: Date.now() - 1_000 },
  ];
  const element = React.createElement(AgentsSection, {
    sessionId: LEAD,
    agents: islandAgentRows(pool, LEAD),
    poolRows: pool,
    busy: false,
    shellKeys: null,
    open: true,
    onToggle() {},
  });
  const { document } = await mount(context, element, {
    invokeCapability: async (request) => ({ value: request.capability === 'getSessionUsage' ? answer : null }),
  });
  await act(async () => {});
  await openKinds(document);
  const row = (tag) =>
    [...document.querySelectorAll('[data-category="agents"] [role="treeitem"]')].find(
      (node) => node.dataset.agentTag === tag
    );
  const description = (tag) =>
    row(tag)
      .getAttribute('aria-describedby')
      .split(' ')
      .slice(1)
      .map((id) => document.getElementById(id).textContent)
      .join('');
  // Not on the line: the words of the ledger's total are the row's tooltip and description.
  const worded = (tokens) => t('Total {{tokens}} tokens', { tokens, defaultValue: '{{tokens}} tokens' });
  const floored = `${worded('1.5k')}\n${t('Some usage was not reported by its provider or has no known price; this figure is a lower bound.')}`;
  assert.equal(row('floored').querySelector('.composer-island-agent-tokens, .agent-pool-figures'), null);
  assert.equal(row('floored').title, floored);
  assert.equal(description('floored'), floored);
  assert.equal(row('exact').title, worded('200'));
  assert.equal(description('exact'), worded('200'));
  // The Lead's usage is Info's row: the foot holds the agents' own total alone (1.7k, not the Lead's 1k added).
  const foot = document.querySelector('[data-category="agents"] .session-rail-ft');
  assert.deepEqual(
    [...foot.children].map((part) => part.className),
    ['composer-usage-readout composer-island-summary']
  );
  assert.equal(foot.firstElementChild.firstElementChild.textContent.replace(/·$/, ''), worded('1.7k'));
});

test('a docked card keeps what was typed into it while the session panel takes the island’s place and gives it back', async (t) => {
  const { ComposerDock } = await import('./ComposerDock.tsx');
  let mounts = 0;
  const typing = {};
  function Card() {
    const [code, setCode] = React.useState('');
    typing.type = setCode;
    React.useEffect(() => {
      mounts += 1;
    }, []);
    return React.createElement(
      'div',
      { className: 'approval-prompt' },
      React.createElement('input', { className: 'probe-code', value: code, readOnly: true })
    );
  }
  const element = (panel) =>
    React.createElement(
      ComposerDock,
      {
        sessionId: 'dock',
        goalSubmissionId: '',
        showProjectSelector: false,
        reviewItems: [],
        reviewActive: true,
        reviewBusy: false,
        reviewSessionId: 'dock',
        reviewCwd: 'C:/work/app',
        approval: React.createElement(Card),
        hiddenInPanel: panel ? [] : null,
      },
      React.createElement('form', { className: 'composer' })
    );
  const { document, root } = await mount(t, element(false));
  await act(async () => typing.type('483920'));
  for (const hidden of [true, false, true]) {
    await act(async () => root.render(element(hidden)));
    assert.equal(document.querySelector('.probe-code')?.value, '483920', `panel shown: ${hidden}`);
  }
  assert.equal(mounts, 1, 'the card was never mounted again');
});

const optionNamed = (document, label) =>
  [...document.querySelectorAll('.mx-menu [role="option"]')].find((option) => option.textContent.trim() === label);

test("a session's Project row is the composer's project select: a pick moves the session; a pending move stands in it with Cancel beside it, a failed one under it", async (t) => {
  const { InfoSection } = await import('./session-rail-info.tsx');
  const calls = [];
  const moving = Promise.withResolvers();
  const noop = () => {};
  const element = (workspace) =>
    React.createElement(InfoSection, {
      open: true,
      onToggle: noop,
      sessionId: LEAD,
      workspace,
      projectPath: 'C:/work/app',
      projectLabel: 'app',
      projects: RAIL_PROJECTS,
      locked: false,
      agentMode: true,
      answersModelPickerRequests: false,
      model: {
        provider: 'anthropic',
        model: 'model',
        effort: '',
        fast: false,
        fastCapable: false,
        sessionId: LEAD,
        modelDisabled: false,
        tuningDisabled: false,
        invokeResult: async (action) => action(),
        applySnapshot: noop,
        onOpenSettings: noop,
      },
      sessionChoices: [],
      onFlash: noop,
      onOpenCommandSurface: noop,
      onMoveSessionToProject: async (sessionId, path) => {
        calls.push(['move', sessionId, path]);
        if (path === 'C:/work/other') await moving.promise;
      },
      onAddProject: (onAdded) => {
        calls.push(['add']);
        onAdded?.('C:/work/new');
      },
    });
  const { document, root } = await mount(t, element(null), {}, (window) => {
    window.HTMLElement.prototype.scrollIntoView ??= noop;
  });
  const trigger = () =>
    document.querySelector(
      '[data-category="info"] .session-rail-project > .session-rail-select button.mx-select-trigger'
    );
  assert.equal(trigger().getAttribute('role'), 'combobox');
  assert.equal(trigger().getAttribute('aria-label'), 'Project');
  assert.ok(trigger().querySelector('.mx-select-leading > svg'), 'the folder mark');
  assert.equal(trigger().querySelector('.mx-select-value').textContent, 'app');
  const pick = async (label) => {
    await act(async () => trigger().click());
    await act(async () => optionNamed(document, label).click());
  };
  // The listbox opens in the body: no project, the projects (the current one chosen), then New project… set apart.
  await act(async () => trigger().click());
  const listbox = document.querySelector('.mx-menu[role="listbox"]');
  assert.equal(listbox.parentElement, document.body);
  const options = [...listbox.querySelectorAll('[role="option"]')];
  assert.deepEqual(
    options.map((option) => [option.textContent.trim(), option.getAttribute('aria-selected')]),
    [
      ['No project', 'false'],
      ['app', 'true'],
      ['other', 'false'],
      ['New project…', 'false'],
    ]
  );
  assert.equal(options.at(-1).previousElementSibling?.getAttribute('role'), 'separator');
  assert.equal(document.querySelector('[role="menu"]'), null, 'no move menu');
  await act(async () => optionNamed(document, 'other').click());
  await act(async () => root.render(element({ pendingProjectMove: { projectPath: 'C:/work/other', requestedAt: 1 } })));
  assert.equal(trigger().querySelector('[data-pending]'), null, 'an immediate move is not queued for another turn');
  assert.equal(document.querySelector('[aria-label="Cancel move"]'), null);
  await act(async () => moving.resolve());
  assert.ok(trigger().querySelector('[data-pending]'), 'a move still queued after the call is visible');
  await act(async () => root.render(element(null)));
  await pick('No project');
  await pick('New project…');
  assert.deepEqual(calls.splice(0), [
    ['move', LEAD, 'C:/work/other'],
    ['move', LEAD, ''],
    ['add'],
    ['move', LEAD, 'C:/work/new'],
  ]);

  // A move kept for the end of the turn: its note in the select, Cancel beside it moving the session back.
  await act(async () => root.render(element({ pendingProjectMove: { projectPath: 'C:/work/other', requestedAt: 1 } })));
  assert.equal(
    trigger().querySelector('.mx-select-value + [data-pending]').textContent,
    'Moving to other after this turn'
  );
  const cancel = document.querySelector(
    '.session-rail-project > .session-rail-select + button[aria-label="Cancel move"]'
  );
  await act(async () => cancel.click());
  assert.deepEqual(calls.splice(0), [['move', LEAD, 'C:/work/app']]);
  // One the core could not carry out says why under the row.
  await act(async () =>
    root.render(element({ projectMoveFailed: { projectPath: 'C:/work/other', message: 'Folder is gone', at: 9 } }))
  );
  assert.equal(trigger().querySelector('[data-pending]'), null);
  const note = document.querySelector('.session-rail-project + .session-rail-note[data-tone="warning"]');
  assert.equal(note.textContent, 'Folder is gone');
});

test("Context is a category of its own: the share, a bar and the two actions; absent until the window's size is known", async (t) => {
  const { ContextSection } = await import('./session-rail-info.tsx');
  const opened = [];
  const element = (snapshot) =>
    React.createElement(ContextSection, {
      open: true,
      onToggle() {},
      snapshot,
      onViewDetails: () => opened.push('context'),
    });
  const asked = [];
  const tokens = (count) => ({ tokens: count });
  const { document, root } = await mount(t, element({ sessionId: LEAD }), {
    invokeCapability: async (request) => {
      asked.push(request);
      return {
        value: {
          messages: { semantic: { system: tokens(20000), chat: tokens(50000) } },
          request: { toolSchemaBreakdown: { code: tokens(10000) } },
        },
      };
    },
  });
  assert.equal(document.querySelector('[data-category="context"]'), null);
  assert.deepEqual(asked, [], 'nothing is read before the session has a reading');
  const reading = { currentContextTokens: 80000, currentContextSource: 'last_api_request' };
  await act(async () => root.render(element({ sessionId: LEAD, contextTokens: 200000, stats: reading })));
  const section = document.querySelector('[data-category="context"]');
  // Non-zero kinds ranked descending by tokens; zero-token kinds and free space are omitted from the list.
  assert.deepEqual(asked, [{ capability: 'contextStatus', sessionId: LEAD, args: [{ inspect: true }] }]);
  assert.deepEqual(
    [...section.querySelectorAll('[role="meter"] b')].map((part) => part.dataset.contextKey),
    ['messages', 'system', 'tools']
  );
  assert.deepEqual(
    [...section.querySelectorAll('.session-rail-part')].map((row) => [
      row.dataset.contextKey,
      row.querySelector('.session-rail-share').textContent,
    ]),
    [
      ['messages', '25.0%'],
      ['system', '10.0%'],
      ['tools', '5.0%'],
    ]
  );
  assert.equal(section.querySelectorAll('.session-rail-part[data-zero]').length, 0);
  assert.equal(section.querySelector('.session-rail-part[data-context-key="free"]'), null);
  assert.equal(section.querySelector('.session-rail-sm').textContent, '80k / 200k · 40.0%');
  // 40% is not toned: the percent stands in the text ink.
  assert.equal(section.querySelector('.session-rail-sm .session-rail-context-percent').dataset.tone, undefined);
  assert.equal(section.querySelector('[role="meter"]').getAttribute('aria-valuenow'), '40');
  const buttons = [...section.querySelectorAll('.session-rail-ft button')];
  assert.equal(buttons.length, 2, 'Compact and the details');
  await act(async () => buttons[1].click());
  assert.deepEqual(opened, ['context']);
});

const worktreeProject = 'C:/work/app';
const worktreeWorkspace = (extra = {}) => ({
  cwd: worktreeProject,
  branch: 'main',
  repoCommonDir: `${worktreeProject}/.git`,
  worktreeId: null,
  revision: 3,
  transition: { state: 'idle', txId: null },
  ...extra,
});

test('a session moved out of its repository shows no branch from the old one', async (t) => {
  const { BranchIslandSegment, clearBranchSegmentCache } = await import('./WorktreeIslandSegment.tsx');
  clearBranchSegmentCache();
  const menu = {
    workspace: worktreeWorkspace(),
    branches: [{ name: 'main' }],
    occupancy: [{ branch: 'main', kind: 'current' }],
    retainedWorktree: null,
  };
  const element = (workspace, projectPath) =>
    React.createElement(BranchIslandSegment, { sessionId: LEAD, workspace, projectPath });
  let moved = false;
  const { document, root } = await mount(t, element(worktreeWorkspace(), worktreeProject), {
    invokeCapability: async ({ capability }) =>
      capability === 'getBranchMenu' && !moved ? { value: menu } : { value: null },
  });
  await act(async () => new Promise((resolve) => setTimeout(resolve, 20)));
  assert.ok(document.querySelector('.composer-island-seg-branch'));
  moved = true;
  // Outside a repository the workspace holds only the move's own fields.
  await act(async () => root.render(element({ pendingProjectMove: null }, '')));
  await act(async () => new Promise((resolve) => setTimeout(resolve, 20)));
  assert.equal(document.querySelector('.composer-island-seg-branch'), null);
});

test('a clean branch with commits not pushed keeps Git and its actions', async (context) => {
  const { GitSection } = await import('./session-rail-changes.tsx');
  const cwd = 'C:/work/ahead';
  const status = (ahead) => ({
    repository: true,
    root: cwd,
    branch: 'main',
    detached: false,
    unborn: false,
    upstream: true,
    upstreamName: 'origin/main',
    remote: true,
    ahead,
    behind: 0,
    operation: '',
    files: [],
  });
  const Host = () => {
    const [open, setOpen] = React.useState(false);
    return React.createElement(GitSection, { sessionId: LEAD, cwd, open, onToggle: () => setOpen(!open) });
  };
  const { document } = await mount(context, React.createElement(Host), {
    gitStatus: async () => status(2),
    gitReview: async () => ({ repository: true, root: cwd, base: 'HEAD', files: [] }),
  });
  await act(async () => new Promise((resolve) => setTimeout(resolve, 50)));
  const section = document.querySelector('[data-category="git"]');
  assert.ok(section, 'two commits ahead: the category stays');
  // The closed head shows the commits to push, with no file count and without the branch's name (Info's row).
  const head = section.querySelector('.session-rail-tg');
  assert.equal(head.querySelector('.session-rail-sm').textContent, '↑2');
  assert.doesNotMatch(head.textContent, /main/);
  const run = () => section.querySelector('.session-rail-hd > .composer-island-git-run');
  // Folded: the button of the picked action, named by it, stands at the head's end, after the count.
  assert.equal(run().textContent, t('Commit'), 'closed: the picked action is shown');
  // Open: the actions as one choice (Commit until another is picked), and the one Run at the head's end.
  await act(async () => head.click());
  const picks = () =>
    [...section.querySelectorAll('.composer-island-git-row')].map((row) => [
      row.dataset.action,
      row.getAttribute('role'),
      row.getAttribute('aria-checked'),
      Boolean(row.querySelector('.session-rail-git-on')),
    ]);
  assert.deepEqual(picks(), [
    ['pr', 'radio', 'false', false],
    ['commit-push', 'radio', 'false', false],
    ['commit', 'radio', 'true', true],
  ]);
  assert.equal(run().textContent, t('Commit'));
  assert.equal(head.querySelector('.session-rail-sm').textContent, '', 'open: the action stands where the count stood');
  await act(async () => section.querySelector('.composer-island-git-row[data-action="pr"]').click());
  assert.deepEqual(
    picks().map(([action, , checked]) => [action, checked]),
    [
      ['pr', 'true'],
      ['commit-push', 'false'],
      ['commit', 'false'],
    ]
  );
  assert.equal(run().textContent, t('Create PR'));
});

// ── A New Task's panel: panes whose conversations are the real composer dock ──

const RAIL_MODEL = {
  provider: 'openai',
  model: 'gpt-rail-draft',
  display: 'Rail draft model',
  effortOptions: [
    { value: 'high', label: 'High' },
    { value: 'low', label: 'Low' },
  ],
  fastCapable: false,
  fastEfforts: [],
  fastPreferred: false,
  modelParameterOptions: [],
  parameterVariants: [],
  defaultModelParameters: {},
  savedModelParameters: {},
};
const RAIL_PROJECTS = [
  { path: 'C:/work/app', name: 'app' },
  { path: 'C:/work/other', name: 'other' },
];
const railBranch = (name, current = false) => ({ name, current, remote: false, upstream: '' });
const RAIL_PROJECT_MENU = {
  workspace: {
    projectPath: 'C:/work/app',
    repoCommonDir: 'C:/work/app/.git',
    cwd: 'C:/work/app',
    worktreeId: null,
    branch: 'main',
    baseCommit: null,
    mergeTarget: 'main',
    revision: 0,
    transition: { state: 'idle', txId: null },
  },
  branches: [railBranch('main', true), railBranch('dev')],
  occupancy: [
    { branch: 'main', kind: 'current' },
    { branch: 'dev', kind: 'free' },
  ],
  retainedWorktree: null,
};

/** Panes of a cell each: the session panel and the pane's conversation (the composer dock), with a retained one behind
 *  it when asked. `calls` records what the draft's controls staged. */
async function railPanes(t, projectMenu = () => RAIL_PROJECT_MENU) {
  const { ConversationComposerDock } = await import('./conversation-pane-composer-dock.tsx');
  const { SessionRailCard } = await import('./SessionRailCard.tsx');
  const { SurfaceActiveContext } = await import('./surface-activity.ts');
  const { storeWorkflowOptions } = await import('./workflow-options-cache.ts');
  const { clearBranchMenuCache } = await import('./branch-menu.tsx');
  // The dock loads the panel's body lazily: loaded here, it resolves within a render's settling.
  await import('./SessionRail.tsx');
  const calls = [];
  const noop = () => {};
  const mounted = await mount(
    t,
    null,
    {
      rendererDiagnostic: noop,
      listProviderModels: async () => [RAIL_MODEL],
      sessionStreamPosition: async () => ({ epoch: 'unfed', seq: 1, order: 1 }),
      invokeCapability: async (request) => {
        if (request.capability === 'getProviderSetup')
          return { value: { api: [{ id: 'openai', authenticated: true }] } };
        if (request.capability === 'getProjectBranchMenu') return { value: await projectMenu() };
        return { value: null };
      },
    },
    (window) => {
      window.HTMLElement.prototype.scrollIntoView ??= noop;
      // React's input-event fallback for an engine without `input` events, which jsdom looks like to it.
      window.HTMLElement.prototype.attachEvent ??= noop;
      window.HTMLElement.prototype.detachEvent ??= noop;
      if (!globalThis.ResizeObserver) {
        globalThis.ResizeObserver = class {
          observe() {}
          unobserve() {}
          disconnect() {}
        };
        t.after(() => delete globalThis.ResizeObserver);
      }
    }
  );
  clearBranchMenuCache();
  storeWorkflowOptions([
    { value: 'default', label: 'Default', active: true },
    { value: 'review', label: 'Review', active: false },
  ]);
  const actionCache = new Map();
  const actions = new Proxy(
    {},
    {
      get: (_, name) => {
        if (!actionCache.has(name))
          actionCache.set(name, name === 'composerInvokeResult' ? (action) => action() : noop);
        return actionCache.get(name);
      },
    }
  );
  const island = {
    wrapSubmit: (submit) => submit,
    approval: null,
    islandFlash: null,
    quotaCard: null,
    quotaResume: null,
  };
  const submission = {
    goalSubmissionId: '',
    reviewItems: [],
    steerItems: [],
    pendingPromptIds: [],
    holdSlashCommand: noop,
    actions,
  };
  const conversation = (selection, leafId) => {
    const draft = selection.kind === 'new';
    const snapshot = draft ? {} : { sessionId: selection.id, ...selection.route };
    return React.createElement(ConversationComposerDock, {
      snapshot,
      routeSnapshot: snapshot,
      sessionAddress: draft ? '' : selection.id,
      promotedDraftId: selection.promotedDraftId,
      transitioning: false,
      composerFocusRequest: 0,
      projects: RAIL_PROJECTS,
      showProjectSelector: draft,
      activeProjectPath: selection.projectPath ?? 'C:/work/app',
      activeProjectLabel: 'app',
      onClearProject: () => calls.push(['clear']),
      onSelectProject: (path) => calls.push(['project', path]),
      draftWorkflow: null,
      onDraftWorkflow: draft ? (workflow) => calls.push(['workflow', workflow]) : undefined,
      draftOrchestrationMode: draft ? 'none' : null,
      onDraftOrchestrationMode: draft ? (mode) => calls.push(['mode', mode]) : undefined,
      draftModelSelection: draft ? { provider: RAIL_MODEL.provider, model: RAIL_MODEL.model, effort: 'high' } : null,
      onDraftModelSelection: draft ? (selected) => calls.push(['model', selected]) : undefined,
      contextIndicator: null,
      usageReadout: null,
      goalIsland: null,
      onAddProject: (onAdded) => {
        calls.push(['add']);
        onAdded?.('C:/work/new');
      },
      onMoveSessionToProject: async (sessionId, path) => {
        calls.push(['move', sessionId, path]);
      },
      paneLeafId: leafId,
      draftMode: draft,
      draftId: draft ? selection.draftId : '',
      agentMode: false,
      reviewActive: true,
      dropTargetRef: { current: null },
      routeProject: snapshot.currentProject ?? 'C:/work/app',
      island,
      submission,
      settledItems: [],
      openFile: noop,
      recoveryScope: `${leafId}:${draft ? selection.draftId : selection.id}`,
      hasConversation: !draft,
    });
  };
  /** One pane: `selection` its shown tab; `retained` a conversation kept behind it; `rail` false for no panel;
   *  `covered` its panel under a dock at the pane's side. */
  const pane = ({ leafId, selection, retained = null, rail = true, covered = false }) =>
    React.createElement(
      'div',
      { key: leafId, className: 'probe-cell', 'data-leaf': leafId },
      rail &&
        React.createElement(SessionRailCard, {
          leafId,
          sessionId: selection.kind === 'session' ? selection.id : '',
          draftId: selection.kind === 'new' ? selection.draftId : '',
          width: 400,
          reserve: 408,
          covered,
        }),
      React.createElement('div', { 'data-conversation': 'shown' }, conversation(selection, leafId)),
      retained &&
        React.createElement(
          'div',
          { 'data-conversation': 'retained' },
          React.createElement(SurfaceActiveContext.Provider, { value: false }, conversation(retained, leafId))
        )
    );
  const settle = () =>
    act(async () => {
      for (let tick = 0; tick < 5; tick += 1) await new Promise((resolve) => setTimeout(resolve, 0));
    });
  const render = async (...panes) => {
    await act(async () => mounted.root.render(React.createElement(React.Fragment, null, ...panes.map(pane))));
    await settle();
  };
  const cell = (leafId) => mounted.document.querySelector(`[data-leaf="${leafId}"]`);
  const body = (leafId) => cell(leafId).querySelector('.session-rail-body');
  return { ...mounted, calls, pane, render, settle, cell, body };
}

test("a draft beside a session: each pane's panel draws its own conversation, never a retained or another one", async (t) => {
  const view = await railPanes(t);
  // A draft's Project select stands alone; a session's sits in its move row.
  const draftInfo = (leafId) =>
    Boolean(view.body(leafId).querySelector('.session-rail-select')) &&
    !view.body(leafId).querySelector('.session-rail-project');
  const sessionInfo = (leafId) => Boolean(view.body(leafId).querySelector('.session-rail-project'));
  const infos = (leafId) => view.body(leafId).querySelectorAll('[data-category="info"]').length;
  await view.render(
    { leafId: 'left', selection: { kind: 'new', draftId: 'd-left' } },
    { leafId: 'right', selection: { kind: 'session', id: 's-right' }, retained: { kind: 'new', draftId: 'd-right' } }
  );
  assert.deepEqual([infos('left'), draftInfo('left'), sessionInfo('left')], [1, true, false], 'the draft pane');
  assert.deepEqual(
    [infos('right'), sessionInfo('right')],
    [1, true],
    'the session pane, its retained draft drawing nothing'
  );
  const retainedComposer = view.cell('right').querySelector('[data-conversation="retained"]');
  assert.ok(retainedComposer.querySelector('.model-trigger'), 'the retained draft keeps its own controls');
  // The tabs swap kinds in each pane.
  await view.render(
    { leafId: 'left', selection: { kind: 'session', id: 's-left' } },
    { leafId: 'right', selection: { kind: 'new', draftId: 'd-right' }, retained: { kind: 'session', id: 's-right' } }
  );
  assert.deepEqual([infos('left'), sessionInfo('left')], [1, true]);
  assert.deepEqual([infos('right'), draftInfo('right'), sessionInfo('right')], [1, true, false]);
  await act(async () => view.root.render(null));
});
