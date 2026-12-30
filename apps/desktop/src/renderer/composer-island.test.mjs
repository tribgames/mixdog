import assert from 'node:assert/strict';
import test, { after } from 'node:test';
import { waitFor } from './test-support/wait-for.mjs';
import React, { act } from 'react';
import { dialogTitled, footButton, footButtons } from './test-support/parts.mjs';
import { installTestDom } from './test-support/test-dom.mjs';
const { overrideConfirmAction } = await import('./app-confirm.tsx');

// Transitive component imports load react-dom before mount() runs. Give its
// one-time event-support detection a DOM; each test still owns a fresh window.
const { restore: restoreBootstrapDom } = installTestDom(null);
after(restoreBootstrapDom);
const [
  { ComposerDock },
  { clearBranchSegmentCache },
  { defaultSessionLaneStore },
  { t: translate },
  { parseIslandGitRequestText },
] = await Promise.all([
  import('./ComposerDock.tsx'),
  import('./WorktreeIslandSegment.tsx'),
  import('./session-lane-store.ts'),
  import('./i18n.ts'),
  import('./island-git-request.ts'),
  import('./island-session-usage.ts'),
]);

function mount(t) {
  const { dom, root } = installTestDom(t, {
    expose: ['HTMLElement', 'Element', 'Node', 'KeyboardEvent', 'MouseEvent', 'MutationObserver', 'getComputedStyle'],
    globals: {
      ResizeObserver: class {
        observe() {}
        unobserve() {}
        disconnect() {}
      },
    },
    rootId: 'root',
  });
  dom.window.matchMedia = () => ({ matches: false, addEventListener() {}, removeEventListener() {} });
  dom.window.requestAnimationFrame = (callback) => dom.window.setTimeout(() => callback(Date.now()), 16);
  dom.window.cancelAnimationFrame = (id) => dom.window.clearTimeout(id);
  // The island lists agents from the same pool feed as the Agents window: the core's `agentPool` section.
  const pushes = new Set();
  let poolEntry = { section: 'agentPool', key: null, revision: 1, value: [] };
  dom.window.mixdogDesktop = {
    sections: {
      core: async () => false,
      snapshot: async () => ({ status: 'ready', entries: [poolEntry] }),
      subscribe: (listener) => {
        pushes.add(listener);
        return () => void pushes.delete(listener);
      },
    },
  };
  // The branch segment remembers each session's last workspace and menu.
  clearBranchSegmentCache();
  t.after(() => defaultSessionLaneStore.clear());
  const publishPool = (rows) =>
    act(async () => {
      poolEntry = { section: 'agentPool', key: null, revision: poolEntry.revision + 1, value: rows };
      for (const push of [...pushes])
        push({ kind: 'sections', changes: [{ section: 'agentPool', key: null, entry: poolEntry }] });
    });
  return { root, document: dom.window.document, window: dom.window, publishPool };
}

const poolAgent = (tag, overrides = {}) => ({
  tag,
  agent: 'worker',
  ownerSessionId: 'island-session',
  stage: 'running',
  status: 'running',
  startedAt: Date.now() - 5_000,
  ...overrides,
});

const dockProps = (overrides = {}) => ({
  sessionId: 'island-session',
  goalSubmissionId: '',
  showProjectSelector: false,
  reviewItems: [],
  reviewActive: true,
  reviewBusy: false,
  reviewSessionId: '',
  reviewCwd: '',
  children: React.createElement('form', { className: 'composer' }),
  ...overrides,
});

/** Resolves once the document satisfies the predicate (checked now and on every DOM change). */
const untilDom = (document, ready) =>
  new Promise((resolve) => {
    if (ready()) return resolve();
    const observer = new document.defaultView.MutationObserver(() => {
      if (!ready()) return;
      observer.disconnect();
      resolve();
    });
    observer.observe(document, { subtree: true, childList: true, attributes: true, characterData: true });
  });

const publish = (snapshot) =>
  act(async () => {
    defaultSessionLaneStore.apply({
      sessionId: 'island-session',
      snapshot: { sessionId: 'island-session', ...snapshot },
    });
  });

test('an agent row with a session is a button that opens it and closes the panel; others stay inert', async (t) => {
  const { root, document, publishPool } = mount(t);
  await publish({
    shellJobs: { count: 1, jobs: [{ taskId: 'job-1', command: 'npm test', startedAt: Date.now() - 5_000 }] },
  });
  const opened = [];
  await act(async () =>
    root.render(React.createElement(ComposerDock, dockProps({ onOpenAgentSession: (...args) => opened.push(args) })))
  );
  await publishPool([
    poolAgent('ask-b', {
      agent: 'reviewer',
      sessionId: 'child-1',
      stage: 'tool_running',
      startedAt: Date.now() - 65_000,
      awaitingUser: 'approval',
    }),
    poolAgent('run-a'),
  ]);
  await act(async () => document.querySelector('.composer-island-seg-agents').click());
  const rows = [...document.querySelectorAll('.agent-pool-row')];
  assert.equal(rows.length, 2);
  // An agent with a session opens it; one without stays disabled.
  assert.equal(rows[0].disabled, false);
  assert.equal(rows[1].disabled, true);
  await act(async () => rows[0].click());
  assert.equal(opened.length, 1);
  assert.equal(opened[0][0], 'child-1');
  assert.equal(opened[0][2], 'island-session');
  assert.equal(document.querySelector('.composer-island-slot').dataset.mode, 'pill', 'panel closed');
  // Shell rows are not openable: their only button is Stop.
  await act(async () => document.querySelector('.composer-island-seg-shell').click());
  assert.equal(document.querySelector('.composer-island-row-open'), null);
  assert.equal(document.querySelector('.composer-island-row button').title, translate('Stop'));
});

test('a pending approval takes over the island; a flash notice replaces any leftover card', async (t) => {
  const { root, document } = mount(t);
  await act(async () =>
    root.render(
      React.createElement(ComposerDock, {
        ...dockProps(),
        approval: React.createElement('article', { className: 'approval-card' }),
      })
    )
  );
  assert.equal(document.querySelector('.composer-island-slot').dataset.mode, 'approval');
  assert.ok(document.querySelector('.composer-island-approval > .approval-card'));
  assert.equal(document.querySelector('.composer-island-pill').hidden, true);
  await act(async () =>
    root.render(
      React.createElement(ComposerDock, {
        ...dockProps(),
        islandFlash: { key: 'elsewhere:1', text: 'Resolved on another device' },
      })
    )
  );
  assert.equal(document.querySelector('.approval-card'), null);
  assert.equal(document.querySelector('.composer-island-flash').textContent, 'Resolved on another device');
});

test('a shell whose termination is unconfirmed reads so and is released only after confirmation', async (t) => {
  const { root, document, window } = mount(t);
  const releases = [];
  const stops = [];
  window.mixdogDesktop.releaseShellJob = async (...args) => {
    releases.push(args);
    return { released: true };
  };
  window.mixdogDesktop.stopShellJob = async (...args) => {
    stops.push(args);
    return { stopped: true };
  };
  let confirmAnswer = false;
  const prompts = [];
  overrideConfirmAction((message) => {
    prompts.push(message);
    return confirmAnswer;
  });
  await publish({
    shellJobs: {
      count: 1,
      jobs: [
        {
          taskId: 'job_held',
          command: 'node server.js',
          cwd: '/work/cart-service',
          startedAt: Date.now() - 5_000,
          terminationUnconfirmed: true,
        },
      ],
    },
  });
  await act(async () => root.render(React.createElement(ComposerDock, dockProps())));
  await act(async () => document.querySelector('.composer-island-seg-shell').click());
  const status = document.querySelector('.composer-island-row .agent-activity-elapsed');
  assert.equal(status.dataset.state, 'unconfirmed');
  assert.equal(status.textContent, translate('Termination unconfirmed'));
  const button = document.querySelector('.composer-island-row button');
  assert.equal(button.textContent, translate('Release anyway'));
  // Declining the confirmation releases nothing.
  await act(async () => button.click());
  assert.equal(prompts.length, 1);
  assert.match(prompts[0], /node server\.js/);
  assert.deepEqual(releases, []);
  confirmAnswer = true;
  await act(async () => document.querySelector('.composer-island-row button').click());
  assert.deepEqual(releases, [['island-session', 'job_held']]);
  assert.deepEqual(stops, [], 'a held shell is released, never re-stopped');
  assert.equal(document.querySelector('.composer-island-row button').textContent, translate('Releasing…'));
});

test('Stop calls stopShellJob once; a refused stop keeps the row running with a retry', async (t) => {
  t.mock.timers.enable({ apis: ['Date'], now: 5_000_000 });
  const { root, document, window } = mount(t);
  const calls = [];
  let result = { stopped: false, error: 'busy' };
  window.mixdogDesktop.stopShellJob = async (...args) => {
    calls.push(args);
    return result;
  };
  await publish({
    shellJobs: {
      count: 1,
      jobs: [{ taskId: 'j1', command: 'npm test', cwd: '/work/cart-service', startedAt: Date.now() - 5_000 }],
    },
  });
  await act(async () => root.render(React.createElement(ComposerDock, dockProps())));
  await act(async () => document.querySelector('.composer-island-seg-shell').click());
  assert.equal(document.querySelector('.composer-island-shell-command').title, 'npm test\n/work/cart-service');
  assert.match(document.querySelector('.composer-island-row .agent-activity-elapsed').textContent, /^0:0\d$/);
  await act(async () => document.querySelector('.composer-island-row button').click());
  assert.deepEqual(calls, [['island-session', 'j1']]);
  assert.equal(document.querySelector('.composer-island-row-error').textContent, translate("Island: Couldn't stop"));
  assert.equal(document.querySelector('.composer-island-row .agent-activity-elapsed').dataset.state, 'running');
  const retry = document.querySelector('.composer-island-row button');
  assert.equal(retry.textContent, translate('Retry'));
  result = { stopped: true };
  await act(async () => retry.click());
  assert.equal(calls.length, 2);
  assert.equal(document.querySelector('.composer-island-row-error'), null);
  const button = document.querySelector('.composer-island-row button');
  assert.equal(button.textContent, translate('Island: Stopping…'));
  assert.equal(button.disabled, true);
  // The status feed lists it as finished (cancelled): Stopped + Dismiss.
  await publish({
    shellJobs: {
      count: 0,
      jobs: [],
      finished: [
        { taskId: 'j1', command: 'npm test', status: 'cancelled', exitCode: 1, startedAt: 1, finishedAt: 6_000 },
      ],
    },
  });
  await waitFor(
    () =>
      document.querySelector('.composer-island-row .agent-activity-elapsed')?.textContent ===
      translate('Island: Stopped')
  );
  assert.equal(
    document.querySelector('.composer-island-row .agent-activity-elapsed').textContent,
    translate('Island: Stopped')
  );
  assert.equal(document.querySelector('.composer-island-row button').title, translate('Dismiss'));
});

test('a shell whose termination is unconfirmed offers Stop beside Release anyway, and Stop ends its survivors without a release', async (t) => {
  const { root, document, window } = mount(t);
  const stops = [];
  const releases = [];
  let stopResult = { stopped: false, unconfirmed: true };
  window.mixdogDesktop.stopShellJob = async (...args) => {
    stops.push(args);
    return stopResult;
  };
  window.mixdogDesktop.releaseShellJob = async (...args) => {
    releases.push(args);
    return { released: true };
  };
  const prompts = [];
  overrideConfirmAction((message) => {
    prompts.push(message);
    return true;
  });
  const job = {
    taskId: 'job_survivor',
    command: 'ping -t localhost',
    cwd: '/work/cart-service',
    startedAt: Date.now() - 5_000,
    terminationUnconfirmed: true,
  };
  await publish({ shellJobs: { count: 1, jobs: [job] } });
  await act(async () => root.render(React.createElement(ComposerDock, dockProps())));
  await act(async () => document.querySelector('.composer-island-seg-shell').click());
  const labels = () =>
    [...document.querySelectorAll('.composer-island-row button')].map((b) => b.title || b.textContent);
  assert.deepEqual(labels(), [translate('Release anyway'), translate('Stop')]);

  // A stop that cannot confirm fails visibly; Release anyway stays reachable.
  await act(async () => document.querySelectorAll('.composer-island-row button')[1].click());
  assert.deepEqual(stops, [['island-session', 'job_survivor']]);
  assert.deepEqual(prompts, [], 'stopping asks no release confirmation');
  assert.deepEqual(releases, []);
  await untilDom(document, () => labels().includes(translate('Retry')));
  assert.deepEqual(labels(), [translate('Release anyway'), translate('Retry')]);
  assert.equal(document.querySelector('.composer-island-row-error').textContent, translate("Island: Couldn't stop"));

  // Retrying stops again and shows it in flight, not as a release.
  stopResult = { stopped: true };
  await act(async () => document.querySelectorAll('.composer-island-row button')[1].click());
  assert.equal(stops.length, 2);
  assert.deepEqual(releases, []);
  assert.deepEqual(labels(), [translate('Island: Stopping…')]);
  assert.equal(document.querySelector('.composer-island-row button').disabled, true);
});

/** An agent row's token figure in words, a line of its tooltip and description. */
const rowFigure = (tokens) => translate('Total {{tokens}} tokens', { tokens, defaultValue: '{{tokens}} tokens' });
/** The figure an agent row's tooltip gives for its total ("300k"), or null when it gives none. */
const rowTokensOf = (row) => {
  const [before, after] = rowFigure('\u0000').split('\u0000');
  const literal = (text) => text.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
  const pattern = new RegExp(`^${literal(before)}(.+)${literal(after)}$`);
  for (const line of row.title.split('\n')) {
    const match = pattern.exec(line);
    if (match) return match[1];
  }
  return null;
};
/** The footer's items in the composer readout's worded form, its `·`
 *  separators left out. */
const summaryParts = (summary) => [...summary.children].map((part) => part.textContent.replace(/·$/, ''));
const usageSummary = (tokens, percent, cost) => [
  translate('Total {{tokens}} tokens', { tokens, defaultValue: '{{tokens}} tokens' }),
  translate('Cache hit {{percent}}', { percent }),
  // The amount alone: its tooltip names it.
  cost,
];

/** A getSessionUsage answer in the ledger's terms. */
const ledgerUsage = (
  tokens,
  { cacheRead = 0, input = tokens - cacheRead, costUsd = 0, unpriced = 0, unmeasured = 0 } = {}
) => ({
  turns: 2,
  input,
  output: 0,
  cacheRead,
  cacheWrite: 0,
  tokens,
  unmeasuredTurns: unmeasured,
  costUsd,
  costKnownTurns: 2 - unpriced,
  costUnpricedTurns: unpriced,
});

async function usagePanel(t, answer) {
  const { root, document, window, publishPool } = mount(t);
  const reads = [];
  let onRead = null;
  const read = new Promise((resolve) => {
    onRead = resolve;
  });
  window.mixdogDesktop.invokeCapability = async (request) => {
    if (request.capability !== 'getSessionUsage') return { value: null };
    reads.push(request);
    onRead?.();
    return { value: answer };
  };
  await act(async () => root.render(React.createElement(ComposerDock, dockProps())));
  await publishPool([
    poolAgent('run-a', { sessionId: 's-a' }),
    poolAgent('done-b', { sessionId: 's-b', stage: 'done', status: 'done' }),
    poolAgent('ask-c', { sessionId: 's-c', awaitingUser: 'approval' }),
  ]);
  await act(async () => {
    document.querySelector('.composer-island-seg-agents').click();
    await read;
  });
  const summary = document.querySelector('.composer-island-summary');
  const rowTokens = Object.fromEntries(
    [...document.querySelectorAll('.composer-island-agent-item')].map((item) => [
      item.querySelector('.agent-pool-row').dataset.agentTag,
      rowTokensOf(item.querySelector('.agent-pool-row')),
    ])
  );
  return { reads, summary, rowTokens, document };
}

test('an unpriced turn makes only the cost a floor in the agents summary', async (t) => {
  const { summary } = await usagePanel(t, {
    ...ledgerUsage(1_000, { cacheRead: 500, costUsd: 1 }),
    agents: ledgerUsage(300, { cacheRead: 150, costUsd: 1, unpriced: 1 }),
    sessions: { 's-a': ledgerUsage(100, { unpriced: 1 }), 's-b': ledgerUsage(100), 's-c': ledgerUsage(100) },
  });
  // The priced turns' cost, plain like every figure: only its tooltip says it is a lower bound, naming no mark.
  assert.deepEqual(summaryParts(summary), usageSummary('300', '50.0%', '$1.00'));
  const note = translate(
    'Some usage was not reported by its provider or has no known price; this figure is a lower bound.'
  );
  assert.deepEqual(
    [...summary.children].map((part) => part.title.split('\n').length > 1 && part.title.split('\n').at(-1)),
    [false, false, note]
  );
});

test("the usage summary model reads the agents' total and marks floors", async () => {
  const { islandUsageSummary, islandUsageSessionIds } = await import('./island-session-usage.ts');
  assert.deepEqual(islandUsageSessionIds(['a', 'bad id', 'a', 'b:c', 'd']), ['a', 'd']);
  const lead = ledgerUsage(100, { cacheRead: 50, costUsd: 0.1 });
  // The agents' figure is the ledger's total of every agent, closed ones
  // included; a listed row shows its own.
  const exact = islandUsageSummary(
    {
      ...lead,
      agents: ledgerUsage(80, { cacheRead: 20, costUsd: 0.4 }),
      sessions: { x: ledgerUsage(50, { costUsd: 0.2 }) },
    },
    ['x']
  );
  // The Lead's 100 tokens, its cache reads and its cost are its own readout's.
  assert.equal(exact.agentTokens, 80);
  assert.equal(exact.cacheHitRate, 20 / 80);
  assert.equal(exact.costUsd, 0.4);
  assert.deepEqual([...exact.agentRowTokens], [['x', 50]]);
  // No agents: nothing used, exactly.
  assert.equal(islandUsageSummary({ ...lead, agents: { ...ledgerUsage(0), turns: 0 } }, []).agentTokens, 0);
  // Without an agents total there is no figure.
  assert.equal(islandUsageSummary(lead, []).agentTokens, null);
  // An unmeasured Lead turn leaves the agents' figures exact.
  const noLead = islandUsageSummary({ ...ledgerUsage(100, { unmeasured: 1 }), agents: ledgerUsage(50) }, []);
  assert.deepEqual([noLead.agentTokens, noLead.cacheHitRate, noLead.costUsd, noLead.agentsFloor], [50, 0, 0, false]);
  // A session with no turns at all has no cost to show.
  const idle = { ...ledgerUsage(0), turns: 0, costKnownTurns: 0 };
  assert.equal(islandUsageSummary({ ...idle, agents: idle }, []).costUsd, null);
  assert.equal(islandUsageSummary(null, []).agentTokens, null);
});

async function mountFilesMenu(t) {
  const { root, document, window } = mount(t);
  window.mixdogDesktop.setTitleBarDimmed = () => {};
  await import('./TurnReview');
  const state = { calls: [], cleared: false, refuse: '', opened: 0 };
  window.mixdogDesktop.invokeCapability = async (request) => {
    state.calls.push(request);
    if (request.capability === 'clearSessionChangeHistory') {
      if (state.refuse) throw new Error(state.refuse);
      state.cleared = true;
      return { value: { turns: 12 } };
    }
    // The turn review read carries the retained turn count Delete history removes.
    if (request.capability === 'getTurnReviewDiff') {
      return {
        value: { supported: true, authoritative: true, files: [], patch: '', historyTurns: state.cleared ? 0 : 12 },
      };
    }
    if (request.capability !== 'getSessionReviewDiff') return { value: { supported: true, files: [], patch: '' } };
    // No Git here (no gitReview): the island counts the session diff.
    const files = state.cleared
      ? []
      : [
          { path: 'src/a.ts', status: 'M', additions: 3, deletions: 1 },
          { path: 'b.ts', status: 'A', additions: 2, deletions: 0 },
        ];
    return { value: { supported: true, authoritative: true, complete: true, patch: '', files } };
  };
  await act(async () =>
    root.render(
      React.createElement(
        ComposerDock,
        dockProps({
          reviewSessionId: 'island-files',
          reviewCwd: 'C:/work',
          reviewItems: [{ kind: 'turndone', id: 'island-done' }],
          onOpenSessionDiff: () => state.opened++,
        })
      )
    )
  );
  const segment = () => document.querySelector('.turn-review-segment');
  const menu = () => document.querySelector('.turn-review-files-menu');
  const flush = () => act(async () => new Promise((resolve) => setTimeout(resolve, 0)));
  await flush();
  return {
    document,
    window,
    state,
    segment,
    menu,
    flush,
    all: () => [...(menu()?.querySelectorAll('[role="menuitem"]') ?? [])],
    fileRows: () => [...(menu()?.querySelectorAll('.turn-review-files-row') ?? [])],
    // [View changes, Delete history], fixed under the list.
    items: () => {
      const foot = [...(menu()?.querySelectorAll('.turn-review-files-foot [role="menuitem"]') ?? [])];
      return [foot[1], foot[0]];
    },
    dialog: () => document.querySelector('.mx-dialog-card'),
    pressEscape: () => act(async () => document.dispatchEvent(new window.KeyboardEvent('keydown', { key: 'Escape' }))),
  };
}

test('Delete history asks first in a modal with Cancel focused; Escape and Cancel change nothing', async (t) => {
  const { document, window, state, segment, items, dialog } = await mountFilesMenu(t);
  await act(async () => segment().click());
  await act(async () => items()[1].click());
  assert.equal(dialog().querySelector('h2').textContent, "Delete this session's change history?");
  assert.equal(
    dialog().querySelector('p').textContent,
    'Retained changes and Undo/Reapply for 12 turns will be permanently removed. Current files, conversation and Git history stay unchanged.'
  );
  const buttons = () => [...dialog().querySelectorAll('footer button')];
  assert.deepEqual(
    buttons().map((button) => button.textContent),
    ['Cancel', 'Delete history']
  );
  assert.equal(document.activeElement, buttons()[0], 'Cancel is the default');
  assert.equal(dialog().getAttribute('aria-modal'), 'true');
  // A real modal: Tab and Shift+Tab cycle inside it.
  const controls = () => [...dialog().querySelectorAll('button')];
  const tab = (shiftKey = false) =>
    act(async () =>
      document.activeElement.dispatchEvent(new window.KeyboardEvent('keydown', { key: 'Tab', shiftKey, bubbles: true }))
    );
  const [closeButton, , deleteButton] = controls();
  deleteButton.focus();
  await tab();
  assert.equal(document.activeElement, closeButton, 'Tab wraps inside the dialog');
  await tab(true);
  assert.equal(document.activeElement, deleteButton, 'Shift+Tab wraps back');
  // Escape cancels and focus returns to the Files segment.
  await act(async () =>
    document.activeElement.dispatchEvent(new window.KeyboardEvent('keydown', { key: 'Escape', bubbles: true }))
  );
  assert.equal(dialog(), null);
  assert.equal(document.activeElement, segment());
  // So does Cancel.
  await act(async () => segment().click());
  await act(async () => items()[1].click());
  await act(async () => buttons()[0].click());
  assert.equal(dialog(), null);
  assert.equal(document.activeElement, segment());
  assert.equal(state.calls.filter((call) => call.capability === 'clearSessionChangeHistory').length, 0);
});

test('a refused Delete history (a running turn) shows its reason in the reopened menu and deletes nothing', async (t) => {
  const { state, segment, menu, items, dialog, flush, pressEscape } = await mountFilesMenu(t);
  state.refuse = 'Change history cannot be deleted while this session is running a turn';
  await act(async () => segment().click());
  await act(async () => items()[1].click());
  await act(async () => dialog().querySelectorAll('footer button')[1].click());
  await flush();
  assert.match(menu().querySelector('.error-notice').textContent, /while a response is running/);
  assert.ok(segment(), 'nothing was deleted');
  await pressEscape();
});

test("confirming Delete history clears this session's history and the segment leaves", async (t) => {
  const { document, state, segment, items, dialog, flush } = await mountFilesMenu(t);
  await act(async () => segment().click());
  await act(async () => items()[1].click());
  await act(async () => dialog().querySelectorAll('footer button')[1].click());
  await flush();
  const clears = state.calls.filter((call) => call.capability === 'clearSessionChangeHistory');
  assert.deepEqual(
    clears.map((call) => [call.sessionId, call.args]),
    [['island-files', []]]
  );
  await untilDom(document, () => segment() === null);
  assert.equal(segment(), null, 'an empty history hides the segment');
});

const worktreeWorkspace = (overrides = {}) => ({
  projectPath: '/repo',
  repoCommonDir: '/repo/.git',
  cwd: '/data/worktrees/fix-login',
  worktreeId: 'wt-1',
  branch: 'mixdog/fix-login',
  baseCommit: 'abc123',
  mergeTarget: 'main',
  revision: 4,
  transition: { state: 'idle', txId: null },
  ...overrides,
});

const projectWorkspace = (overrides = {}) =>
  worktreeWorkspace({ worktreeId: null, cwd: '/repo', branch: 'main', mergeTarget: null, ...overrides });
const islandBranch = (name, current = false) => ({ name, current, remote: false, upstream: '' });
const projectMenu = () => ({
  workspace: projectWorkspace(),
  branches: [islandBranch('main', true), islandBranch('pr-67'), islandBranch('ext')],
  occupancy: [
    { branch: 'main', kind: 'current' },
    { branch: 'pr-67', kind: 'free' },
    { branch: 'ext', kind: 'external', path: '/elsewhere' },
  ],
  retainedWorktree: null,
});
const worktreeMenu = () => ({
  workspace: worktreeWorkspace(),
  branches: [islandBranch('main', true), islandBranch('mixdog/fix-login')],
  occupancy: [
    { branch: 'main', kind: 'current' },
    { branch: 'mixdog/fix-login', kind: 'session', sessionId: 'island-session' },
  ],
  retainedWorktree: null,
});

async function mountWorktreeMerge(t, reply) {
  // The flash expires on a timer: tick a mocked clock instead of waiting it out.
  t.mock.timers.enable({ apis: ['setTimeout', 'Date'], now: 5_000_000 });
  const { root, document, window } = mount(t);
  const calls = [];
  const state = { reply };
  window.mixdogDesktop.invokeCapability = async (request) => {
    if (request.capability === 'getBranchMenu') return { value: worktreeMenu() };
    // The git action's change read is not a worktree call.
    if (request.capability === 'getSessionReviewDiff') return { value: null };
    // The clean-up button's read-only preview is not a worktree action.
    if (request.capability === 'previewWorktreeCleanup') return { value: { hasCandidates: true } };
    calls.push(request);
    return { value: state.reply };
  };
  const render = (props) =>
    act(async () =>
      root.render(React.createElement(ComposerDock, dockProps({ workspace: worktreeWorkspace(), ...props })))
    );
  await render({});
  const segment = () => document.querySelector('.composer-island-seg-worktree');
  const menu = () => document.querySelector('.composer-island-branch-panel');
  const item = (id) => menu().querySelector(`[data-action-id="${id}"]`);
  const popup = () => dialogTitled();
  const footer = () => footButtons();
  return {
    document,
    calls,
    state,
    render,
    segment,
    menu,
    item,
    popup,
    footer,
    flash: () => document.querySelector('.composer-island-flash'),
    runMerge: async () => {
      await act(async () => segment().click());
      await act(async () => item('merge').click());
      await act(async () => footer()[1].click());
    },
  };
}

const MERGE_CONFLICTS = { merged: false, target: 'main', commit: null, conflicts: ['src/login.ts', 'src/session.ts'] };

test('Merge asks in the confirm popup before running; a conflicting preflight names the files in a Close-only popup', async (t) => {
  const { calls, segment, menu, item, popup, footer } = await mountWorktreeMerge(t, MERGE_CONFLICTS);
  await act(async () => segment().click());
  // Merge closes the menu and asks in the confirm popup: nothing runs yet.
  await act(async () => item('merge').click());
  assert.equal(menu(), null);
  assert.equal(calls.length, 0);
  assert.ok(dialogTitled('Merge mixdog/fix-login into main?'));
  assert.deepEqual(
    footer().map((node) => node.textContent),
    ['Cancel', 'Merge']
  );
  await act(async () => footer()[1].click());
  assert.deepEqual(calls, [
    {
      capability: 'mergeWorkspace',
      args: [{ confirmed: true, target: 'main', expectedRevision: 4, cleanup: true }],
      sessionId: 'island-session',
    },
  ]);
  // A conflicting preflight changed nothing: a popup names the files, with Close only.
  assert.match(
    dialogTitled("Couldn't merge").querySelector('.mx-dialog-text').textContent,
    /src\/login\.ts, src\/session\.ts/
  );
  assert.deepEqual(
    footer().map((node) => node.textContent),
    ['Close']
  );
  await act(async () => footer()[0].click());
  assert.equal(popup(), null);
});

test('a refused cleanup keeps the worktree but the merge still reads as done', async (t) => {
  const { popup, flash, runMerge } = await mountWorktreeMerge(t, {
    merged: true,
    target: 'main',
    commit: 'fed789',
    cleanup: { removed: false, code: 'WORKTREE_DIRTY' },
  });
  await runMerge();
  assert.equal(popup(), null, 'never "Couldn\'t merge"');
  assert.equal(flash().textContent, 'Merged mixdog/fix-login into main; the worktree was kept');
});

test('removing the worktree asks in a danger popup and a refusal shows in a popup', async (t) => {
  const { root, document, window } = mount(t);
  const calls = [];
  window.mixdogDesktop.invokeCapability = async (request) => {
    if (request.capability === 'getBranchMenu') return { value: worktreeMenu() };
    // The git action's change read is not a worktree call.
    if (request.capability === 'getSessionReviewDiff') return { value: null };
    // The clean-up button's read-only preview is not a worktree action.
    if (request.capability === 'previewWorktreeCleanup') return { value: { hasCandidates: true } };
    calls.push(request);
    throw new Error('WORKTREE_DIRTY: The worktree has uncommitted changes.');
  };
  await act(async () => root.render(React.createElement(ComposerDock, dockProps({ workspace: worktreeWorkspace() }))));
  const menu = () => document.querySelector('.composer-island-branch-panel');
  const segment = () => document.querySelector('.composer-island-seg-worktree');
  // Escape closes the menu and hands focus back to the segment.
  await act(async () => segment().click());
  await act(async () =>
    menu()
      .querySelector('[data-action-id]')
      .dispatchEvent(new window.KeyboardEvent('keydown', { key: 'Escape', bubbles: true }))
  );
  assert.equal(menu(), null);
  assert.equal(document.activeElement, segment());
  await act(async () => segment().click());
  await act(async () => menu().querySelector('[data-action-id="remove"]').click());
  assert.equal(calls.length, 0);
  const confirm = dialogTitled('Remove this worktree?').querySelector('.mx-dialog-foot .is-danger');
  assert.equal(confirm.textContent, 'Remove');
  await act(async () => confirm.click());
  assert.deepEqual(calls, [
    { capability: 'removeWorktree', args: [{ expectedRevision: 4 }], sessionId: 'island-session' },
  ]);
  assert.equal(
    dialogTitled("Couldn't remove the worktree").querySelector('.mx-dialog-text').textContent,
    'The worktree has uncommitted changes.'
  );
});

test('a worktree on an existing branch (no merge target of its own) merges into the project folder branch', async (t) => {
  const { root, document, window } = mount(t);
  const calls = [];
  const workspace = worktreeWorkspace({
    cwd: '/data/worktrees/dev',
    worktreeId: 'dev',
    branch: 'dev',
    mergeTarget: null,
  });
  window.mixdogDesktop.invokeCapability = async (request) => {
    if (request.capability === 'getBranchMenu') {
      return {
        value: {
          workspace,
          branches: [islandBranch('trunk', true), islandBranch('dev')],
          occupancy: [
            { branch: 'trunk', kind: 'current' },
            { branch: 'dev', kind: 'session', sessionId: 'island-session' },
          ],
          retainedWorktree: null,
        },
      };
    }
    if (request.capability === 'getSessionReviewDiff') return { value: null };
    // The clean-up button's read-only preview is not a worktree action.
    if (request.capability === 'previewWorktreeCleanup') return { value: { hasCandidates: true } };
    calls.push(request);
    return { value: { merged: true, target: 'trunk', commit: 'abc999' } };
  };
  await act(async () => root.render(React.createElement(ComposerDock, dockProps({ workspace }))));
  const segment = () => document.querySelector('.composer-island-seg-worktree');
  const menu = () => document.querySelector('.composer-island-branch-panel');
  await act(async () => segment().click());
  // The menu read (the project folder's branch) settles.
  await act(async () => new Promise((resolve) => setTimeout(resolve, 0)));
  const merge = menu().querySelector('[data-action-id="merge"]');
  assert.ok(merge, 'Merge is offered');
  assert.equal(merge.getAttribute('aria-label'), 'Merge into trunk');
  await act(async () => merge.click());
  assert.match(
    dialogTitled('Merge dev into trunk?').querySelector('.mx-dialog-text').textContent,
    /The project folder must be on trunk/
  );
  await act(async () => footButton('Merge').click());
  assert.deepEqual(calls, [
    {
      capability: 'mergeWorkspace',
      args: [{ confirmed: true, target: 'trunk', expectedRevision: 4, cleanup: true }],
      sessionId: 'island-session',
    },
  ]);
});

function mountBranchLock(t) {
  const mounted = mount(t);
  const { root, document, window } = mounted;
  const calls = [];
  window.mixdogDesktop.invokeCapability = async (request) => {
    calls.push(request);
    return { value: projectMenu() };
  };
  const render = (props) =>
    act(async () =>
      root.render(React.createElement(ComposerDock, dockProps({ workspace: projectWorkspace(), ...props })))
    );
  const segment = () => document.querySelector('.composer-island-seg-branch');
  const menu = () => document.querySelector('.composer-island-branch-panel');
  return {
    ...mounted,
    calls,
    render,
    menu,
    locked: () => menu().querySelector('[data-kind="worktree"]').getAttribute('aria-disabled') === 'true',
    open: async () => {
      if (menu()) await act(async () => segment().click());
      await act(async () => segment().click());
    },
  };
}

test('while a turn runs the branch menu opens without a warning and no switch starts', async (t) => {
  const { calls, render, menu, open } = mountBranchLock(t);
  await render({ reviewBusy: true });
  await open();
  assert.equal(menu().querySelector('.branch-menu-notice[data-kind="locked"]'), null);
  assert.equal(menu().textContent.includes("Can't switch while work is running"), false);
  assert.equal(
    menu().querySelector('.composer-island-pbody').firstElementChild.classList.contains('branch-menu-search-frame'),
    true
  );
  const state = (kind, name) =>
    menu()
      .querySelector(name ? `[data-kind="${kind}"]:has(> span:first-of-type)` : `[data-kind="${kind}"]`)
      .getAttribute('aria-disabled');
  assert.equal(state('worktree'), 'true');
  assert.equal(state('create'), 'true');
  const rows = [...menu().querySelectorAll('[data-kind="branch"]')];
  assert.equal(rows[0].getAttribute('aria-disabled'), null, 'the current branch stays as it is');
  assert.equal(rows[1].getAttribute('aria-disabled'), 'true');
  await act(async () => menu().querySelector('[data-kind="worktree"]').click());
  await act(async () => rows[1].click());
  assert.deepEqual(
    calls.filter(
      (call) =>
        call.capability !== 'getBranchMenu' &&
        call.capability !== 'getSessionReviewDiff' &&
        // A read-only preview for the clean-up button: it changes nothing.
        call.capability !== 'previewWorktreeCleanup'
    ),
    [],
    'nothing is scheduled or sent'
  );
});

test('an unread message behind the turn, a running agent and a running shell each lock the switch', async (t) => {
  const { publishPool, render, open, locked } = mountBranchLock(t);
  await render({ pendingInput: true });
  await open();
  assert.ok(locked());
  await render({});
  await open();
  assert.equal(locked(), false, 'idle: unlocked');
  await publishPool([poolAgent('run-a')]);
  assert.ok(locked());
  await publishPool([poolAgent('done-a', { stage: 'idle', status: 'idle' })]);
  assert.equal(locked(), false, 'a finished agent does not lock');
  await publish({ shellJobs: { count: 1, jobs: [{ taskId: 'j', command: 'npm run dev', startedAt: Date.now() }] } });
  assert.ok(locked());
});

const tick = () => act(async () => new Promise((resolve) => setTimeout(resolve, 0)));

async function mountBranchTab(t) {
  const { root, document, window } = mount(t);
  const calls = [];
  window.mixdogDesktop.invokeCapability = async (request) => {
    calls.push(request);
    if (request.capability === 'getBranchMenu') return { value: projectMenu() };
    return { value: { revision: 5, workspace: projectWorkspace({ branch: 'pr-67', revision: 5 }) } };
  };
  await act(async () => root.render(React.createElement(ComposerDock, dockProps({ workspace: projectWorkspace() }))));
  const segment = () => document.querySelector('.composer-island-seg-branch');
  return {
    document,
    window,
    calls,
    segment,
    island: () => document.querySelector('.composer-island'),
    panel: () => document.querySelector('.composer-island-branch-panel'),
    open: async () => {
      await act(async () => segment().click());
      await tick();
    },
  };
}

test('a press inside the branch tab keeps it; a branch row switches and the tab collapses', async (t) => {
  const { window, calls, panel, open } = await mountBranchTab(t);
  await open();
  await act(async () =>
    panel()
      .querySelector('input[type="search"]')
      .dispatchEvent(new window.MouseEvent('pointerdown', { bubbles: true }))
  );
  assert.ok(panel());
  await act(async () => panel().querySelector('[data-branch="pr-67"]').click());
  await tick();
  assert.deepEqual(
    calls.filter((call) => call.capability === 'selectBranch').map((call) => call.args[0].branch),
    ['pr-67']
  );
  assert.equal(panel(), null);
});

/** A dock on a Git checkout at `cwd` with `files` uncommitted and `ahead`
 *  commits: the files, branch and git segments all read it. */
async function gitDock(t, { cwd, files = [], ahead = 0, repository = true, pool = [], shells = null }) {
  const mounted = mount(t);
  const { root, window, publishPool } = mounted;
  await import('./TurnReview');
  window.localStorage.removeItem('mixdog.session-changes-source.v1');
  const status = {
    repository,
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
    files: files.map((path) => ({ path, status: 'M', additions: 1, deletions: 0 })),
  };
  const sent = [];
  window.mixdogDesktop.gitStatus = async () => status;
  window.mixdogDesktop.gitReview = async () => ({
    repository,
    root: cwd,
    base: 'HEAD',
    files: files.map((path) => ({ path, status: 'M', additions: 1, deletions: 0, untracked: false })),
  });
  window.mixdogDesktop.submitToSession = async (sessionId, _content, options) => {
    sent.push({ sessionId, action: parseIslandGitRequestText(options.displayText)?.action });
    return true;
  };
  window.mixdogDesktop.invokeCapability = async (request) => {
    if (request.capability === 'getBranchMenu')
      return { value: { ...projectMenu(), workspace: projectWorkspace({ cwd }) } };
    if (request.capability === 'getTurnReviewDiff') {
      return { value: { supported: true, authoritative: true, files: [], patch: '', historyTurns: 1 } };
    }
    return { value: { supported: true, authoritative: true, files: [], patch: '' } };
  };
  if (shells) await publish({ shellJobs: shells });
  const openedDiff = [];
  const props = dockProps({
    workspace: repository ? projectWorkspace({ cwd }) : null,
    reviewSessionId: 'island-session',
    reviewCwd: cwd,
    reviewItems: [{ kind: 'turndone', id: `${cwd}-done` }],
    onOpenSessionDiff: (...args) => openedDiff.push(args),
  });
  const render = () => act(async () => root.render(React.createElement(ComposerDock, props)));
  await render();
  if (pool.length) await publishPool(pool);
  return { ...mounted, sent, openedDiff, render };
}

const gitMain = (document) => document.querySelector('.composer-island-git-main');

test('the git button opens the Git tab; each row runs its own action and nothing is pre-selected', async (t) => {
  const cwd = 'C:/git-pick';
  const { document, sent, openedDiff, render } = await gitDock(t, { cwd, files: ['a.ts', 'b.ts'] });
  await render();
  const flush = () => act(async () => {});
  // The button sends nothing itself: it opens the Git tab (chip, branch ·
  // files, three actions each with its own Run, Source Control).
  const panel = () => document.querySelector('.composer-island-git-panel');
  await act(async () => gitMain(document).click());
  await flush();
  assert.deepEqual(sent, [], 'the button only opens the tab');
  assert.equal(gitMain(document).getAttribute('aria-expanded'), 'true');
  assert.equal(document.querySelector('.composer-island').dataset.expanded, 'git');
  assert.ok(document.querySelector('.composer-island').contains(panel()));
  assert.equal(panel().querySelector('.composer-island-tab').textContent, translate('Git'));
  assert.equal(
    panel().querySelector('.composer-island-phead-meta').textContent,
    `main · ${translate('Files {{count}}', { count: 2 })}`
  );
  const labels = () => [...panel().querySelectorAll('.composer-island-git-label')];
  const runs = () => [...panel().querySelectorAll('.composer-island-git-run')];
  assert.deepEqual(
    labels().map((label) => label.textContent),
    [translate('Create PR'), translate('Commit · push'), translate('Commit')]
  );
  // A row is the action's label and its own Run; no ✓, no pressed state.
  const firstRow = panel().querySelector('.composer-island-git-row');
  assert.deepEqual(
    [...firstRow.children].map((node) => node.className),
    ['composer-island-git-label', 'composer-island-button composer-island-git-run']
  );
  assert.equal(panel().querySelector('[aria-pressed], [data-selected], .composer-island-git-check'), null);
  assert.deepEqual(
    runs().map((run) => [run.textContent, run.getAttribute('aria-label')]),
    [
      [translate('Run'), `${translate('Run')}: ${translate('Create PR')}`],
      [translate('Run'), `${translate('Run')}: ${translate('Commit · push')}`],
      [translate('Run'), `${translate('Run')}: ${translate('Commit')}`],
    ]
  );
  // Clicking the button again closes the tab without sending.
  await act(async () => gitMain(document).click());
  assert.equal(panel(), null);
  assert.deepEqual(sent, []);
  // A row's Run sends that action at once and collapses the tab; the
  // button stays "Git" — nothing is remembered as a choice.
  await act(async () => gitMain(document).click());
  await act(async () => runs()[2].click());
  await flush();
  assert.equal(panel(), null);
  assert.deepEqual(sent, [{ sessionId: 'island-session', action: 'commit' }]);
  assert.equal(gitMain(document).textContent, translate('Git'));
  await act(async () => gitMain(document).click());
  await act(async () => runs()[0].click());
  await flush();
  assert.deepEqual(
    sent.map((entry) => entry.action),
    ['commit', 'pr']
  );
  // The Git footer carries real summary metadata and wires View changes through ComposerDock.
  await act(async () => gitMain(document).click());
  await flush();
  const foot = panel().querySelector('.composer-island-panel-foot');
  assert.equal(
    foot?.querySelector('.composer-island-foot-meta')?.textContent,
    `main · ${translate('Files {{count}}', { count: 2 })}`
  );
  // The phone hides only the branch (the head names it); the counts stay.
  const footBranch = foot.querySelector('.composer-island-foot-meta > .composer-island-foot-branch');
  assert.equal(footBranch?.textContent, 'main · ');
  const viewChanges = foot?.querySelector('.composer-island-button');
  assert.equal(viewChanges?.textContent, translate('Island: View changes'));
  await act(async () => viewChanges.click());
  await flush();
  assert.equal(panel(), null, 'View changes closes the Git panel');
  assert.equal(openedDiff.length, 1, 'View changes triggers the dock changes callback');
  assert.deepEqual(
    sent.map((entry) => entry.action),
    ['commit', 'pr'],
    'View changes sends no git prompt request'
  );
});

test('clicking a background shell row opens its output inside the island panel and back returns to the list', async (t) => {
  const { root, document, window } = mount(t);
  const reads = [];
  window.mixdogDesktop.readShellJobOutput = async (sessionId, taskId, offset, waitMs) => {
    reads.push([sessionId, taskId, offset, waitMs]);
    return {
      found: true,
      running: false,
      status: 'failed',
      exitCode: 1,
      text: 'FAIL src/cart.test.ts\n',
      offset: 0,
      nextOffset: 22,
      truncated: false,
    };
  };
  await publish({
    shellJobs: {
      count: 0,
      jobs: [],
      finished: [
        {
          taskId: 'job_failed',
          command: 'npm test',
          cwd: '/work/shop',
          status: 'failed',
          exitCode: 1,
          startedAt: Date.now() - 8_000,
          finishedAt: Date.now() - 1_000,
        },
      ],
    },
  });
  await act(async () => root.render(React.createElement(ComposerDock, dockProps())));
  await act(async () => document.querySelector('.composer-island-seg-shell').click());
  const row = document.querySelector('.composer-island-row[data-shell-task-id="job_failed"]');
  assert.ok(row, 'shell row is rendered with task id');
  await act(async () => row.click());
  await untilDom(
    document,
    () => document.querySelector('.composer-island-output-log')?.textContent === 'FAIL src/cart.test.ts\n'
  );
  assert.deepEqual(reads, [['island-session', 'job_failed', 0, 0]]);
  const stateEl = document.querySelector('.composer-island-output-state');
  assert.equal(stateEl.dataset.state, 'failed');
  assert.equal(stateEl.textContent, 'Failed · exit code 1');
  await act(async () => document.querySelector('.composer-island-output-back').click());
  assert.equal(document.querySelector('.composer-island-output'), null);
  assert.ok(document.querySelector('.composer-island-row[data-shell-task-id="job_failed"]'));
});
