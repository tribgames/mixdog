import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test, { after } from 'node:test';
import { fileURLToPath } from 'node:url';
import { build } from './test-support/cached-build.mjs';
import puppeteer from 'puppeteer-core';
import React, { act } from 'react';
import { _runIdleReclaimForTest } from './idle-reclaim';
import { dialogTitled, footButton, footButtons } from './test-support/parts.mjs';
import { installTestDom } from './test-support/test-dom.mjs';
import { pageAssets } from './test-support/page-assets.mjs';
import { installVirtualClock } from './test-support/virtual-clock.mjs';
import { openWarmPage } from './test-support/warm-pages.mjs';
import { LEFT_OUT, leftOutLibraries } from './test-support/left-out-libraries.mjs';
const { overrideConfirmAction } = await import('./app-confirm.tsx');

// Transitive component imports load react-dom before mount() runs. Give its
// one-time event-support detection a DOM; each test still owns a fresh window.
const { restore: restoreBootstrapDom } = installTestDom(null);
after(restoreBootstrapDom);
const [
  { ComposerDock },
  { clearBranchSegmentCache },
  { defaultSessionLaneStore },
  { pendingSessionDiffFileRequest },
  { t: translate },
  { parseIslandGitRequestText },
  { MIN_READ_GAP_MS },
] = await Promise.all([
  import('./ComposerDock.tsx'),
  import('./WorktreeIslandSegment.tsx'),
  import('./session-lane-store.ts'),
  import('./session-diff-focus.ts'),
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

test('text input focus and blur do not raise browser event errors', async (t) => {
  const { root, document, window } = mount(t);
  const errors = [];
  window.addEventListener('error', (event) => errors.push(event.message));
  await act(async () =>
    root.render(
      React.createElement(
        ComposerDock,
        dockProps({
          children: React.createElement('input', { onChange() {} }),
        })
      )
    )
  );
  const input = document.querySelector('input');
  await act(async () => input.focus());
  assert.equal(document.activeElement, input);
  await act(async () => input.blur());
  assert.notEqual(document.activeElement, input);
  assert.deepEqual(errors, []);
});

test('a draft and a session mount the island slot even when empty; a phone draft in its own look has none', async (t) => {
  const { root, document } = mount(t);
  const draft = React.createElement(ComposerDock, dockProps({ sessionId: '', showProjectSelector: true }));
  document.documentElement.setAttribute('data-mixdog-mobile-tabs', '');
  await act(async () => root.render(draft));
  assert.ok(document.querySelector('.composer-region'));
  assert.equal(document.querySelector('.composer-island-slot'), null);
  await act(async () => document.documentElement.removeAttribute('data-mixdog-mobile-tabs'));
  assert.equal(document.querySelector('.composer-island-slot').dataset.presence, 'closed');
  await act(async () => root.render(React.createElement(ComposerDock, dockProps())));
  const slot = document.querySelector('.composer-island-slot');
  assert.ok(slot);
  assert.equal(document.querySelectorAll('.composer-island-seg').length, 0, 'nothing to carry, no segment');
  const children = [...document.querySelector('.composer-region').children]
    .filter((node) => !node.querySelector('.composer-tray-body:empty'))
    .map((node) => node.className);
  assert.deepEqual(children, ['composer-island-slot', 'composer']);
});

test('background jobs show as one segment, expand to rows, collapse on Escape and end without a flash', async (t) => {
  const { root, document, window } = mount(t);
  await publish({
    shellJobs: { count: 1, jobs: [{ taskId: 'job-1', command: 'npm test', startedAt: Date.now() - 5_000 }] },
  });
  await act(async () => root.render(React.createElement(ComposerDock, dockProps())));
  const segment = document.querySelector('.composer-island-seg');
  // The count in words with the terminal glyph leading; the command lives in the panel.
  assert.equal(segment.textContent, translate('Island: {{count}} shells', { count: 1 }));
  assert.equal(segment.textContent, '1 shell');
  assert.ok(segment.firstElementChild.classList.contains('composer-island-seg-icon'));
  // Running work is a pulsing dot, not a spinner.
  assert.ok(segment.querySelector('.composer-island-pulse'));
  // The only glyph is the narrow-island icon, never a spinner.
  assert.equal(segment.querySelector('svg:not(.composer-island-seg-icon)'), null);
  await act(async () => segment.click());
  assert.equal(document.querySelector('.composer-island-slot').dataset.mode, 'panel');
  const rows = [...document.querySelectorAll('.composer-island-row')];
  assert.equal(rows.length, 1);
  assert.ok(rows[0].querySelector('.sidebar-resource-icon svg'));
  assert.match(rows[0].textContent, /npm test/);
  assert.equal(rows[0].querySelector('.agent-activity-elapsed').dataset.state, 'running');
  // Stop is a mark: its name is the tooltip and the accessible label.
  assert.equal(rows[0].querySelector('button').title, translate('Stop'));
  assert.equal(rows[0].querySelector('button').getAttribute('aria-label'), `${translate('Stop')}: npm test`);
  await act(async () => document.dispatchEvent(new window.KeyboardEvent('keydown', { key: 'Escape' })));
  assert.equal(document.querySelector('.composer-island-slot').dataset.mode, 'pill');
  await publish({ shellJobs: { count: 0, jobs: [] } });
  await act(() => sleep(40));
  // Finished work leaves quietly: no flash notice.
  assert.equal(document.querySelector('.composer-island-slot').dataset.mode, 'pill');
  assert.equal(document.querySelector('.composer-island-flash'), null);
});

test('agents and shells are counted in separate icon segments that both survive a narrow island', async (t) => {
  const { root, document, publishPool } = mount(t);
  const agent = (tag) => poolAgent(tag);
  const shells = (n) => ({
    count: n,
    jobs: Array.from({ length: n }, (_, i) => ({
      taskId: `j${i}`,
      command: 'npm test',
      startedAt: Date.now() - 5_000,
    })),
  });
  const segments = () => ({
    agents: document.querySelector('.composer-island-seg-agents'),
    shell: document.querySelector('.composer-island-seg-shell'),
  });
  await act(async () => root.render(React.createElement(ComposerDock, dockProps())));
  await publishPool([agent('a'), agent('b')]);
  assert.equal(segments().agents.textContent, '2 agents');
  assert.ok(segments().agents.querySelector('.composer-island-pulse'), 'running agents show as the pulse alone');
  assert.equal(segments().shell, null);
  await publishPool([agent('a')]);
  assert.equal(segments().agents.textContent, '1 agent');
  await publishPool([]);
  await publish({ shellJobs: shells(2) });
  assert.equal(segments().shell.textContent, '2 shells');
  assert.equal(segments().agents, null);
  await publishPool([agent('a'), agent('b')]);
  const { agents, shell } = segments();
  assert.equal(agents.textContent, '2 agents');
  assert.equal(shell.textContent, '2 shells');
  // Narrow keeps both: each carries its glyph and the bare count; the container
  // query only drops the words.
  for (const [seg, count] of [
    [agents, '2'],
    [shell, '2'],
  ]) {
    assert.ok(seg.querySelector('svg.composer-island-seg-icon'));
    assert.equal(seg.querySelector('.composer-island-seg-num').dataset.count, count);
    assert.ok(seg.querySelector('.composer-island-seg-word'));
    assert.ok(seg.querySelector('.composer-island-pulse'), 'the pulsing dot still says running');
  }
});

test('a queued agent reads Queued while a running one shows elapsed time, never Queued', async (t) => {
  const { root, document, publishPool } = mount(t);
  await act(async () => root.render(React.createElement(ComposerDock, dockProps())));
  await publishPool([
    poolAgent('run-a'),
    poolAgent('wait-b', { agent: 'reviewer', stage: 'queued', status: 'queued', startedAt: Date.now() - 1_000 }),
  ]);
  await act(async () => document.querySelector('.composer-island-seg').click());
  const rows = [...document.querySelectorAll('.agent-pool-row')];
  assert.equal(rows.length, 2);
  const queued = rows.filter((row) => row.textContent.includes(translate('Queued')));
  assert.equal(queued.length, 1);
  assert.match(queued[0].textContent, /wait-b/);
  // With only the queued one left, the pill's mark rests as the panel's head mark does: in progress, not at work.
  await publishPool([
    poolAgent('wait-b', { agent: 'reviewer', stage: 'queued', status: 'queued', startedAt: Date.now() - 1_000 }),
  ]);
  const segment = document.querySelector('.composer-island-seg-agents');
  assert.equal(segment.textContent, '1 agent');
  assert.ok(segment.querySelector('.composer-island-dot-idle'), 'a queued agent rests');
  assert.equal(segment.querySelector('.composer-island-pulse'), null);
  assert.ok(document.querySelector('.composer-island-tab .composer-island-mark-slot .composer-island-dot-idle'));
});

test('a continued agent times its current turn, not its session creation', async (t) => {
  const { root, document, publishPool } = mount(t);
  await act(async () => root.render(React.createElement(ComposerDock, dockProps())));
  await publishPool([
    poolAgent('run-a', {
      createdAt: new Date(Date.now() - 7.5 * 3_600_000).toISOString(),
      turnStartedAt: new Date(Date.now() - 5_000).toISOString(),
    }),
  ]);
  await act(async () => document.querySelector('.composer-island-seg').click());
  const row = document.querySelector('.agent-pool-row');
  assert.match(row.textContent, /0:0[0-9]$/);
  assert.doesNotMatch(row.textContent, /7h/);
});

test('an agent blocked on a user approval reads as needing the user, not working', async (t) => {
  const { root, document, publishPool } = mount(t);
  await act(async () => root.render(React.createElement(ComposerDock, dockProps())));
  await publishPool([
    poolAgent('run-a', { turnStartedAt: new Date(Date.now() - 5_000).toISOString() }),
    poolAgent('ask-b', {
      agent: 'reviewer',
      stage: 'tool_running',
      startedAt: Date.now() - 65_000,
      awaitingUser: 'approval',
    }),
  ]);
  const segment = document.querySelector('.composer-island-seg-agents');
  // The pill names the agents alone; how many run is in its tooltip.
  assert.equal(segment.textContent, '2 agents');
  // The agent waiting on the user is in progress, and the pill's mark asks for attention, never the working pulse.
  assert.ok(segment.querySelector('.composer-island-attention'), 'the attention mark');
  assert.equal(segment.querySelector('.composer-island-pulse'), null);
  await act(async () => segment.click());
  const state = (tag) => document.querySelector(`.agent-pool-row[data-agent-tag="${tag}"] .agent-activity-elapsed`);
  assert.equal(document.querySelectorAll('.agent-pool-row').length, 2);
  assert.equal(state('run-a').dataset.state, 'running');
  assert.match(state('run-a').textContent, /\d/);
  assert.equal(state('ask-b').textContent, translate('Waiting for approval'));
});

test('the pill counts the working agents, as shells; finished ones stay listed in their place; the Lead row is not listed', async (t) => {
  const { root, document, publishPool } = mount(t);
  await act(async () => root.render(React.createElement(ComposerDock, dockProps())));
  const segment = () => document.querySelector('.composer-island-seg-agents');
  await publishPool([
    poolAgent('island-session', { agent: 'lead', sessionId: 'island-session', ownerSessionId: 'island-session' }),
    poolAgent('idle-a', { sessionId: 's-idle', stage: 'idle', status: 'idle' }),
    poolAgent('done-b', { sessionId: 's-done', stage: 'done', status: 'done' }),
    poolAgent('stop-c', { sessionId: 's-stop', stage: 'cancelled', status: 'cancelled' }),
    poolAgent('parent-d', { sessionId: 's-parent', stage: 'idle', status: 'idle' }),
    poolAgent('child-e', { sessionId: 's-child', parentSessionId: 's-parent' }),
  ]);
  // Those still at work only: the parent waiting on its child, and the child.
  assert.equal(segment().textContent, '2 agents');
  assert.ok(segment().querySelector('svg.composer-island-seg-icon'));
  assert.ok(segment().querySelector('.composer-island-pulse'));
  await act(async () => segment().click());
  const rows = [...document.querySelectorAll('.agent-pool-row')];
  // In the order they were listed, work or none; a subtree (parent waiting on its running child) whole and indented.
  assert.deepEqual(
    rows.map((row) => row.dataset.agentTag),
    ['idle-a', 'done-b', 'stop-c', 'parent-d', 'child-e']
  );
  assert.equal(rows[4].dataset.agentDepth, String(Number(rows[3].dataset.agentDepth) + 1));
  assert.equal(rows[3].querySelector('.agent-activity-elapsed').dataset.state, 'waiting');
  assert.equal(rows[2].querySelector('.agent-activity-elapsed').dataset.state, 'cancelled');
  // Everything finished: the word without a number, the idle mark, no pulse.
  await publishPool([
    poolAgent('idle-a', { sessionId: 's-idle', stage: 'idle', status: 'idle' }),
    poolAgent('done-b', { sessionId: 's-done', stage: 'done', status: 'done' }),
  ]);
  assert.equal(segment().textContent, translate('Agent'));
  assert.equal(segment().querySelector('.composer-island-seg-num'), null);
  assert.equal(segment().querySelector('.composer-island-pulse'), null);
  assert.ok(segment().querySelector('.composer-island-dot-idle'));
  assert.equal(
    document.querySelector('.composer-island-tab').textContent.includes(translate('Shell {{shell}}', { shell: 0 })),
    false
  );
});

test('a working agent stays listed through a transient idle/done phase and an unprovable lease, until it is idle', async (t) => {
  const { root, document, publishPool } = mount(t);
  await act(async () => root.render(React.createElement(ComposerDock, dockProps())));
  const lead = poolAgent('island-session', {
    agent: 'lead',
    sessionId: 'island-session',
    ownerSessionId: 'island-session',
    stage: 'idle',
    status: 'idle',
  });
  // The progress sweep copies the live runtime phase into the worker row: between
  // turns/steps that phase reads idle/done/error while the worker is still running.
  await publishPool([
    lead,
    poolAgent('between-a', { sessionId: 's-a', status: 'running', stage: 'idle' }),
    poolAgent('between-b', { sessionId: 's-b', status: 'running', stage: 'done' }),
    poolAgent('between-c', { sessionId: 's-c', status: 'running', stage: 'error' }),
    poolAgent('lease-d', { sessionId: 's-d', status: 'unknown', stage: 'unknown' }),
    poolAgent('settled-e', { sessionId: 's-e', status: 'idle', stage: 'idle' }),
  ]);
  assert.equal(document.querySelector('.composer-island-seg-agents').textContent, '4 agents');
  await act(async () => document.querySelector('.composer-island-seg-agents').click());
  assert.deepEqual(
    [...document.querySelectorAll('.agent-pool-row')].map((row) => row.dataset.agentTag),
    ['between-a', 'between-b', 'between-c', 'lease-d', 'settled-e']
  );
  // An actual idle settles a row in its place.
  await publishPool([
    lead,
    poolAgent('between-a', { sessionId: 's-a', status: 'idle', stage: 'idle' }),
    poolAgent('between-b', { sessionId: 's-b', status: 'running', stage: 'streaming' }),
  ]);
  assert.deepEqual(
    [...document.querySelectorAll('.agent-pool-row')].map((row) => [
      row.dataset.agentTag,
      row.querySelector('.agent-activity-elapsed').dataset.state,
    ]),
    [
      ['between-a', 'idle'],
      ['between-b', 'running'],
    ]
  );
});

test('the shell segment counts running shells only; finished ones leave a muted label, then nothing', async (t) => {
  const { root, document } = mount(t);
  const job = (id) => ({ taskId: id, command: 'npm test', startedAt: Date.now() - 5_000 });
  // Failed rows stay until dismissed (a clean exit would dismiss itself).
  const failed = (id) => ({
    taskId: id,
    command: 'npm test',
    status: 'failed',
    exitCode: 1,
    startedAt: 1,
    finishedAt: 6_000,
  });
  await publish({ shellJobs: { count: 1, jobs: [job('count-a')], finished: [failed('count-b')] } });
  await act(async () => root.render(React.createElement(ComposerDock, dockProps())));
  const seg = () => document.querySelector('.composer-island-seg-shell');
  assert.equal(seg().textContent, translate('Island: {{count}} shells', { count: 1 }));
  assert.equal(seg().getAttribute('title'), translate('Shell {{shell}}', { shell: 1 }));
  assert.ok(seg().querySelector('.composer-island-mark-slot .composer-island-pulse'));
  await publish({ shellJobs: { count: 0, jobs: [], finished: [failed('count-a'), failed('count-b')] } });
  await act(() => sleep(40));
  assert.equal(seg().textContent, translate('Shell'), 'the label alone, no number');
  assert.equal(seg().querySelector('.composer-island-seg-num'), null);
  assert.equal(seg().dataset.finished, 'true', 'muted');
  assert.equal(seg().querySelector('.composer-island-pulse'), null);
  await publish({ shellJobs: { count: 0, jobs: [], finished: [] } });
  // Lane publications coalesce per animation frame.
  await act(() => sleep(40));
  assert.equal(seg(), null);
});

test('a clean exit, like a failed one, stays past a minute while its report is coming; the shell panel has no Clean up', async (t) => {
  t.mock.timers.enable({ apis: ['setTimeout', 'Date'], now: 5_000_000 });
  const { root, document } = mount(t);
  const now = Date.now();
  const finished = (id, exitCode, status) => ({
    taskId: id,
    command: `run ${id}`,
    status,
    exitCode,
    startedAt: now - 10_000,
    finishedAt: now,
  });
  await act(async () => root.render(React.createElement(ComposerDock, dockProps())));
  await publish({
    shellJobs: {
      count: 1,
      jobs: [{ taskId: 'auto-run', command: 'npm run dev', cwd: '/w/app', startedAt: now - 6_000 }],
      finished: [finished('auto-ok', 0, 'completed'), finished('auto-fail', 2, 'failed')],
    },
  });
  await act(async () => document.querySelector('.composer-island-seg-shell').click());
  const status = () =>
    [...document.querySelectorAll('.composer-island-row')].map((row) => [
      row.querySelector('.composer-island-shell-command').textContent,
      row.querySelector('.agent-activity-elapsed').textContent,
    ]);
  const [running, ...ended] = status();
  // A running row shows its clock in the right column, like an agent row.
  assert.equal(running[0], 'npm run dev');
  assert.match(running[1], /^0:0\d$/);
  assert.deepEqual(ended, [
    ['run auto-ok', translate('Island: Exited')],
    ['run auto-fail', translate('Failed')],
  ]);
  assert.equal(document.querySelector('.composer-island-shell-command').title, 'npm run dev\n/w/app');
  await act(async () => t.mock.timers.tick(5 * 60_000));
  assert.deepEqual(
    status().map(([command]) => command),
    ['npm run dev', 'run auto-ok', 'run auto-fail'],
    'no finished row leaves before its report is delivered'
  );
  assert.equal(document.querySelector('.composer-island-panel-foot'), null, 'no footer, no Clean up');
});

test('a finished shell stays while its report is coming, leaves once delivered, and at once when it never will be', async (t) => {
  const { root, document } = mount(t);
  const ended = (id, status, exitCode, extra = {}) => ({
    taskId: id,
    command: `run ${id}`,
    status,
    exitCode,
    startedAt: 1,
    finishedAt: 6_000,
    ...extra,
  });
  const owed = ended('owed', 'failed', 2);
  await act(async () => root.render(React.createElement(ComposerDock, dockProps())));
  await publish({
    shellJobs: {
      count: 0,
      jobs: [],
      finished: [
        owed,
        ended('told', 'failed', 1, { delivered: true }),
        ended('gone', 'cancelled', null, { undeliverable: true }),
      ],
    },
  });
  await act(() => sleep(40));
  await act(async () => document.querySelector('.composer-island-seg-shell').click());
  const commands = () =>
    [...document.querySelectorAll('.composer-island-row .composer-island-shell-command')].map(
      (node) => node.textContent
    );
  assert.deepEqual(commands(), ['run owed']);
  assert.equal(document.querySelector('.composer-island-row .agent-activity-elapsed').textContent, translate('Failed'));
  await publish({ shellJobs: { count: 0, jobs: [], finished: [{ ...owed, delivered: true }] } });
  await act(() => sleep(40));
  assert.deepEqual(commands(), []);
});

test('with no shells there is no shell segment, tab or row anywhere in the island', async (t) => {
  const { root, document, publishPool } = mount(t);
  await publish({ shellJobs: { count: 0, jobs: [], finished: [] } });
  await act(async () => root.render(React.createElement(ComposerDock, dockProps())));
  await publishPool([poolAgent('run-a', { sessionId: 's-run' })]);
  assert.equal(document.querySelector('.composer-island-seg-shell'), null);
  await act(async () => document.querySelector('.composer-island-seg-agents').click());
  assert.equal(document.querySelectorAll('.composer-island-tab').length, 1);
  assert.equal(
    document.querySelector('.composer-island-panel').textContent.includes(translate('Shell {{shell}}', { shell: 0 })),
    false
  );
  assert.equal(document.querySelector('.composer-island-row'), null);
  assert.equal(
    document.querySelector('.composer-island-seg-agents').getAttribute('title'),
    `${translate('Agent {{agent}}', { agent: 1 })} · ${translate('Island: Running')} 1`
  );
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

test('without an open action agent rows stay non-interactive', async (t) => {
  const { root, document, publishPool } = mount(t);
  await act(async () => root.render(React.createElement(ComposerDock, dockProps())));
  await publishPool([poolAgent('run-a', { sessionId: 'child-2' })]);
  await act(async () => document.querySelector('.composer-island-seg-agents').click());
  // Clicking is a no-op without an open action, and the panel stays.
  await act(async () => document.querySelector('.agent-pool-row').click());
  assert.equal(document.querySelector('.composer-island-slot').dataset.mode, 'panel');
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
  await act(() => sleep(40));
  assert.equal(
    document.querySelector('.composer-island-row .agent-activity-elapsed').textContent,
    translate('Island: Stopped')
  );
  assert.equal(document.querySelector('.composer-island-row button').title, translate('Dismiss'));
});

test('a stop the runtime could not confirm shows the unconfirmed state at once, not a failure', async (t) => {
  const { root, document, window } = mount(t);
  const calls = [];
  window.mixdogDesktop.stopShellJob = async (...args) => {
    calls.push(args);
    return { stopped: false, unconfirmed: true, error: 'cancellation not confirmed: j1' };
  };
  await publish({
    shellJobs: {
      count: 1,
      jobs: [{ taskId: 'j1', command: 'npm test', cwd: '/work/cart-service', startedAt: Date.now() - 5_000 }],
    },
  });
  await act(async () => root.render(React.createElement(ComposerDock, dockProps())));
  await act(async () => document.querySelector('.composer-island-seg-shell').click());
  await act(async () => document.querySelector('.composer-island-row button').click());
  assert.equal(calls.length, 1);
  assert.equal(document.querySelector('.composer-island-row-error'), null);
  const status = document.querySelector('.composer-island-row .agent-activity-elapsed');
  assert.equal(status.dataset.state, 'unconfirmed');
  assert.equal(status.textContent, translate('Termination unconfirmed'));
  const button = document.querySelector('.composer-island-row button');
  assert.equal(button.textContent, translate('Island: Stopping…'));
  assert.equal(button.disabled, true);
});

test('a stop that ends termination-unconfirmed offers release, and the release works', async (t) => {
  const { root, document, window } = mount(t);
  const stops = [];
  const releases = [];
  window.mixdogDesktop.stopShellJob = async (...args) => {
    stops.push(args);
    return { stopped: true };
  };
  window.mixdogDesktop.releaseShellJob = async (...args) => {
    releases.push(args);
    return { released: true };
  };
  overrideConfirmAction(() => true);
  const job = { taskId: 'j9', command: 'npm run dev', cwd: '/work/cart-service', startedAt: Date.now() - 5_000 };
  await publish({ shellJobs: { count: 1, jobs: [job] } });
  await act(async () => root.render(React.createElement(ComposerDock, dockProps())));
  await act(async () => document.querySelector('.composer-island-seg-shell').click());
  await act(async () => document.querySelector('.composer-island-row button').click());
  assert.deepEqual(stops, [['island-session', 'j9']]);
  const stopping = document.querySelector('.composer-island-row button');
  assert.equal(stopping.textContent, translate('Island: Stopping…'));
  assert.equal(stopping.disabled, true);
  // The host later reports the kill unconfirmed: the stop state is moot.
  await publish({ shellJobs: { count: 1, jobs: [{ ...job, terminationUnconfirmed: true }] } });
  await untilDom(
    document,
    () => document.querySelector('.composer-island-row button')?.textContent === translate('Release anyway')
  );
  const release = document.querySelector('.composer-island-row button');
  assert.equal(release.textContent, translate('Release anyway'));
  assert.equal(release.disabled, false);
  await act(async () => release.click());
  assert.deepEqual(releases, [['island-session', 'j9']]);
  assert.equal(stops.length, 1, 'release is not a second stop');
  assert.equal(document.querySelector('.composer-island-row button').textContent, translate('Releasing…'));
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

test('the agent and shell segments expand the island panel inline', async (t) => {
  const { root, document, publishPool } = mount(t);
  await publish({
    shellJobs: { count: 1, jobs: [{ taskId: 'j1', command: 'npm test', startedAt: Date.now() - 5_000 }] },
  });
  await act(async () => root.render(React.createElement(ComposerDock, dockProps())));
  const started = Date.now();
  await publishPool([
    poolAgent('a', { startedAt: started - 3_000 }),
    poolAgent('r', { agent: 'reviewer', startedAt: started - 2_000 }),
    poolAgent('b', { startedAt: started - 1_000 }),
  ]);
  await act(async () => document.querySelector('.composer-island-seg-agents').click());
  assert.equal(document.querySelector('.composer-island-slot').dataset.mode, 'panel');
  // The panel draws the session panel's list: a fold a kind, in the order its first agent appeared, its agents one
  // line each under it by their own names.
  const list = document.querySelector('.composer-island-panel .composer-island-jobs.composer-island-agents');
  assert.deepEqual(
    [...list.children]
      .filter((child) => !child.matches('.composer-island-col-sizer'))
      .map((child) =>
        child.matches('.composer-island-agent-group')
          ? `${child.querySelector('.composer-island-agent-fold-name').textContent} ${child.querySelector('.composer-island-agent-fold-count').textContent}`
          : child.querySelector('.agent-pool-name').textContent
      ),
    ['Worker 2', 'a', 'b', 'Reviewer 1', 'r']
  );
  assert.equal(list.querySelector('.agent-route-summary, .composer-island-agent-tokens'), null, 'one line a row');
  await act(async () => list.querySelector('.composer-island-agent-fold').click());
  assert.deepEqual(
    [...list.querySelectorAll('.agent-pool-name')].map((name) => name.textContent),
    ['r'],
    'Worker folded'
  );
  await act(async () => document.querySelector('.composer-island-seg-shell').click());
  assert.equal(document.querySelector('.composer-island-jobs .composer-island-shell-command').textContent, 'npm test');
});

test('each segment opens its own panel: a title chip and a close button, no tab switcher', async (t) => {
  const { root, document, window, publishPool } = mount(t);
  await publish({
    shellJobs: { count: 1, jobs: [{ taskId: 'j1', command: 'npm test', startedAt: Date.now() - 5_000 }] },
  });
  await act(async () => root.render(React.createElement(ComposerDock, dockProps())));
  await publishPool([poolAgent('a', { sessionId: 's-a' }), poolAgent('b', { sessionId: 's-b' })]);
  const panel = () => document.querySelector('.composer-island-panel');
  const island = () => document.querySelector('.composer-island');
  const agentsSeg = () => document.querySelector('.composer-island-seg-agents');
  const shellSeg = () => document.querySelector('.composer-island-seg-shell');
  // The head is the chip and the close button, as the session panel's is its name and figures: no state counts.
  const head = () => [...panel().querySelector('.composer-island-phead').children].map((part) => part.className);

  await act(async () => agentsSeg().click());
  assert.equal(island().dataset.expanded, 'agents');
  assert.equal(agentsSeg().getAttribute('aria-expanded'), 'true');
  assert.equal(shellSeg().getAttribute('aria-expanded'), 'false');
  // One chip, not a button: nothing to switch to.
  assert.equal(panel().querySelectorAll('.composer-island-tab').length, 1);
  assert.equal(panel().querySelector('button.composer-island-tab'), null);
  // As the segment writes it: the name, how many, then the mark ("Agents 2 ●").
  assert.equal(panel().querySelector('.composer-island-tab').textContent, `${translate('Agents')}2`);
  assert.ok(
    panel().querySelector(
      '.composer-island-tab .composer-island-head-count + .composer-island-mark-slot .composer-island-pulse'
    )
  );
  assert.deepEqual(head(), ['composer-island-tab', 'composer-island-close']);
  assert.equal(panel().querySelectorAll('.agent-pool-row').length, 2);
  assert.equal(panel().querySelector('.composer-island-shell-command'), null, 'no shell row in the agents panel');
  await act(async () => panel().querySelector('.composer-island-close').click());
  assert.equal(document.querySelector('.composer-island-slot').dataset.mode, 'pill');

  await act(async () => shellSeg().click());
  assert.equal(island().dataset.expanded, 'shells');
  assert.equal(panel().querySelector('button.composer-island-tab'), null);
  assert.equal(panel().querySelector('.composer-island-tab').textContent, `${translate('Shell')}1`);
  assert.equal(panel().querySelectorAll('.agent-pool-row').length, 0, 'no agent row in the shells panel');
  assert.equal(panel().querySelector('.composer-island-summary'), null);
  assert.deepEqual(head(), ['composer-island-tab', 'composer-island-close']);
  assert.equal(panel().querySelector('.composer-island-shell-command').textContent, 'npm test');
  // The same segment toggles its panel shut; Escape closes too.
  await act(async () => shellSeg().click());
  assert.equal(document.querySelector('.composer-island-slot').dataset.mode, 'pill');
  await act(async () => shellSeg().click());
  await act(async () => document.dispatchEvent(new window.KeyboardEvent('keydown', { key: 'Escape' })));
  assert.equal(document.querySelector('.composer-island-slot').dataset.mode, 'pill');
  // A panel whose rows all go away closes; it never falls back to the other kind.
  await act(async () => agentsSeg().click());
  await publishPool([]);
  assert.equal(document.querySelector('.composer-island-slot').dataset.mode, 'pill');
  assert.equal(island().dataset.expanded, undefined);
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

test("the agents summary shows the agents' own total, cache and cost, the Lead's left to its readout", async (t) => {
  const answer = {
    sessionId: 'island-session',
    ...ledgerUsage(1_000_000, { cacheRead: 800_000, costUsd: 1.5 }),
    // Every agent the Lead ran, the closed ones beyond the listed rows included.
    agents: ledgerUsage(800_000, { cacheRead: 200_000, costUsd: 1 }),
    sessions: {
      's-a': ledgerUsage(300_000, { cacheRead: 100_000, costUsd: 0.5 }),
      's-b': ledgerUsage(200_000, { cacheRead: 100_000, costUsd: 0.25 }),
      's-c': ledgerUsage(0),
    },
  };
  const { reads, summary, rowTokens, document } = await usagePanel(t, answer);
  // One read: the Lead's session, naming its listed agents.
  assert.equal(reads.length, 1);
  assert.equal(reads[0].capability, 'getSessionUsage');
  assert.equal(reads[0].sessionId, 'island-session');
  assert.deepEqual([...reads[0].args[0].sessionIds].sort(), ['s-a', 's-b', 's-c']);
  assert.equal(reads[0].args[0].agents, true);
  // The totals are the footer, below the rows.
  const foot = summary.parentElement;
  assert.ok(foot.classList.contains('composer-island-panel-foot'));
  assert.equal(foot.previousElementSibling.classList.contains('composer-island-agents'), true);
  // The composer usage readout's own line, of the agents alone: 200k / 800k is the hit.
  assert.ok(summary.classList.contains('composer-usage-readout'));
  assert.deepEqual(summaryParts(summary), usageSummary('800k', '25.0%', '$1.00'));
  // Rows use the footer's (the composer readout's) token units, in words: not on the row's one line but in its
  // tooltip and description.
  assert.deepEqual(rowTokens, { 'run-a': '300k', 'ask-c': '0', 'done-b': '200k' });
  const row = document.querySelector('[data-agent-tag="run-a"]');
  assert.equal(row.querySelector('.composer-island-agent-tokens'), null);
  assert.ok(row.title.split('\n').includes(rowFigure('300k')));
  const description = row
    .getAttribute('aria-describedby')
    .split(' ')
    .slice(1)
    .map((id) => document.getElementById(id).textContent)
    .join('');
  assert.equal(description, row.title);
});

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

test("an unmeasured agent turn makes the agents' figures and its row floors, said in their tooltips alone; a missing row has none", async (t) => {
  const { summary, rowTokens } = await usagePanel(t, {
    ...ledgerUsage(1_000, { costUsd: 1 }),
    agents: ledgerUsage(200, { costUsd: 1, unmeasured: 1 }),
    sessions: { 's-a': ledgerUsage(100, { unmeasured: 1 }), 's-b': ledgerUsage(100) },
  });
  // What the ledger measured stays on the line, plain; that it is a lower bound is its tooltip's to say. The hit rate
  // is the measured calls' own, its tooltip says so.
  assert.deepEqual(summaryParts(summary), usageSummary('200', '0.0%', '$1.00'));
  const note = translate(
    'Some usage was not reported by its provider or has no known price; this figure is a lower bound.'
  );
  const hitNote = translate('The rate covers only the calls whose usage was reported.');
  assert.deepEqual(
    [...summary.children].map((part) => part.title.split('\n').at(-1)),
    [note, hitNote, note]
  );
  assert.deepEqual(rowTokens, { 'run-a': '100', 'ask-c': null, 'done-b': '100' });
});

test('a figure the ledger has no value for is left out of the agents summary, never written as a placeholder', async (t) => {
  // No prompt token was measured (no cache hit to read) and no turn is priced (no cost): the total stands alone.
  const { summary } = await usagePanel(t, {
    ...ledgerUsage(5_000, { input: 0, unpriced: 2 }),
    agents: ledgerUsage(200, { input: 0, unpriced: 2 }),
    sessions: {},
  });
  assert.deepEqual(summaryParts(summary), usageSummary('200', '', '').slice(0, 1));
  assert.doesNotMatch(summary.textContent, /(^|[\s·])-([\s·]|$)/, 'no placeholder');
});

test('without a usage read the foot stays, empty, and no row gives a total', async (t) => {
  const { summary, rowTokens, document } = await usagePanel(t, null);
  assert.equal(summary, null, 'no usage line');
  const foot = document.querySelector('.composer-island-agents + .composer-island-panel-foot');
  assert.deepEqual([...foot.children], [], 'no usage line, no button');
  assert.deepEqual(rowTokens, { 'run-a': null, 'ask-c': null, 'done-b': null });
});

test('while getSessionUsage is pending the foot is empty; the answer adds the usage line to the same foot', async (t) => {
  const { root, document, window, publishPool } = mount(t);
  let release;
  const gate = new Promise((resolve) => {
    release = resolve;
  });
  let asked;
  const read = new Promise((resolve) => {
    asked = resolve;
  });
  let answered;
  const done = new Promise((resolve) => {
    answered = resolve;
  });
  window.mixdogDesktop.invokeCapability = async (request) => {
    if (request.capability !== 'getSessionUsage') return { value: null };
    asked();
    await gate;
    queueMicrotask(answered);
    return {
      value: {
        ...ledgerUsage(1_000, { cacheRead: 500, costUsd: 1 }),
        agents: ledgerUsage(300, { costUsd: 0.5 }),
        sessions: {},
      },
    };
  };
  // A Lead no earlier test read: the island paints a session's last answer at once, so a session it has answered
  // before is never pending on screen.
  const lead = 'pending-usage-session';
  await act(async () => root.render(React.createElement(ComposerDock, dockProps({ sessionId: lead }))));
  await publishPool([poolAgent('run-a', { sessionId: 's-a', ownerSessionId: lead })]);
  await act(async () => {
    document.querySelector('.composer-island-seg-agents').click();
    await read;
  });
  const summary = () => document.querySelector('.composer-island-summary');
  const foot = () => document.querySelector('.composer-island-agents + .composer-island-panel-foot');
  assert.equal(summary(), null, 'nothing known yet: no line');
  const before = foot();
  assert.deepEqual([...before.children], [], 'an empty foot');
  await act(async () => {
    release();
    await done;
  });
  assert.equal(foot(), before, 'the same foot before and after the answer');
  assert.deepEqual([...foot().children], [summary()], 'the line alone');
  assert.deepEqual(summaryParts(summary()), usageSummary('300', '0.0%', '$0.50'));
});

test('an open agents panel reads when the ledger records a response for the Lead or any agent under it, and only then', async (t) => {
  t.mock.timers.enable({ apis: ['setTimeout', 'Date'], now: 5_000_000 });
  const { root, document, window, publishPool } = mount(t);
  const ledger = { agentTokens: 100_000, unmeasured: 0 };
  const reads = [];
  const gates = [];
  window.mixdogDesktop.invokeCapability = (request) => {
    if (request.capability !== 'getSessionUsage') return Promise.resolve({ value: null });
    reads.push(request);
    return new Promise((resolve) =>
      gates.push(() =>
        resolve({
          value: {
            ...ledgerUsage(1_000),
            agents: ledgerUsage(ledger.agentTokens, { unmeasured: ledger.unmeasured }),
            sessions: {
              's-a': ledgerUsage(ledger.agentTokens, { unmeasured: ledger.unmeasured }),
              's-n': ledgerUsage(500),
            },
          },
        })
      )
    );
  };
  const answer = () => act(async () => gates.shift()());
  // The Lead's row, an agent, and an agent that agent spawned; each carries its latest ledger record stamp.
  const ledgerState = { mine: 0, other: 0 };
  const publishRows = () =>
    publishPool([
      poolAgent('lead', {
        sessionId: 'island-session',
        ownerSessionId: 'island-session',
        ledgerToken: `g.${ledgerState.mine}`,
      }),
      poolAgent('run-a', { sessionId: 's-a', ledgerToken: `g.${ledgerState.mine}` }),
      poolAgent('run-n', { sessionId: 's-n', parentSessionId: 's-a', ledgerToken: `g.${ledgerState.mine}` }),
      poolAgent('other', { sessionId: 's-x', ownerSessionId: 'another-lead', ledgerToken: `o.${ledgerState.other}` }),
    ]);
  await act(async () => root.render(React.createElement(ComposerDock, dockProps())));
  await publishRows();
  await act(async () => document.querySelector('.composer-island-seg-agents').click());
  await act(async () => t.mock.timers.tick(1));
  const rowTokens = () =>
    Object.fromEntries(
      [...document.querySelectorAll('.composer-island-agent-item')].map((item) => [
        item.querySelector('.agent-pool-row').dataset.agentTag,
        rowTokensOf(item.querySelector('.agent-pool-row')),
      ])
    );
  assert.equal(reads.length, 1, 'opening reads the ledger');
  await answer();
  assert.equal(rowTokens()['run-a'], '100k');
  await act(async () => t.mock.timers.tick(3_600_000));
  assert.equal(reads.length, 1, 'a quiet panel does not read');

  // The ledger changes for this group: its token moves on every pool row of the group.
  const commit = () => {
    ledgerState.mine += 1;
    return publishRows();
  };
  // A burst of changes while the read runs: one at once, one follow-up.
  ledger.agentTokens = 250_000;
  for (let burst = 0; burst < 5; burst += 1) await commit();
  assert.equal(reads.length, 2, 'the first change reads at once; the burst waits for it');
  await answer();
  assert.equal(reads.length, 2, 'the follow-up waits out the gap since the last read started');
  await act(async () => t.mock.timers.tick(MIN_READ_GAP_MS));
  assert.equal(reads.length, 3, 'and costs one follow-up read');
  await answer();
  assert.equal(rowTokens()['run-a'], '250k');

  // Unrelated sessions committing, busy, moves their own group's token and nothing of ours.
  for (let busy = 0; busy < 20; busy += 1) {
    ledgerState.other += 1;
    await publishRows();
  }
  assert.equal(reads.length, 3, 'a quiet panel reads nothing while other sessions are busy');
  // Lane frames (streamed text, a busy flag) are not the ledger.
  await publish({ busy: true });
  await publish({ busy: true, streamingTail: { id: 't1', kind: 'assistant', text: 'hello' } });
  await act(async () => t.mock.timers.tick(60_000));
  assert.equal(reads.length, 3, 'nothing else reads');
  // A response with no usage moves no running total; the ledger's figure is now a floor.
  ledger.unmeasured = 1;
  await commit();
  assert.equal(reads.length, 4);
  await answer();
  assert.equal(rowTokens()['run-a'], '250k', 'the figure stands plain');
  assert.equal(
    document.querySelector('[data-agent-tag="run-a"]').title.split('\n').at(-1),
    translate('Some usage was not reported by its provider or has no known price; this figure is a lower bound.'),
    'its tooltip says it is a floor'
  );

  // The Lead's turn settling takes one reading.
  await publish({ busy: false });
  assert.equal(reads.length, 4, 'inside the gap since the last read started: it waits');
  await act(async () => t.mock.timers.tick(MIN_READ_GAP_MS));
  assert.equal(reads.length, 5);
  await answer();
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

/** The app's @property registrations (font-faces.css): --island-slot-height
 *  eases only as a registered length. */
function registeredProperties() {
  const sheet = readFileSync(new URL('./font-faces.css', import.meta.url), 'utf8');
  return `${(sheet.match(/@property[^}]*\}/g) ?? []).join('\n')}\n`;
}

/** jsdom has no layout: the stage reports the pill row's 46px, or 212px with an
 *  approval card. */
function slotFixture(t, window, document) {
  const style = document.createElement('style');
  style.textContent =
    registeredProperties() + readFileSync(new URL('./desktop/15-composer.css', import.meta.url), 'utf8');
  document.head.append(style);
  const proto = window.HTMLElement.prototype;
  const offsetHeight = Object.getOwnPropertyDescriptor(proto, 'offsetHeight');
  Object.defineProperty(proto, 'offsetHeight', {
    configurable: true,
    get() {
      if (!this.classList.contains('composer-island-stage')) return 0;
      return this.querySelector('.composer-island-approval') ? 212 : 46;
    },
  });
  t.after(() => Object.defineProperty(proto, 'offsetHeight', offsetHeight));
  const slot = () => document.querySelector('.composer-island-slot');
  return {
    slot,
    presence: () => slot().getAttribute('data-presence'),
    display: () => window.getComputedStyle(slot()).display,
    moving: () => slot().hasAttribute('data-motion'),
    // The browser ends the slot's height transition.
    finish: () => {
      const event = new window.Event('transitionend');
      Object.defineProperty(event, 'propertyName', { value: '--island-slot-height' });
      slot().dispatchEvent(event);
    },
  };
}
const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));
// The dock for one session, with or without a pending approval card.
const renderDock = (root, session, approval) =>
  act(async () =>
    root.render(
      React.createElement(ComposerDock, {
        ...dockProps({ reviewSessionId: session }),
        approval: approval ? React.createElement('article', { className: 'approval-card' }) : null,
      })
    )
  );
// Past the mount's first frame: from here on changes animate.
const firstFrame = () => act(() => sleep(40));
const elapse = (t, ms) => act(async () => t.mock.timers.tick(ms));

test('the island slot opens with its content, holds through the grace, then closes cleanly with no motion and keeps no footprint', async (t) => {
  t.mock.timers.enable({ apis: ['setTimeout'] });
  const { root, document, window } = mount(t);
  const { slot, presence, display, moving } = slotFixture(t, window, document);
  const { ComposerIsland, ISLAND_COLLAPSE_GRACE_MS } = await import('./ComposerIsland.tsx');
  // Segments that render from their own state (the files segment after its
  // async diff read): the island itself never re-renders when they come and go.
  const controls = {};
  function Late({ name }) {
    const [shown, setShown] = React.useState(false);
    controls[name] = setShown;
    return shown ? React.createElement('button', { type: 'button', className: 'composer-island-seg' }, name) : null;
  }
  let islandRenders = 0;
  function CountedIsland(props) {
    islandRenders += 1;
    return React.createElement(ComposerIsland, props);
  }
  await act(async () =>
    root.render(
      React.createElement(CountedIsland, {
        sessionId: 'island-session',
        files: React.createElement(Late, { name: 'files' }),
        goal: React.createElement(Late, { name: 'goal' }),
      })
    )
  );
  const rendersBefore = islandRenders;
  assert.equal(presence(), 'closed');
  assert.equal(display(), 'none', 'an empty slot has no box');
  await elapse(t, 40);
  await act(async () => controls.files(true));
  assert.equal(presence(), 'open', 'a visible segment opens the slot at once');
  assert.notEqual(display(), 'none');
  assert.equal(slot().style.getPropertyValue('--island-slot-height'), '46px', 'to the stage’s real height');
  assert.equal(moving(), false, 'opening snaps in place with no motion transition');
  await act(async () => controls.goal(true));
  await act(async () => controls.files(false));
  assert.equal(presence(), 'open', 'the slot stays while any segment is still visible');
  assert.equal(slot().style.getPropertyValue('--island-slot-height'), '46px');
  assert.equal(moving(), false, 'an unchanged height starts no motion');
  await act(async () => controls.goal(false));
  assert.equal(islandRenders, rendersBefore, 'only the children re-rendered');
  assert.equal(document.querySelector('.composer-island-seg'), null);
  assert.equal(presence(), 'grace', 'the last segment leaving holds the slot');
  assert.equal(slot().style.getPropertyValue('--island-slot-height'), '46px', 'at its current height');
  assert.notEqual(display(), 'none');
  await elapse(t, ISLAND_COLLAPSE_GRACE_MS - 150);
  assert.equal(presence(), 'grace');
  assert.equal(slot().style.getPropertyValue('--island-slot-height'), '46px');
  await elapse(t, 250);
  assert.equal(presence(), 'closed', 'after the grace the slot closes directly');
  assert.equal(slot().style.getPropertyValue('--island-slot-height'), '0px');
  assert.equal(moving(), false);
  assert.equal(display(), 'none', 'no footprint once closed');
  // Content added and removed again within one task opens nothing.
  const segment = document.createElement('span');
  segment.className = 'composer-island-seg';
  slot().querySelector('.composer-island-pill').append(segment);
  segment.remove();
  await act(async () => {});
  assert.equal(presence(), 'closed');
  assert.equal(display(), 'none');
});

test('content returning within the grace cancels the collapse: the slot never moves', async (t) => {
  t.mock.timers.enable({ apis: ['setTimeout'] });
  const { root, document, window } = mount(t);
  const { slot, presence, moving } = slotFixture(t, window, document);
  const { ComposerIsland, ISLAND_COLLAPSE_GRACE_MS } = await import('./ComposerIsland.tsx');
  let setShown = () => {};
  function Late() {
    const [shown, set] = React.useState(true);
    setShown = set;
    return shown ? React.createElement('button', { type: 'button', className: 'composer-island-seg' }, 'files') : null;
  }
  await act(async () =>
    root.render(React.createElement(ComposerIsland, { sessionId: 'island-session', files: React.createElement(Late) }))
  );
  assert.equal(presence(), 'open', 'content present at mount opens the slot');
  assert.equal(slot().style.getPropertyValue('--island-slot-height'), '46px');
  assert.equal(moving(), false, 'the mount draws at its true state');
  await elapse(t, 40);
  await act(async () => setShown(false));
  assert.equal(presence(), 'grace');
  await elapse(t, ISLAND_COLLAPSE_GRACE_MS - 200);
  await act(async () => setShown(true));
  assert.equal(presence(), 'open', 'the returning segment cancels the collapse');
  assert.equal(slot().style.getPropertyValue('--island-slot-height'), '46px');
  assert.equal(moving(), false, 'nothing moved');
  await elapse(t, 400);
  assert.equal(presence(), 'open', 'the cancelled collapse never fires');
  assert.equal(slot().style.getPropertyValue('--island-slot-height'), '46px');
});

test('an approval opens the slot without delay and is held no longer than the grace once resolved', async (t) => {
  t.mock.timers.enable({ apis: ['setTimeout'] });
  const { root, document, window } = mount(t);
  const { slot, presence, moving } = slotFixture(t, window, document);
  const { ISLAND_COLLAPSE_GRACE_MS } = await import('./ComposerIsland.tsx');
  const render = (approval) => renderDock(root, 'approval-session', approval);
  await render(false);
  assert.equal(presence(), 'closed');
  await elapse(t, 40);
  await render(true);
  assert.equal(presence(), 'open', 'the approval opens the slot in the same commit');
  assert.equal(slot().style.getPropertyValue('--island-slot-height'), '212px', 'straight to the card’s height');
  assert.equal(moving(), false);
  await render(false);
  assert.equal(presence(), 'grace');
  await elapse(t, ISLAND_COLLAPSE_GRACE_MS + 50);
  assert.equal(presence(), 'closed', 'the resolved card holds no longer than the grace');
  assert.equal(slot().style.getPropertyValue('--island-slot-height'), '0px');
});

test('a conversation whose island emptied while put away opens with its slot already closed', async (t) => {
  t.mock.timers.enable({ apis: ['setTimeout'] });
  const { root, document, window } = mount(t);
  const { slot, presence, moving } = slotFixture(t, window, document);
  const { ComposerIsland, ISLAND_COLLAPSE_GRACE_MS } = await import('./ComposerIsland.tsx');
  const { SurfaceActiveContext } = await import('./surface-activity.ts');
  // The transcript measures the dock's inset in a layout effect that runs before the island's.
  let measured = null;
  function Transcript({ active }) {
    React.useLayoutEffect(() => {
      if (active) measured = [presence(), slot().style.getPropertyValue('--island-slot-height')];
    }, [active]);
    return null;
  }
  const render = (active, notice) =>
    act(async () =>
      root.render(
        React.createElement(
          SurfaceActiveContext.Provider,
          { value: active },
          React.createElement(Transcript, { active }),
          React.createElement(ComposerIsland, {
            sessionId: 'put-away-session',
            files: notice ? React.createElement('span', { className: 'composer-island-seg' }, 'notice') : null,
          })
        )
      )
    );
  await render(true, true);
  await elapse(t, 40);
  assert.equal(presence(), 'open');
  await render(false, true);
  await render(false, false);
  await elapse(t, ISLAND_COLLAPSE_GRACE_MS * 4);
  await render(true, false);
  assert.deepEqual(measured, ['closed', '0px'], 'settled before the transcript is laid out above it');
  assert.equal(presence(), 'closed', 'and no grace starts as it is shown');
  assert.equal(slot().style.getPropertyValue('--island-slot-height'), '0px');
  assert.equal(moving(), false);
  await render(true, true);
  assert.equal(presence(), 'open', 'content arriving afterwards opens it as before');
  await render(true, false);
  assert.equal(presence(), 'grace', 'and leaving in view it is held as before');
});

test('a session switch remounts the slot at its true state, with no grace and no motion', async (t) => {
  const { root, document, window } = mount(t);
  const { slot, presence, moving } = slotFixture(t, window, document);
  const render = (session, approval) => renderDock(root, session, approval);
  await render('session-a', true);
  await firstFrame();
  const first = slot();
  assert.equal(presence(), 'open');
  await render('session-b', false);
  assert.notEqual(slot(), first, 'the island remounts per session');
  assert.equal(presence(), 'closed', 'an empty session starts closed, without the grace');
  assert.equal(moving(), false);
  await render('session-c', true);
  assert.equal(presence(), 'open', 'a session with content starts open');
  assert.equal(slot().style.getPropertyValue('--island-slot-height'), '212px');
  assert.equal(moving(), false, 'without easing');
});

test('a revisited session reserves its resting island height until its segments arrive', async (t) => {
  t.mock.timers.enable({ apis: ['setTimeout'] });
  const { root, document, window } = mount(t);
  const { slot, presence, moving } = slotFixture(t, window, document);
  const { ComposerIsland, ISLAND_COLLAPSE_GRACE_MS } = await import('./ComposerIsland.tsx');
  // The specifier ComposerIsland itself uses: one module, one island context.
  const { IslandSegmentPending } = await import('./composer-island-state');
  const segment = React.createElement('button', { type: 'button', className: 'composer-island-seg' }, 'files');
  const pending = React.createElement(IslandSegmentPending, { kind: 'files' });
  const render = (sessionId, files) =>
    act(async () => root.render(React.createElement(ComposerIsland, { key: sessionId, sessionId, files })));
  await render('reserve-a', segment);
  await elapse(t, 40);
  assert.equal(presence(), 'open');
  await render('reserve-b', null);
  assert.equal(presence(), 'closed', 'a session never shown mounts at its true state');
  // Back on the first session before its segments have read their state.
  await render('reserve-a', pending);
  assert.equal(presence(), 'grace', 'the slot holds the session’s resting height');
  assert.equal(slot().style.getPropertyValue('--island-slot-height'), '46px');
  await elapse(t, 40);
  // A cold read outlasts the ordinary grace; the reservation still holds.
  await elapse(t, ISLAND_COLLAPSE_GRACE_MS + 100);
  assert.equal(presence(), 'grace', 'the reserved height outlasts the ordinary grace');
  await render('reserve-a', segment);
  assert.equal(presence(), 'open');
  assert.equal(slot().style.getPropertyValue('--island-slot-height'), '46px');
  assert.equal(moving(), false, 'the arriving segments move nothing');
  assert.equal(slot().hasAttribute('data-entry'), false, 'coming back to its island replays no entry fade');
});

test('an island never sets data-entry on appearance, revisit, or inside a retained conversation', async (t) => {
  const { root, document, window } = mount(t);
  const { slot } = slotFixture(t, window, document);
  const { ComposerIsland } = await import('./ComposerIsland.tsx');
  const { IslandSegmentPending } = await import('./composer-island-state');
  const segment = React.createElement('button', { type: 'button', className: 'composer-island-seg' }, 'files');
  const pending = React.createElement(IslandSegmentPending, { kind: 'files' });
  const render = (sessionId, files) =>
    act(async () => root.render(React.createElement(ComposerIsland, { key: sessionId, sessionId, files })));
  const entry = () => slot().hasAttribute('data-entry');
  await render('appear-a', pending);
  await firstFrame();
  await render('appear-a', segment);
  assert.equal(entry(), false, 'a first appearance draws in place without entry fade');
  await render('appear-b', null);
  await firstFrame();
  await render('appear-a', pending);
  await firstFrame();
  await render('appear-a', segment);
  assert.equal(entry(), false, 'a revisit does not animate');
  document.body.setAttribute('data-retained', '');
  t.after(() => document.body.removeAttribute('data-retained'));
  await render('appear-c', pending);
  await firstFrame();
  await render('appear-c', segment);
  assert.equal(entry(), false, 'no fade inside a retained conversation');
});

test('a first entry reserves the resting height of the island it replaces in the dock', async (t) => {
  const { root, document, window } = mount(t);
  const { slot, presence, moving } = slotFixture(t, window, document);
  const { ComposerIsland } = await import('./ComposerIsland.tsx');
  const { IslandSegmentPending } = await import('./composer-island-state');
  const segment = React.createElement('button', { type: 'button', className: 'composer-island-seg' }, 'files');
  const render = (sessionId, files, carriedHeight) =>
    act(async () =>
      root.render(React.createElement(ComposerIsland, { key: sessionId, sessionId, files, carriedHeight }))
    );
  await render('carry-a', segment);
  await firstFrame();
  // Never shown: its segments have not read their state yet.
  await render('carry-b', React.createElement(IslandSegmentPending, { kind: 'files' }), 46);
  assert.equal(presence(), 'grace', 'the outgoing pill’s height is held, not dropped');
  assert.equal(slot().style.getPropertyValue('--island-slot-height'), '46px');
  await firstFrame();
  await render('carry-b', segment, 46);
  assert.equal(presence(), 'open');
  assert.equal(slot().style.getPropertyValue('--island-slot-height'), '46px');
  assert.equal(moving(), false, 'the arriving segments move nothing');
  assert.equal(slot().hasAttribute('data-entry'), false, 'its first appearance draws in place without fade');
});

// Entering a chat from a
// session whose pill showed reserved the pill's height; the transcript
// revealed above that room and dropped by it when the hold ran out.
test('a reserved slot holds the entry reveal only while a segment is undecided', async (t) => {
  const { root, document, window } = mount(t);
  const { slot, presence } = slotFixture(t, window, document);
  const { ComposerIsland } = await import('./ComposerIsland.tsx');
  const { IslandSegmentPending } = await import('./composer-island-state');
  const segment = React.createElement('button', { type: 'button', className: 'composer-island-seg' }, 'main');
  const pending = React.createElement(IslandSegmentPending, { kind: 'branch' });
  const render = (sessionId, branch, carriedHeight) =>
    act(async () =>
      root.render(
        React.createElement(ComposerIsland, { key: sessionId, sessionId, branch: () => branch, carriedHeight })
      )
    );
  const height = () => slot().style.getPropertyValue('--island-slot-height');
  const holdsEntry = () => slot().hasAttribute('data-reserved');
  await render('undecided-a', segment);
  await firstFrame();
  assert.equal(presence(), 'open');
  // A chat with no late segment (a bot chat): nothing can fill the room.
  await render('undecided-bot', null, 46);
  assert.equal(presence(), 'closed', 'the chat mounts at its true state in the entry commit');
  assert.equal(height(), '0px');
  assert.equal(holdsEntry(), false);
  // A segment still reading: the room is reserved and the reveal waits.
  await render('undecided-b', pending, 46);
  assert.equal(presence(), 'grace');
  assert.equal(height(), '46px');
  assert.equal(holdsEntry(), true, 'the reserved room holds the entry reveal');
  await firstFrame();
  // It decides empty: the slot closes now, not when the hold runs out.
  await render('undecided-b', null, 46);
  assert.notEqual(presence(), 'grace');
  assert.equal(height(), '0px');
  assert.equal(holdsEntry(), false, 'the reveal is released with the reservation');
});

test('an undecided files segment is a hidden marker, even where the session showed one before', async (t) => {
  const { root, document, window } = mount(t);
  slotFixture(t, window, document);
  const { ComposerIsland } = await import('./ComposerIsland.tsx');
  const { IslandSegmentPending } = await import('./composer-island-state');
  const branch = () => React.createElement('button', { type: 'button', className: 'composer-island-seg' }, 'main');
  const files = React.createElement('button', { type: 'button', className: 'composer-island-seg turn-review-segment' });
  const pending = React.createElement(IslandSegmentPending, { kind: 'files', holdEntry: true });
  const render = (sessionId, segment) =>
    act(async () =>
      root.render(React.createElement(ComposerIsland, { key: sessionId, sessionId, branch, files: segment }))
    );
  await render('files-a', files);
  await firstFrame();
  for (const session of ['files-b', 'files-a']) {
    await render(session, pending);
    const marker = document.querySelector('.composer-island-pill [data-island-pending="files"]');
    assert.equal(marker.hidden, true, session);
    assert.ok(marker.hasAttribute('data-entry-pending'), 'the entry reveal still waits on it');
  }
});

test('a dock awaiting its session’s lane keeps the island slot at the reserved height', async (t) => {
  const { root, document, window } = mount(t);
  const { slot, presence } = slotFixture(t, window, document);
  const { ComposerIsland } = await import('./ComposerIsland.tsx');
  const segment = React.createElement('button', { type: 'button', className: 'composer-island-seg' }, 'files');
  await act(async () =>
    root.render(React.createElement(ComposerIsland, { key: 'await-a', sessionId: 'await-a', files: segment }))
  );
  await firstFrame();
  await act(async () =>
    root.render(React.createElement(ComposerDock, dockProps({ sessionId: '', reviewSessionId: 'await-a' })))
  );
  assert.equal(presence(), 'grace', 'the composer does not drop while the lane is read');
  assert.equal(slot().style.getPropertyValue('--island-slot-height'), '46px');
});

test('opening and closing the slot snap at once without motion or reduced-motion listeners', async (t) => {
  t.mock.timers.enable({ apis: ['setTimeout'] });
  const { root, window, document } = mount(t);
  const { slot, presence, moving } = slotFixture(t, window, document);
  const { ComposerIsland, ISLAND_COLLAPSE_GRACE_MS } = await import('./ComposerIsland.tsx');
  const listeners = new Set();
  const query = {
    matches: false,
    addEventListener: (type, listener) => type === 'change' && listeners.add(listener),
    removeEventListener: (type, listener) => type === 'change' && listeners.delete(listener),
  };
  window.matchMedia = () => query;
  const render = (shown) =>
    act(async () =>
      root.render(
        React.createElement(ComposerIsland, {
          sessionId: 'motion-session',
          files: shown
            ? React.createElement('button', { type: 'button', className: 'composer-island-seg' }, 'f')
            : null,
        })
      )
    );
  await render(false);
  assert.equal(listeners.size, 0, 'no reduced-motion listener is registered');
  await elapse(t, 40);
  await render(true);
  assert.equal(moving(), false, 'opening does not animate');
  assert.equal(presence(), 'open');
  assert.equal(slot().style.getPropertyValue('--island-slot-height'), '46px', 'at its target height');
  await render(false);
  assert.equal(presence(), 'grace', 'the grace is a hold, not motion');
  await elapse(t, ISLAND_COLLAPSE_GRACE_MS + 50);
  assert.equal(presence(), 'closed', 'the collapse closes cleanly without motion');
  assert.equal(moving(), false);
  await act(async () => root.render(null));
  assert.equal(listeners.size, 0);
});

// The scripts of the pages the browser cases draw, all in one bundle (realPage): Chrome compiles the app once for them.
const pageScripts = [];
const pageScript = (contents) => pageScripts.push(contents) - 1;
const ISLAND_PAGE = pageScript(`
        import React from 'react';
        import { flushSync } from 'react-dom';
        import { createRoot } from 'react-dom/client';
        import { ComposerIsland } from './ComposerIsland.tsx';
        window.mixdogDesktop = { sections: { core: async () => false, snapshot: async () => ({ status: 'ready', entries: [{ section: 'agentPool', key: null, revision: 1, value: [] }] }), subscribe: () => () => {} } };
        const root = createRoot(document.getElementById('root'));
        // Keyed by session like ComposerDock: a switch remounts the island.
        window.__render = (session, { approval = false, segment = false } = {}) =>
          flushSync(() =>
            root.render(
              React.createElement(ComposerIsland, {
                key: session,
                sessionId: session,
                approval: approval
                  ? React.createElement('article', { className: 'approval-card', style: { height: '160px' } }, 'Allow?')
                  : null,
                files: segment ? React.createElement('button', { type: 'button', className: 'composer-island-seg' }, 'files') : null,
              })
            )
          );
      `);
const CROWDED_ISLAND_PAGE = pageScript(`
        import React from 'react';
        import { flushSync } from 'react-dom';
        import { createRoot } from 'react-dom/client';
        import { ComposerIsland, IslandSegLabel } from './ComposerIsland.tsx';
        const rows = Array.from({ length: 13 }, (_, index) => ({
          tag: 'agent-' + index,
          agent: 'worker',
          ownerSessionId: 'crowded',
          stage: index < 2 ? 'running' : 'done',
          status: index < 2 ? 'running' : 'done',
          startedAt: Date.now() - 5000,
        }));
        window.mixdogDesktop = { sections: { core: async () => false, snapshot: async () => ({ status: 'ready', entries: [{ section: 'agentPool', key: null, revision: 1, value: rows }] }), subscribe: () => () => {} } };
        const root = createRoot(document.getElementById('root'));
        const h = React.createElement;
        window.__render = () =>
          flushSync(() =>
            root.render(
              h(ComposerIsland, {
                sessionId: 'crowded',
                branch: () =>
                  h('button', { type: 'button', className: 'composer-island-seg composer-island-seg-branch' },
                    h(IslandSegLabel, { text: '', count: 0, icon: 'git-branch' }),
                    h('span', { className: 'composer-island-seg-text' },
                      h('span', { className: 'composer-island-seg-label' },
                        h('span', { className: 'composer-island-seg-prefix' }, 'feature/'), 'island-fits-narrow-phones'))),
                files: h('button', { type: 'button', className: 'composer-island-seg turn-review-segment' },
                  h(IslandSegLabel, { text: '1041 files', count: 1041, icon: 'file-diff' }),
                  h('span', { className: 'diff-stats' }, h('i', null, '+76424'), ' ', h('em', null, '-13245'))),
                git: h('span', { className: 'composer-island-seg composer-island-git' },
                  h('button', { type: 'button', className: 'composer-island-git-main' }, h('span', null, 'Git'))),
              })
            )
          );
      `);
const PET_RESERVE_PAGE = pageScript(`
        import React from 'react';
        import { flushSync } from 'react-dom';
        import { createRoot } from 'react-dom/client';
        import { ComposerIsland, IslandSegLabel } from './ComposerIsland.tsx';
        import { setPetIslandReserve } from './composer-island-state.ts';
        window.mixdogDesktop = { sections: { core: async () => false, snapshot: async () => ({ status: 'ready', entries: [{ section: 'agentPool', key: null, revision: 1, value: [] }] }), subscribe: () => () => {} } };
        const region = document.getElementById('root');
        const elsewhere = document.body.appendChild(document.createElement('div'));
        window.__reserve = (width, here = true) => setPetIslandReserve(here ? region : elsewhere, width);
        const h = React.createElement;
        flushSync(() =>
          createRoot(region).render(
            h(ComposerIsland, {
              sessionId: 'reserve',
              files: h('button', { type: 'button', className: 'composer-island-seg turn-review-segment' },
                h(IslandSegLabel, { text: '12 files changed', count: 12, icon: 'file-diff' }),
                h('span', { className: 'diff-stats' }, h('i', null, '+764'), ' ', h('em', null, '-132'))),
              git: h('span', { className: 'composer-island-seg composer-island-git' },
                h('button', { type: 'button', className: 'composer-island-git-main' }, h('span', null, 'Git'))),
            })
          )
        );
      `);
const SIDE_PANEL_PAGE = pageScript(`
        import React from 'react';
        import { flushSync } from 'react-dom';
        import { createRoot } from 'react-dom/client';
        import { ComposerIsland, IslandSegLabel } from './ComposerIsland.tsx';
        import { setPetIslandReserve } from './composer-island-state.ts';
        window.mixdogDesktop = { sections: { core: async () => false, snapshot: async () => ({ status: 'ready', entries: [{ section: 'agentPool', key: null, revision: 1, value: [] }] }), subscribe: () => () => {} } };
        const region = document.getElementById('root');
        window.__reserve = (width) => setPetIslandReserve(region, width);
        const h = React.createElement;
        const root = createRoot(region);
        window.__render = (count) =>
          flushSync(() =>
            root.render(
              h(ComposerIsland, {
                sessionId: 'side-panel',
                branch: () =>
                  h('button', { type: 'button', className: 'composer-island-seg composer-island-seg-branch' },
                    h(IslandSegLabel, { text: '', count: 0, icon: 'git-branch' }),
                    h('span', { className: 'composer-island-seg-text' },
                      h('span', { className: 'composer-island-seg-label' },
                        h('span', { className: 'composer-island-seg-prefix' }, 'feature/'), 'island-fits-narrow-phones'))),
                files: h('button', { type: 'button', className: 'composer-island-seg turn-review-segment' },
                  h(IslandSegLabel, { text: count + ' files changed', count, icon: 'file-diff' }),
                  h('span', { className: 'diff-stats' }, h('i', null, '+764'), ' ', h('em', null, '-132'))),
                git: h('span', { className: 'composer-island-seg composer-island-git' },
                  h('button', { type: 'button', className: 'composer-island-git-main' }, h('span', null, 'Git'))),
              })
            )
          );
      `);
const DOCK_PAGE = pageScript(`
        import React from 'react';
        import { flushSync } from 'react-dom';
        import { createRoot } from 'react-dom/client';
        import { ComposerDock } from './ComposerDock.tsx';
        window.mixdogDesktop = new Proxy({
          sections: { core: async () => false, snapshot: async () => ({ status: 'ready', entries: [] }), subscribe: () => () => {} },
        }, {
          get: (target, name) => (name in target ? target[name] : String(name).startsWith('subscribe') ? () => () => {} : async () => []),
        });
        const root = createRoot(document.getElementById('root'));
        // An empty island, or one carrying a flash.
        window.__render = (flash) =>
          flushSync(() =>
            root.render(
              React.createElement(ComposerDock, {
                sessionId: 'first-session',
                reviewSessionId: 'first-session',
                goalSubmissionId: '',
                showProjectSelector: false,
                islandFlash: flash ? { key: 'f', text: 'Notice' } : null,
                reviewItems: [],
                reviewActive: true,
                reviewBusy: false,
                reviewCwd: '',
                children: React.createElement('form', { className: 'composer', style: { height: '96px' } }),
              })
            )
          );
      `);
const PET_SWITCH_PAGE = pageScript(`
        import React from 'react';
        import { flushSync } from 'react-dom';
        import { createRoot } from 'react-dom/client';
        import { ComposerDock } from './ComposerDock.tsx';
        import { DesktopPetPublisher } from './desktop-pet-publisher.tsx';
        import { defaultSessionLaneStore } from './session-lane-store.ts';
        const sessions = {
          'sw-a': { cwd: 'C:/sw-a', branch: 'main', files: ['a.ts', 'b.ts', 'c.ts'], agents: 4 },
          'sw-b': { cwd: 'C:/sw-b', branch: 'feature', files: ['a.ts'], agents: 2 },
          'sw-c': { cwd: 'C:/sw-c', branch: 'main', files: ['a.ts', 'b.ts', 'c.ts'], agents: 4 },
        };
        const status = (cwd) => {
          const s = Object.values(sessions).find((x) => x.cwd === cwd);
          return { repository: true, root: cwd, branch: s.branch, detached: false, unborn: false, upstream: true, upstreamName: 'o/m', remote: true, ahead: 0, behind: 0, operation: '',
            files: s.files.map((path) => ({ path, status: 'M', additions: 11, deletions: 2 })) };
        };
        const rows = Object.keys(sessions).flatMap((id) => Array.from({ length: sessions[id].agents }, (_, i) => ({ tag: id + i, agent: 'worker', ownerSessionId: id, stage: 'running', status: 'running', startedAt: Date.now() - 5000 })));
        const workspace = (id) => ({ projectPath: '/repo', repoCommonDir: '/repo/.git', cwd: sessions[id].cwd, worktreeId: null, branch: sessions[id].branch, baseCommit: 'abc', mergeTarget: null, revision: 1, transition: { state: 'idle', txId: null } });
        window.__sent = [];
        window.__tick = 0;
        const loop = () => { window.__tick += 1; requestAnimationFrame(loop); };
        requestAnimationFrame(loop);
        const rec = (kind) => (value) => window.__sent.push({ kind, tick: window.__tick, t: Math.round(performance.now()), value: JSON.parse(JSON.stringify(value)) });
        window.mixdogDesktop = new Proxy({
          sections: { core: async () => false, snapshot: async () => ({ status: 'ready', entries: [{ section: 'agentPool', key: null, revision: 1, value: rows }] }), subscribe: () => () => {} },
          gitStatus: async (cwd) => status(cwd),
          gitReview: async (cwd) => ({ repository: true, root: cwd, base: 'HEAD', files: status(cwd).files.map((f) => ({ ...f, untracked: false })) }),
          invokeCapability: async (request) => request.capability === 'getBranchMenu'
            ? { value: { workspace: workspace(request.sessionId), branches: [], occupancy: [], retainedWorktree: null } }
            : { value: { supported: true, authoritative: true, files: [], patch: '', historyTurns: 1 } },
          getDesktopPetConfig: async () => ({ enabled: true, pinned: true }),
          subscribeDesktopPetConfig: () => () => {},
          subscribeDesktopPetAppLayout: () => () => {},
          publishDesktopPet: () => {},
          publishDesktopPetComposer: rec('composer'),
          publishDesktopPetTheme: () => {},
          publishDesktopPetLayers: () => {},
          publishDesktopPetAvailable: () => {},
        }, { get: (target, name) => (name in target ? target[name] : String(name).startsWith('subscribe') ? () => () => {} : async () => []) });
        for (const id of Object.keys(sessions)) {
          defaultSessionLaneStore.apply({ sessionId: id, snapshot: { sessionId: id, shellJobs: { count: 1, jobs: [{ taskId: id + 'j', command: 'npm test', startedAt: Date.now() - 10000 }] } } });
        }
        const root = createRoot(document.getElementById('root'));
        window.__render = (id) =>
          flushSync(() =>
            root.render(
              React.createElement(React.Fragment, null,
                React.createElement('div', { className: 'pane-cell is-focused conversation' },
                  React.createElement(ComposerDock, {
                    sessionId: id, reviewSessionId: id, goalSubmissionId: '', showProjectSelector: false,
                    reviewItems: [{ kind: 'turndone', id: id + '-done' }], reviewActive: true, reviewBusy: false,
                    reviewCwd: sessions[id].cwd, workspace: workspace(id), onOpenSessionDiff: () => {},
                    children: React.createElement('form', { className: 'composer', style: { height: '96px' } }),
                  })),
                React.createElement(DesktopPetPublisher, { focusKey: 'leaf' }))
            )
          );
      `);
const FIT_STABILITY_PAGE = pageScript(`
        import React from 'react';
        import { flushSync } from 'react-dom';
        import { createRoot } from 'react-dom/client';
        import { ComposerIsland, IslandSegLabel } from './ComposerIsland.tsx';
        window.mixdogDesktop = { sections: { core: async () => false, snapshot: async () => ({ status: 'ready', entries: [{ section: 'agentPool', key: null, revision: 1, value: [] }] }), subscribe: () => () => {} } };
        const root = createRoot(document.getElementById('root'));
        const h = React.createElement;
        window.__render = (count) =>
          flushSync(() =>
            root.render(
              h(ComposerIsland, {
                sessionId: 'fit-stability',
                files: h('button', { type: 'button', className: 'composer-island-seg turn-review-segment' },
                  h(IslandSegLabel, { text: count + ' changed files in this session', count, icon: 'file-diff' })),
              })
            )
          );
        window.__toggles = 0;
        // Counts the forms shown, not those only laid out to be read.
        window.__watch = () => {
          const island = document.querySelector('.composer-island');
          let shown = island.getAttribute('data-fit');
          new MutationObserver(() => {
            const next = island.getAttribute('data-fit');
            if (next !== shown) window.__toggles += 1;
            shown = next;
          }).observe(island, { attributes: true, attributeFilter: ['data-fit'] });
        };
        window.__compact = () => document.querySelector('.composer-island').getAttribute('data-fit') !== '';
        window.__needed = () => document.querySelector('.composer-island-pill').offsetWidth;
      `);
const FULL_PILL_PAGE = pageScript(`
        import React from 'react';
        import { flushSync } from 'react-dom';
        import { createRoot } from 'react-dom/client';
        import { ComposerIsland, IslandSegLabel } from './ComposerIsland.tsx';
        import { IslandSegmentPending } from './composer-island-state.ts';
        import { defaultSessionLaneStore } from './session-lane-store.ts';
        const rows = Array.from({ length: 13 }, (_, index) => ({
          tag: 'agent-' + index, agent: 'worker', ownerSessionId: 'full',
          stage: index < 2 ? 'running' : 'done', status: index < 2 ? 'running' : 'done', startedAt: Date.now() - 5000,
        }));
        window.mixdogDesktop = new Proxy({
          sections: { core: async () => false, snapshot: async () => ({ status: 'ready', entries: [{ section: 'agentPool', key: null, revision: 1, value: rows }] }), subscribe: () => () => {} },
        }, { get: (target, name) => (name in target ? target[name] : String(name).startsWith('subscribe') ? () => () => {} : async () => []) });
        window.__shells = (count) => defaultSessionLaneStore.apply({ sessionId: 'full', snapshot: { sessionId: 'full', shellJobs: { count,
          jobs: Array.from({ length: count }, (_, i) => ({ taskId: 'job-' + i, command: 'npm test ' + i, startedAt: Date.now() - 10000 })) } } });
        window.__shells(1);
        const h = React.createElement;
        const glyph = () => h('svg', { className: 'composer-island-seg-icon', width: 14, height: 14 });
        const root = createRoot(document.getElementById('root'));
        const resumeAt = Date.now() + (4 * 60 + 54) * 60000;
        window.__render = ({
          all = true,
          approval = false,
          resume = false,
          session = 'full',
          parts = all ? ['goal', 'branch', 'files', 'git'] : [],
          pendingFiles = false,
          key,
        } = {}) =>
          flushSync(() =>
            root.render(
              h(ComposerIsland, {
                key,
                sessionId: session,
                quotaResume: resume
                  ? { model: typeof resume === 'string' ? resume : 'GPT-6.2-Astra', resetAt: resumeAt, onCancel() {} }
                  : null,
                goal: parts.includes('goal') ? h('div', { className: 'session-goal-island', 'data-state': 'running' },
                  h('button', { type: 'button', className: 'session-goal-trigger' },
                    h('svg', { className: 'session-goal-ring', width: 16, height: 16 }),
                    h('span', { className: 'session-goal-meta' },
                      h('span', { className: 'session-goal-progress' }, '1/5'),
                      h('span', { className: 'session-goal-trigger-time' }, '1h 4m')))) : null,
                branch: parts.includes('branch') ? () => h('button', { type: 'button', className: 'composer-island-seg composer-island-seg-branch' }, glyph(),
                  h('span', { className: 'composer-island-seg-text' },
                    h('span', { className: 'composer-island-seg-label' }, h('span', { className: 'composer-island-seg-prefix' }, 'feature/'), 'island-fits-every-room')),
                  h('span', { className: 'composer-island-seg-sub' }, 'main')) : undefined,
                files: !parts.includes('files') ? null : pendingFiles ? h(IslandSegmentPending, { kind: 'files' }) : h('button', { type: 'button', className: 'composer-island-seg turn-review-segment' },
                  h(IslandSegLabel, { text: '1041 files', count: 1041, icon: 'file-diff' }),
                  h('span', { className: 'diff-stats' }, h('i', null, '+76424'), ' ', h('em', null, '-13245'))),
                git: parts.includes('git') ? h('span', { className: 'composer-island-seg composer-island-git' },
                  h('button', { type: 'button', className: 'composer-island-git-main' }, glyph(), h('span', null, 'Git'))) : null,
                approval: approval ? h('div', { className: 'approval-prompt' }, 'Allow npm test?') : undefined,
              })
            )
          );
        // Sets the island's room and resolves once the island has fitted it.
        window.__room = (width) =>
          new Promise((resolve) => {
            document.getElementById('root').style.width = width + 'px';
            const observer = new ResizeObserver(() => {
              observer.disconnect();
              resolve();
            });
            observer.observe(document.querySelector('.composer-island').parentElement);
          });
      `);
const SHELL_PANEL_PAGE = pageScript(`
        import React from 'react';
        import { flushSync } from 'react-dom';
        import { createRoot } from 'react-dom/client';
        import { ComposerIsland } from './ComposerIsland.tsx';
        import { defaultSessionLaneStore } from './session-lane-store.ts';
        window.mixdogDesktop = new Proxy({
          sections: { core: async () => false, snapshot: async () => ({ status: 'ready', entries: [{ section: 'agentPool', key: null, revision: 1, value: [] }] }), subscribe: () => () => {} },
        }, { get: (target, name) => (name in target ? target[name] : String(name).startsWith('subscribe') ? () => () => {} : async () => []) });
        defaultSessionLaneStore.apply({ sessionId: 'sh', snapshot: { sessionId: 'sh', shellJobs: { count: 1, jobs: [
          { taskId: 'job-1', command: 'gh run watch 45497374141 --repo mixdog/mixdog --exit-status', startedAt: Date.now() - 436000 },
        ] } } });
        const root = createRoot(document.getElementById('root'));
        window.__render = () => flushSync(() => root.render(React.createElement(ComposerIsland, { sessionId: 'sh' })));
      `);

/** ComposerIsland on a real page with the real stylesheet. */
function islandPage(t, options) {
  return realPage(t, ISLAND_PAGE, '', options);
}

/** Resolves once the island has fitted what the page last changed: this
 *  observer, registered after the island's own, delivers after it and the
 *  re-fits it caused in the same rendering step. */
const fitted = (page) =>
  page.evaluate(
    () =>
      new Promise((resolve) => {
        const observer = new ResizeObserver(() => {
          observer.disconnect();
          resolve();
        });
        observer.observe(document.querySelector('.composer-island').parentElement);
      })
  );

/** A full island (13 agents / 2 running, a long branch, many changed files
 *  with big diff numbers, the git action) on a real page with the app's CSS. */
function crowdedIslandPage(t) {
  return realPage(t, CROWDED_ISLAND_PAGE);
}

for (const width of [900, 412, 360, 300]) {
  test(`a crowded island fits its room and never clips at ${width}px`, async (t) => {
    const page = await crowdedIslandPage(t);
    await page.setViewport({ width, height: 800 });
    if (width < 500) await page.evaluate(() => document.documentElement.setAttribute('data-mixdog-mobile-tabs', ''));
    // The island is measured at small type first (a web font still loading, a
    // fallback face), then the real type lands with no content or room change.
    await page.addStyleTag({ content: '.composer-island, .composer-island * { font-size: 3px !important; }' });
    await page.evaluate(() => window.__render());
    await fitted(page);
    await page.evaluate(() => document.head.lastElementChild.remove());
    await fitted(page);
    const fit = await page.evaluate(() => {
      const island = document.querySelector('.composer-island');
      const pill = island.querySelector('.composer-island-pill');
      const edge = island.getBoundingClientRect().right;
      return {
        agents: document.querySelectorAll('.composer-island-seg-agents').length,
        island: [island.scrollWidth, island.clientWidth],
        pill: [pill.scrollWidth, pill.clientWidth],
        pastEdge: [...pill.querySelectorAll('.composer-island-seg')]
          .filter((seg) => seg.getClientRects().length && seg.getBoundingClientRect().right > edge + 0.5)
          .map((seg) => seg.className),
        attrs: [...island.attributes].map((a) => a.name).filter((n) => n.startsWith('data-')),
      };
    });
    if (process.env.ISLAND_SHOT_DIR)
      await page.screenshot({ path: `${process.env.ISLAND_SHOT_DIR}/island-${width}.png` });
    assert.equal(fit.agents, 1);
    assert.ok(fit.island[0] <= fit.island[1], `island clipped: ${JSON.stringify(fit)}`);
    assert.ok(fit.pill[0] <= fit.pill[1], `pill clipped: ${JSON.stringify(fit)}`);
    assert.deepEqual(fit.pastEdge, [], JSON.stringify(fit));
  });
}

test("the overlay bot pinned above the message box takes its width from the island's room: labels give way where they were full", async (t) => {
  const page = await realPage(t, PET_RESERVE_PAGE);
  await page.setViewport({ width: 900, height: 800 });
  await fitted(page);
  const state = (reserve, here) =>
    page.evaluate(
      (width, inRegion) => {
        if (width !== undefined) window.__reserve(width, inRegion);
        const island = document.querySelector('.composer-island');
        return {
          gaveWay: island.getAttribute('data-fit') !== '',
          room: island.parentElement.clientWidth,
          // The whole pixels the pill spans (its width is fractional).
          pill: Math.ceil(island.querySelector('.composer-island-pill').getBoundingClientRect().width),
        };
      },
      reserve,
      here
    );
  const full = await state();
  assert.equal(full.gaveWay, false, `full labels in the room: ${JSON.stringify(full)}`);
  // The pill is centred: it clears the bot while room - 2 x reserve still holds it.
  const slack = full.room - full.pill;
  assert.ok(slack > 2, JSON.stringify(full));
  assert.equal((await state(Math.floor(slack / 2))).gaveWay, false, 'clears the bot: full');
  const pinned = await state(Math.floor(slack / 2) + 1);
  assert.equal(pinned.gaveWay, true, 'would run under the bot: a label gives way');
  assert.ok(pinned.pill < full.pill);
  assert.equal(pinned.room, full.room, 'the room itself is unchanged');
  assert.equal((await state(Math.floor(slack / 2) + 1, false)).gaveWay, false, "another pane's bot: full");
  assert.equal((await state(Math.floor(slack / 2) + 1)).gaveWay, true);
  assert.equal((await state(0)).gaveWay, false, 'unpinned (0): full again');
  // Room for the full pill beside Mixy at 100% (main's reserve: its art from
  // column 1, 52.5px, + the 2px inset + 4px = 59 a side): a room 2 x 59 wider
  // than the pill keeps it full, where the whole sprite box (66) gave way.
  await page.setViewport({ width: full.pill + 2 * 59, height: 800 });
  await fitted(page);
  const beside = await state(59);
  assert.equal(beside.room, full.pill + 2 * 59, JSON.stringify(beside));
  assert.equal(beside.gaveWay, false, `full beside the bot's art: ${JSON.stringify(beside)}`);
  assert.equal((await state(66)).gaveWay, true, 'the whole sprite box would not fit');
  // A pill one px wider each side would reach the art's clearance: it gives way.
  await page.setViewport({ width: full.pill + 2 * 59 - 2, height: 800 });
  await fitted(page);
  assert.equal((await state(59)).gaveWay, true, 'would reach the visible art');
});

test('labels that change beside an open side panel still give way under the pinned bot once it closes', async (t) => {
  const page = await realPage(t, SIDE_PANEL_PAGE);
  const settle = () => fitted(page);
  const state = () =>
    page.evaluate(() => {
      const island = document.querySelector('.composer-island');
      return {
        gaveWay: island.getAttribute('data-fit') !== '',
        glyph: !island.querySelector('.composer-island-seg-branch .composer-island-seg-text').getClientRects().length,
        room: island.parentElement.clientWidth,
        pill: island.querySelector('.composer-island-pill').offsetWidth,
      };
    });
  await page.evaluate(() => window.__render(12));
  await fitted(page);
  const full = await state();
  assert.equal(full.gaveWay, false, `full labels in the room: ${JSON.stringify(full)}`);
  const reserve = 40;
  await page.evaluate((width) => window.__reserve(width), reserve);
  // A side panel opens: the room is so narrow that even the bare counts
  // give way (the worktree name down to its glyph).
  await page.setViewport({ width: 140, height: 800 });
  await settle();
  const narrow = await state();
  assert.ok(narrow.gaveWay && narrow.glyph, JSON.stringify(narrow));
  // A count changes meanwhile (labels never laid out before: read, not reused).
  await page.evaluate(() => window.__render(13));
  await settle();
  // The panel closes: room for the full labels, but not beside the bot.
  const room = full.pill + 2 * reserve - 10;
  await page.setViewport({ width: room, height: 800 });
  await settle();
  const wide = await state();
  assert.equal(wide.room, room, JSON.stringify(wide));
  assert.equal(wide.gaveWay, true, `would run under the bot: ${JSON.stringify(wide)}`);
  assert.ok(wide.pill <= room - 2 * reserve, JSON.stringify(wide));
  // A room that clears the bot takes the full labels back.
  await page.setViewport({ width: 900, height: 800 });
  await settle();
  assert.equal((await state()).gaveWay, false);
});

/** ComposerDock of a session on a real page. */
function dockPage(t) {
  return realPage(t, DOCK_PAGE, readFileSync(new URL('./styles.css', import.meta.url), 'utf8'), { virtual: true });
}

// One Chrome and one bundle for the whole file: every browser test gets its own fresh page, but not its own esbuild run
// and browser launch (which, repeated, outlast the file's time budget on a busy machine).
let assets;
let sharedBrowser;
after(async () => (await sharedBrowser)?.close());

const pageErrors = new WeakMap();
/** Fails on what `page` threw since the last look for a library left out of it. */
const assertNoneLeftOut = (page) =>
  assert.deepEqual(
    pageErrors
      .get(page)
      .splice(0)
      .filter((error) => error.includes(LEFT_OUT)),
    []
  );

/** `script`: one of `pageScripts`. `virtual`: the page's time passes a frame at a time, so every step of a motion is seen
 *  on any machine. */
async function realPage(t, script, baseCss = '', { virtual = false } = {}) {
  assets ??= bundlePageScripts().then(({ outputFiles }) =>
    pageAssets(outputFiles.find((file) => file.path.endsWith('.js')).text, '')
  );
  const load = await assets;
  const installScript = async (page) => {
    await load(page);
    await page.evaluate((index) => void window.runPageScript[index](), script);
  };
  const css =
    registeredProperties() +
    ['15-composer', '15-composer-zones']
      .map((sheet) => readFileSync(new URL(`./desktop/${sheet}.css`, import.meta.url), 'utf8'))
      .join('\n');
  sharedBrowser ??= puppeteer.launch({
    ...(process.env.CHROME_PATH ? { executablePath: process.env.CHROME_PATH } : { channel: 'chrome' }),
    headless: true,
  });
  const browser = await sharedBrowser;
  const { page, close } = await openWarmPage(browser);
  t.after(close);
  pageErrors.set(page, []);
  page.on('pageerror', (error) => pageErrors.get(page).push(String(error)));
  t.after(() => assertNoneLeftOut(page));
  await page.setViewport({ width: 900, height: 700 });
  return await finishRealPage(page, installScript, css, baseCss, virtual);
}

function bundlePageScripts() {
  const resolveDir = fileURLToPath(new URL('.', import.meta.url));
  return build({
    plugins: [
      {
        name: 'worker-stub',
        setup(builder) {
          builder.onResolve({ filter: /\?worker$/ }, (args) => ({ path: args.path, namespace: 'worker-stub' }));
          builder.onLoad({ filter: /.*/, namespace: 'worker-stub' }, () => ({
            contents: 'export default class {};',
            loader: 'js',
          }));
        },
      },
      {
        name: 'page-scripts',
        setup(builder) {
          builder.onResolve({ filter: /^page-script:/ }, ({ path }) => ({ path, namespace: 'page-script' }));
          builder.onLoad({ filter: /.*/, namespace: 'page-script' }, ({ path }) => ({
            contents: pageScripts[Number(path.slice('page-script:'.length))],
            resolveDir,
            loader: 'tsx',
          }));
        },
      },
      leftOutLibraries,
    ],
    stdin: {
      contents: `window.runPageScript = [${pageScripts.map((_, index) => `() => require('page-script:${index}')`)}];`,
      resolveDir,
      loader: 'js',
    },
    outfile: 'composer-island-page.js',
    bundle: true,
    write: false,
    format: 'iife',
    jsx: 'automatic',
    loader: {
      '.woff': 'dataurl',
      '.woff2': 'dataurl',
      '.ttf': 'dataurl',
      '.svg': 'dataurl',
      '.jpg': 'empty',
      '.webm': 'empty',
    },
  });
}

async function finishRealPage(page, installScript, css, baseCss, virtual) {
  await page.setContent(`<!doctype html><html><head><style>
    body { margin: 0; font-family: sans-serif; }
    ${baseCss}
    ${css}
    #root { position: fixed; right: 0; bottom: 0; left: 0; display: flex; flex-direction: column; }
  </style></head><body><div id="root"></div></body></html>`);
  if (virtual) await installVirtualClock(page);
  await installScript(page);
  await page.evaluate(() => {
    window.__frame = () => new Promise((resolve) => requestAnimationFrame(() => resolve()));
    // The island's own entry fades (pulses and spinners are not entries).
    window.__entry = () => {
      const island = document.querySelector('.composer-island');
      return {
        opacity: Number(getComputedStyle(island).opacity),
        fades: island
          .getAnimations({ subtree: true })
          .filter((animation) => animation.animationName?.startsWith('composer-island-')).length,
      };
    };
  });
  return page;
}

// The slot's height comes from one pair of custom properties (pill + stage
// gap); the phone only changes the pill (36px).
for (const { size, viewport, mobile, rest } of [
  { size: 'desktop', viewport: { width: 900, height: 700 }, mobile: false, rest: 46 },
  { size: 'mobile', viewport: { width: 390, height: 800 }, mobile: true, rest: 48 },
]) {
  test(`an emptied island keeps the dock at its resting height through the grace, then closes (${size})`, async (t) => {
    const page = await dockPage(t);
    await page.setViewport(viewport);
    if (mobile) await page.evaluate(() => document.documentElement.setAttribute('data-mixdog-mobile-tabs', ''));
    const { slot, full, held, holding, after } = await page.evaluate(async () => {
      const height = () => document.querySelector('.composer-region').getBoundingClientRect().height;
      window.__render(true);
      await window.__frame();
      await window.__frame();
      const slot = document.querySelector('.composer-island-slot');
      const reaches = (presence) =>
        new Promise((resolve) => {
          const there = () => slot.getAttribute('data-presence') === presence;
          if (there()) return resolve();
          new MutationObserver((_, observer) => {
            if (!there()) return;
            observer.disconnect();
            resolve();
          }).observe(slot, { attributes: true, attributeFilter: ['data-presence'] });
        });
      const resting = slot.getBoundingClientRect().height;
      const full = height();
      window.__render(false);
      await reaches('grace');
      const held = [height()];
      const start = performance.now();
      // Up to just short of the island's collapse grace.
      while (performance.now() - start < 400) {
        await window.__frame();
        held.push(height());
      }
      const holding = slot.getAttribute('data-presence');
      await reaches('closed');
      await window.__frame();
      return { slot: resting, full, held, holding, after: height() };
    });
    assert.equal(slot, rest);
    assert.deepEqual(new Set(held), new Set([full]), 'the dock keeps its height');
    assert.equal(holding, 'grace', 'held, not yet closing');
    assert.equal(after, full - rest, 'closed, it takes no room');
  });
}

test('remounted and newly arriving approvals draw at their final state with no entrance fade', async (t) => {
  const page = await islandPage(t);
  const result = await page.evaluate(async () => {
    window.__render('session-a', { approval: true });
    await window.__frame();
    await window.__frame();
    // The session switch: a fresh island that already carries an approval.
    window.__render('session-b', { approval: true });
    await Promise.resolve();
    const atMount = window.__entry();
    const frames = [];
    for (let shown = 0; shown < 12; shown += 1) {
      await window.__frame();
      frames.push(window.__entry());
    }
    // Same island receiving an approval after its first frame: still no entrance fade.
    window.__render('session-c');
    await window.__frame();
    await window.__frame();
    window.__render('session-c', { approval: true });
    await Promise.resolve();
    const arrival = window.__entry();
    return { atMount, frames, arrival };
  });
  assert.deepEqual(result.atMount, { opacity: 1, fades: 0 }, 'no entry animation on remount');
  assert.equal(Math.min(...result.frames.map((frame) => frame.opacity)), 1, 'opaque on every painted frame');
  assert.equal(Math.max(...result.frames.map((frame) => frame.fades)), 0);
  assert.deepEqual(result.arrival, { opacity: 1, fades: 0 }, 'an approval arriving after mount draws immediately');
});

test('a slot opening on a shown island grows to its target height in one continuous motion, never in one step', async (t) => {
  const page = await islandPage(t, { virtual: true });
  const opening = await page.evaluate(async () => {
    window.__render('motion');
    await window.__frame();
    await window.__frame();
    window.__render('motion', { segment: true });
    const slot = document.querySelector('.composer-island-slot');
    const heights = [];
    const start = performance.now();
    while (performance.now() - start < 400) {
      await window.__frame();
      heights.push(slot.offsetHeight);
    }
    return {
      target: Number.parseFloat(slot.style.getPropertyValue('--island-slot-height')),
      heights,
      presence: slot.getAttribute('data-presence'),
    };
  });
  const { target, heights } = opening;
  assert.ok(target > 0);
  assert.equal(opening.presence, 'open');
  assert.equal(heights.at(-1), Math.round(target), 'it lands at its target height');
  assert.ok(
    heights.every((height, at) => at === 0 || height >= heights[at - 1]),
    `it only grows: ${heights.join(' ')}`
  );
  const between = new Set(heights.filter((height) => height > 0 && height < Math.round(target)));
  assert.ok(between.size >= 3, `it passes through the heights between: ${heights.join(' ')}`);
});

test('the shared poll runs once for all subscribers, pauses while hidden and refreshes on becoming visible', async (t) => {
  const { subscribeSharedPoll } = await import('./shared-pool-poll.ts');
  const saved = { window: globalThis.window, document: globalThis.document };
  const doc = Object.assign(new EventTarget(), { hidden: false });
  const timers = new Map();
  let nextTimer = 1;
  globalThis.document = doc;
  globalThis.window = {
    setInterval: (fn) => {
      timers.set(nextTimer, fn);
      return nextTimer++;
    },
    clearInterval: (id) => timers.delete(id),
  };
  t.after(() => {
    globalThis.window = saved.window;
    globalThis.document = saved.document;
  });
  let refreshes = 0;
  const key = {};
  const refresh = () => void refreshes++;
  const off1 = subscribeSharedPoll(key, refresh, 2000);
  const off2 = subscribeSharedPoll(key, refresh, 2000);
  assert.equal(timers.size, 1, 'two islands share one interval');
  doc.hidden = true;
  doc.dispatchEvent(new Event('visibilitychange'));
  assert.equal(timers.size, 0, 'hidden pauses the poll');
  doc.hidden = false;
  doc.dispatchEvent(new Event('visibilitychange'));
  assert.equal(refreshes, 1, 'becoming visible refreshes at once');
  assert.equal(timers.size, 1);
  off1();
  assert.equal(timers.size, 1, 'poll stays while a subscriber remains');
  off2();
  assert.equal(timers.size, 0);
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

test('the files segment opens an island menu listing every file; Escape closes it and returns focus', async (t) => {
  const { document, window, state, segment, menu, all, fileRows, items, flush, pressEscape } = await mountFilesMenu(t);
  assert.ok(segment(), 'the session has uncommitted files');
  assert.equal(segment().getAttribute('aria-haspopup'), 'menu');

  // Click opens the menu (no Changes yet): View changes, a separator, Delete history.
  await act(async () => segment().click());
  await flush();
  assert.equal(state.opened, 0);
  assert.equal(segment().getAttribute('aria-expanded'), 'true');
  // Like the island's other tabs it expands the island upward in place: an
  // island panel inside the island, not a popup portaled under it.
  const island = document.querySelector('.composer-island');
  assert.equal(island.dataset.expanded, 'files-menu');
  assert.equal(island.dataset.mode, 'panel');
  assert.ok(island.contains(menu()));
  assert.ok(menu().closest('.composer-island-panel'));
  // Every file in one list (dir muted, name, counts), then Delete history · View changes.
  assert.deepEqual(
    all().map((item) => item.textContent),
    ['src/a.ts+3 −1', 'b.ts+2', 'Delete history', 'View changes']
  );
  assert.equal(fileRows()[0].querySelector('.turn-review-files-dir').textContent, 'src/');
  assert.equal(fileRows()[0].querySelector('.diff-stats i').textContent, '+3');
  assert.equal(fileRows()[0].querySelector('.diff-stats em').textContent, '−1');
  assert.ok(items()[1].classList.contains('danger'));
  assert.equal(document.activeElement, fileRows()[0], 'keyboard focus lands on the first item');
  await act(async () => menu().dispatchEvent(new window.KeyboardEvent('keydown', { key: 'ArrowDown', bubbles: true })));
  assert.equal(document.activeElement, fileRows()[1]);
  await pressEscape();
  assert.equal(menu(), null, 'Escape closes the menu');
  assert.equal(island.dataset.expanded, undefined);
  assert.equal(document.activeElement, segment(), 'focus returns to the segment');
});

test('View changes opens the list of every file in Changes', async (t) => {
  const { state, segment, menu, items } = await mountFilesMenu(t);
  await act(async () => segment().click());
  await act(async () => items()[0].click());
  assert.equal(state.opened, 1);
  assert.equal(menu(), null);
  assert.equal(pendingSessionDiffFileRequest('island-files').path, '', 'the list of every file');
});

test('a file row opens the session diff on that file', async (t) => {
  const { state, segment, menu, fileRows } = await mountFilesMenu(t);
  await act(async () => segment().click());
  await act(async () => fileRows()[1].click());
  assert.equal(state.opened, 1);
  assert.equal(menu(), null);
  assert.equal(pendingSessionDiffFileRequest('island-files').path, 'b.ts');
});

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

test('a Git root picks its Changes source in the files menu; an empty source keeps the open menu', async (t) => {
  const { root, document, window } = mount(t);
  await import('./TurnReview');
  window.localStorage.removeItem('mixdog.session-changes-source.v1');
  window.mixdogDesktop.gitStatus = async () => ({ repository: true, root: 'C:/git-files', files: [] });
  window.mixdogDesktop.gitReview = async () => ({
    repository: true,
    root: 'C:/git-files',
    base: 'HEAD',
    files: [{ path: 'left-over.ts', status: 'M', additions: 4, deletions: 1, untracked: false }],
  });
  window.mixdogDesktop.invokeCapability = async (request) => {
    if (request.capability === 'getTurnReviewDiff') {
      return { value: { supported: true, authoritative: true, files: [], patch: '', historyTurns: 1 } };
    }
    // This session has touched nothing yet.
    return { value: { supported: true, authoritative: true, files: [], patch: '' } };
  };
  await act(async () =>
    root.render(
      React.createElement(
        ComposerDock,
        dockProps({
          reviewSessionId: 'island-source',
          reviewCwd: 'C:/git-files',
          reviewItems: [{ kind: 'turndone', id: 'island-source-done' }],
          onOpenSessionDiff: () => {},
        })
      )
    )
  );
  const flush = () => act(async () => new Promise((resolve) => setTimeout(resolve, 0)));
  const segment = () => document.querySelector('.turn-review-segment');
  const panel = () => document.querySelector('.turn-review-files-panel');
  const sourceName = () => panel()?.querySelector('.turn-review-files-source')?.textContent;
  const sourceItems = () => [...document.querySelectorAll('.row-overflow-menu [role="menuitemcheckbox"]')];
  const pick = async (label) => {
    const trigger = panel().querySelector('.row-overflow-trigger');
    await act(async () => {
      trigger.dispatchEvent(new window.MouseEvent('pointerdown', { bubbles: true, button: 0 }));
    });
    const item = sourceItems().find((node) => node.textContent === label);
    // A press inside the portaled picker belongs to it, not outside the island.
    await act(async () => item.dispatchEvent(new window.MouseEvent('pointerdown', { bubbles: true, button: 0 })));
    await act(async () => item.click());
    await flush();
  };
  await flush();
  assert.ok(segment(), 'the Git root has uncommitted files');
  await act(async () => segment().click());
  await flush();
  assert.equal(sourceName(), 'Uncommitted', 'the header names the source');
  const trigger = panel().querySelector('.row-overflow-trigger');
  assert.equal(trigger.getAttribute('aria-label'), 'Changes source');
  assert.equal(trigger.dataset.tooltip, 'Changes source');
  await act(async () => trigger.dispatchEvent(new window.MouseEvent('pointerdown', { bubbles: true, button: 0 })));
  assert.deepEqual(
    sourceItems().map((item) => [
      item.textContent,
      item.getAttribute('aria-checked'),
      item.classList.contains('menu-separator'),
    ]),
    [
      ['Last turn', 'false', false],
      ['Current session', 'false', false],
      ['This branch', 'false', true],
      ['Uncommitted', 'true', false],
      ['Unstaged', 'false', false],
      ['Staged', 'false', false],
    ]
  );
  assert.equal(document.activeElement, sourceItems()[0], 'keyboard focus lands on the first source');
  // Escape closes only the picker.
  await act(async () =>
    document.activeElement.dispatchEvent(new window.KeyboardEvent('keydown', { key: 'Escape', bubbles: true }))
  );
  assert.equal(document.querySelector('.row-overflow-menu'), null);
  assert.ok(panel(), 'the files menu stays open');

  await pick('Current session');
  assert.equal(window.localStorage.getItem('mixdog.session-changes-source.v1'), 'session');
  assert.ok(panel(), 'an empty source keeps the open menu');
  assert.equal(sourceName(), 'Current session');
  assert.equal(panel().querySelector('.turn-review-files-empty').textContent, 'No changes from this session.');
  assert.equal(panel().querySelectorAll('.turn-review-files-row').length, 0);
  assert.equal(panel().querySelector('.turn-review-files-foot').hidden, true);

  // Back to a source with files, from the same menu.
  await pick('Uncommitted');
  assert.equal(panel().querySelector('.turn-review-files-empty'), null);
  assert.deepEqual(
    [...panel().querySelectorAll('.turn-review-files-row')].map((row) => row.textContent),
    ['left-over.ts+4 −1']
  );

  // Closed on an empty source, the segment hides as before.
  await pick('Current session');
  await act(async () => panel().querySelector('.composer-island-close').click());
  await flush();
  assert.equal(segment(), null);
  window.localStorage.removeItem('mixdog.session-changes-source.v1');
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

test('the branch segment shows for every git session: branch, detached commit, worktree', async (t) => {
  const { root, document, window } = mount(t);
  window.mixdogDesktop.gitStatus = async () => ({ branch: 'HEAD (0123abcd)', detached: true });
  const segment = () => document.querySelector('.composer-island-seg-branch');
  const render = (workspace) =>
    act(async () => root.render(React.createElement(ComposerDock, dockProps({ workspace }))));
  await render(null);
  assert.equal(segment(), null, 'no workspace, no segment');
  await render(projectWorkspace({ repoCommonDir: null, branch: null }));
  assert.equal(segment(), null, 'outside a git repository, no segment');
  // main: the branch glyph and the name; no worktree look.
  await render(projectWorkspace());
  assert.equal(segment().querySelector('.composer-island-seg-text').textContent, 'main');
  assert.ok(segment().querySelector('svg.lucide-git-branch'));
  assert.equal(segment().classList.contains('composer-island-seg-worktree'), false);
  assert.equal(segment().querySelector('.composer-island-seg-sub'), null);
  // A detached HEAD names its short commit.
  await render(projectWorkspace({ branch: null, baseCommit: null, revision: 5 }));
  await act(async () => new Promise((resolve) => setTimeout(resolve, 0)));
  assert.equal(segment().querySelector('.composer-island-seg-text').textContent, '0123abc');
  // The same session entering its worktree: the branch, its prefix and the base.
  await render(worktreeWorkspace());
  assert.ok(segment().classList.contains('composer-island-seg-worktree'));
  assert.ok(segment().querySelector('svg.lucide-git-fork'));
  assert.equal(segment().querySelector('.composer-island-seg-prefix').textContent, 'mixdog/');
  assert.equal(segment().querySelector('.composer-island-seg-text').textContent, 'mixdog/fix-login');
  assert.equal(segment().querySelector('.composer-island-seg-sub').textContent, 'main');
  assert.equal(segment().getAttribute('aria-expanded'), 'false');
  // A worktree folder that went missing names itself instead.
  await render(worktreeWorkspace({ transition: { state: 'recovery', txId: null } }));
  assert.ok(segment().classList.contains('composer-island-seg-warning'));
  assert.equal(segment().querySelector('.composer-island-seg-text').textContent, 'Worktree missing');

  // A recent session still paints its last branch immediately on remount,
  // even before a lane or branch menu answers.
  await render(worktreeWorkspace());
  await act(async () => root.render(null));
  await render(null);
  assert.equal(segment().querySelector('.composer-island-seg-text').textContent, 'mixdog/fix-login');
  assert.equal(segment().querySelector('.composer-island-seg-sub').textContent, 'main');
  await act(async () => root.render(null));
  _runIdleReclaimForTest();
  await render(null);
  assert.equal(
    segment().querySelector('.composer-island-seg-text').textContent,
    'mixdog/fix-login',
    'a stay in the background keeps the last known branch'
  );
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

test('the worktree menu is an island tab with search, branches and the Merge and Remove actions', async (t) => {
  const { document, segment, menu, item } = await mountWorktreeMerge(t, MERGE_CONFLICTS);
  await act(async () => segment().click());
  // An island tab like the others: the island expands into the branch panel.
  assert.ok(menu());
  assert.ok(document.querySelector('.composer-island').contains(menu()));
  assert.equal(document.querySelector('.composer-island').dataset.expanded, 'branch');
  assert.equal(segment().getAttribute('aria-expanded'), 'true');
  // Search and branches, then the worktree actions in the footer.
  assert.equal(menu().querySelector('input[type="search"]').placeholder, 'Search branches');
  assert.ok(menu().querySelector('.branch-row-more'), 'branch actions are available inside the island too');
  assert.equal(document.activeElement, item('merge'), 'focus starts on the first action');
  assert.deepEqual(
    [...menu().querySelectorAll('[data-action-id]')].map((node) => [
      node.textContent,
      node.getAttribute('aria-label'),
      node.title,
      Boolean(node.querySelector('svg')),
    ]),
    [
      ['Merge', 'Merge into main', 'Merge into main', true],
      ['Remove', 'Remove worktree', 'Remove worktree', true],
    ],
    'a short word on the button, the full wording and the target in its tooltip and name'
  );
  assert.equal(item('remove').getAttribute('data-danger'), 'true');
  assert.deepEqual(
    [...menu().querySelectorAll('[data-kind="branch"]')].map((row) => [
      row.querySelector('span').textContent,
      row.querySelector('small')?.textContent ?? '',
      Boolean(row.querySelector('.branch-menu-check')),
    ]),
    [
      ['mixdog/fix-login', '', true],
      ['main', '', false],
    ]
  );
  assert.equal(menu().querySelector('[data-kind="worktree"], [data-kind="create"]'), null);
});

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

test('a clean merge flashes the result on the island', async (t) => {
  const { popup, flash, runMerge } = await mountWorktreeMerge(t, { merged: true, target: 'main', commit: 'def456' });
  await runMerge();
  assert.equal(popup(), null);
  assert.equal(flash().textContent, 'Merged mixdog/fix-login into main');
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

test('the merge notice belongs to the merging session: another session never shows it and a return after expiry does not replay it', async (t) => {
  const { render, flash, runMerge } = await mountWorktreeMerge(t, { merged: true, target: 'main', commit: 'def456' });
  await runMerge();
  assert.ok(flash());
  await render({ sessionId: 'other-session', reviewSessionId: 'other-session' });
  assert.equal(flash(), null);
  await act(async () => t.mock.timers.tick(2_700));
  await render({});
  assert.equal(flash(), null);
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

test('a merge whose route changes mid-flight still flashes on the merging session only, once', async (t) => {
  t.mock.timers.enable({ apis: ['setTimeout', 'Date'], now: 5_000_000 });
  const { root, document, window } = mount(t);
  let release = () => {};
  window.mixdogDesktop.invokeCapability = async (request) => {
    if (request.capability === 'getBranchMenu') return { value: worktreeMenu() };
    if (request.capability !== 'mergeWorkspace') return { value: null };
    // Gate the merge: it settles only when the test says so.
    await new Promise((resolve) => {
      release = resolve;
    });
    return { value: { merged: true, target: 'main', commit: 'gated1' } };
  };
  const render = (props) =>
    act(async () =>
      root.render(React.createElement(ComposerDock, dockProps({ workspace: worktreeWorkspace(), ...props })))
    );
  const flash = () => document.querySelector('.composer-island-flash');
  await render({});
  await act(async () => document.querySelector('.composer-island-seg-worktree').click());
  await act(async () => document.querySelector('.composer-island-branch-panel [data-action-id="merge"]').click());
  await act(async () => footButton('Merge').click());
  // The route address of the same session changes while the merge runs: the
  // island remounts under the new key.
  await render({ reviewSessionId: 'island-session-route-2' });
  await act(async () => release());
  await act(async () => t.mock.timers.tick(0));
  assert.equal(flash()?.textContent, 'Merged mixdog/fix-login into main');
  // Another session never shows it, and after it expired a return does not replay it.
  await render({ sessionId: 'other-session', reviewSessionId: 'other-session' });
  assert.equal(flash(), null);
  await act(async () => t.mock.timers.tick(2_700));
  await render({ reviewSessionId: 'island-session-route-2' });
  assert.equal(flash(), null);
});

test('the uncommitted-files choice closes the island branch menu; Cancel leaves it closed', async (t) => {
  const { root, document, window } = mount(t);
  window.mixdogDesktop.invokeCapability = async (request) => {
    if (request.capability === 'getBranchMenu') return { value: projectMenu() };
    throw new Error('WORKTREE_DIRTY_CHOICE: dirty\n[worktree-details] {"count":2,"paths":["a.ts","b.ts"]}');
  };
  await act(async () => root.render(React.createElement(ComposerDock, dockProps({ workspace: projectWorkspace() }))));
  const segment = () => document.querySelector('.composer-island-seg-branch');
  const menu = () => document.querySelector('.composer-island-branch-panel');
  const dialog = () => dialogTitled('Uncommitted files in the project folder: 2');
  await act(async () => segment().click());
  await act(async () => menu().querySelector('[data-kind="branch"]:not([data-mark])').click());
  assert.ok(dialog(), 'the choice opened');
  assert.equal(menu(), null, 'the menu closed before the dialog opened');
  assert.equal(segment().getAttribute('aria-expanded'), 'false');
  await act(async () => footButton('Cancel').click());
  assert.equal(dialog(), null);
  assert.equal(menu(), null);
  assert.ok(segment(), 'the segment stays');
});

test('the branch segment keeps the last branch while a refused move re-reads the workspace', async (t) => {
  const { root, document, window } = mount(t);
  let menuRead = 0;
  window.mixdogDesktop.invokeCapability = async (request) => {
    if (request.capability === 'getBranchMenu') {
      menuRead += 1;
      // The first read names the branch; later reads fail mid-transition.
      if (menuRead === 1) return { value: projectMenu() };
      throw new Error('WORKTREE_BUSY_JOBS: busy');
    }
    throw new Error(
      'WORKTREE_DIRTY: refused\n[worktree-details] {"reason":"operation-in-progress","operation":"merge"}'
    );
  };
  const segment = () => document.querySelector('.composer-island-seg-branch');
  const render = (props) =>
    act(async () => root.render(React.createElement(ComposerDock, dockProps({ workspace: null, ...props }))));
  // A session that never left its folder publishes no workspace: the menu read names the branch.
  await render({});
  await act(async () => new Promise((resolve) => setTimeout(resolve, 0)));
  assert.equal(segment().querySelector('.composer-island-seg-text').textContent, 'main');
  // Work starts and settles (each re-reads the menu, which now fails): never a gap.
  await render({ reviewBusy: true });
  assert.equal(segment()?.querySelector('.composer-island-seg-text').textContent, 'main');
  await act(async () => new Promise((resolve) => setTimeout(resolve, 0)));
  assert.equal(segment()?.querySelector('.composer-island-seg-text').textContent, 'main');
  await render({ reviewBusy: false });
  await act(async () => new Promise((resolve) => setTimeout(resolve, 0)));
  assert.ok(menuRead >= 3);
  assert.equal(segment()?.querySelector('.composer-island-seg-text').textContent, 'main');
  // A live snapshot dropping its workspace mid-move keeps the last one too.
  await render({ workspace: projectWorkspace({ branch: 'pr-67' }) });
  assert.equal(segment().querySelector('.composer-island-seg-text').textContent, 'pr-67');
  await render({
    workspace: projectWorkspace({
      branch: null,
      repoCommonDir: null,
      transition: { state: 'switching', txId: 'move' },
    }),
  });
  // The stub stands aside for the menu's workspace (the last read: main).
  assert.equal(segment()?.querySelector('.composer-island-seg-text').textContent, 'main');
  // Another session starts from its own state.
  await render({ sessionId: 'other-session', reviewSessionId: 'other-session', workspace: null });
  await act(async () => new Promise((resolve) => setTimeout(resolve, 0)));
  assert.equal(segment(), null);
});

test('on main the segment opens the New Task branch menu; Worktree provisions now', async (t) => {
  const { root, document, window } = mount(t);
  const calls = [];
  window.mixdogDesktop.invokeCapability = async (request) => {
    calls.push(request);
    if (request.capability === 'getBranchMenu') return { value: projectMenu() };
    return { value: { revision: 5, workspace: worktreeWorkspace({ revision: 5 }) } };
  };
  await act(async () => root.render(React.createElement(ComposerDock, dockProps({ workspace: projectWorkspace() }))));
  const segment = () => document.querySelector('.composer-island-seg-branch');
  const menu = () => document.querySelector('.composer-island-branch-panel');
  await act(async () => segment().click());
  assert.equal(menu().querySelector('input[type="search"]').placeholder, 'Search branches');
  assert.ok(menu().querySelector('.branch-row-more'));
  assert.deepEqual(
    [...menu().querySelectorAll('.composer-island-panel-foot button')].map((button) => [
      button.dataset.kind,
      button.textContent,
    ]),
    [
      ['create', 'New branch'],
      ['worktree', 'New worktree'],
      ['prune', 'Clean up'],
    ]
  );
  const rows = [...menu().querySelectorAll('.branch-menu-list .branch-menu-item')];
  assert.deepEqual(
    rows.map((row) => [row.querySelector('span').textContent, row.querySelector('small')?.textContent ?? '']),
    [
      ['main', ''],
      ['pr-67', ''],
      ['ext', ''],
    ]
  );
  assert.deepEqual(
    [...menu().querySelectorAll('.branch-menu-check')].map((check) => check.closest('[data-branch]')?.dataset.branch),
    ['main'],
    'without the worktree intent the check marks the current branch alone'
  );
  for (const shell of menu().querySelectorAll('.branch-row-shell')) {
    assert.ok(shell.querySelector(':scope > .branch-menu-item'), 'the row is in its shell');
    assert.ok(shell.querySelector(':scope > .branch-row-more'), 'the … trigger sits in the same row shell');
  }
  await act(async () => menu().querySelector('.composer-island-panel-foot [data-kind="worktree"]').click());
  await act(async () => new Promise((resolve) => setTimeout(resolve, 0)));
  assert.deepEqual(
    calls.filter((call) => call.capability === 'requestWorktree'),
    [{ capability: 'requestWorktree', args: [{ expectedRevision: 4, provision: true }], sessionId: 'island-session' }]
  );
  assert.equal(menu(), null);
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

test('the branch segment paints at once from the last known workspace when a session is shown again', async (t) => {
  const { root, document, window } = mount(t);
  const gate = Promise.withResolvers();
  let gated = false;
  window.mixdogDesktop.invokeCapability = async (request) => {
    if (request.capability !== 'getBranchMenu') return { value: null };
    if (gated) await gate.promise;
    return { value: projectMenu() };
  };
  const segmentText = () =>
    document.querySelector('.composer-island-seg-branch')?.querySelector('.composer-island-seg-text')?.textContent;
  const render = (props) =>
    act(async () => root.render(React.createElement(ComposerDock, dockProps({ workspace: null, ...props }))));
  await render({});
  await tick();
  assert.equal(segmentText(), 'main');
  // Another session shows (the island remounts), then this one again while
  // its workspace read is still outstanding: never a pill without the branch.
  gated = true;
  await render({ sessionId: 'other-session', reviewSessionId: 'other-session' });
  await render({});
  assert.equal(segmentText(), 'main', 'cached branch before the background refresh answers');
  gate.resolve();
  await tick();
  assert.equal(segmentText(), 'main');
});

test('the branch menu opens with its cached list and a fresh list updates in place, keeping the focused row', async (t) => {
  const { root, document, window } = mount(t);
  let gate = null;
  const fresh = () => ({
    ...projectMenu(),
    branches: [islandBranch('aaa-new'), ...projectMenu().branches],
    occupancy: [...projectMenu().occupancy, { branch: 'aaa-new', kind: 'free' }],
  });
  window.mixdogDesktop.invokeCapability = async (request) => {
    if (request.capability !== 'getBranchMenu') return { value: null };
    if (gate) await gate.promise;
    return { value: gate ? fresh() : projectMenu() };
  };
  await act(async () => root.render(React.createElement(ComposerDock, dockProps({ workspace: projectWorkspace() }))));
  const segment = () => document.querySelector('.composer-island-seg-branch');
  const menu = () => document.querySelector('.composer-island-branch-panel');
  const names = () => [...menu().querySelectorAll('[data-kind="branch"]')].map((row) => row.dataset.branch);
  await act(async () => segment().click());
  await tick();
  assert.deepEqual(names(), ['main', 'pr-67', 'ext']);
  await act(async () => segment().click());
  assert.equal(menu(), null);
  // Reopen: the cached list is there at once while the re-read is outstanding.
  gate = Promise.withResolvers();
  await act(async () => segment().click());
  assert.deepEqual(names(), ['main', 'pr-67', 'ext']);
  assert.equal(menu().querySelector('[data-loading]'), null, 'a cached list shows no loading state');
  const row = menu().querySelector('[data-branch="pr-67"]');
  row.focus();
  gate.resolve();
  await tick();
  assert.deepEqual(names(), ['main', 'aaa-new', 'pr-67', 'ext']);
  assert.equal(menu().querySelector('[data-branch="pr-67"]'), row, 'the same row element is kept');
  assert.equal(document.activeElement, row, 'focus stays on the row');
});

test('without a cached list the branch menu shows a loading line until the first list arrives', async (t) => {
  const { root, document, window } = mount(t);
  const gate = Promise.withResolvers();
  window.mixdogDesktop.invokeCapability = async (request) => {
    if (request.capability !== 'getBranchMenu') return { value: null };
    await gate.promise;
    return { value: projectMenu() };
  };
  await act(async () => root.render(React.createElement(ComposerDock, dockProps({ workspace: projectWorkspace() }))));
  await act(async () => document.querySelector('.composer-island-seg-branch').click());
  const menu = () => document.querySelector('.composer-island-branch-panel');
  assert.equal(menu().querySelector('[data-loading]').textContent, 'Loading branches…');
  assert.equal(menu().querySelectorAll('[data-kind="branch"]').length, 0);
  gate.resolve();
  await tick();
  assert.equal(menu().querySelector('[data-loading]'), null);
  assert.equal(menu().querySelectorAll('[data-kind="branch"]').length, 3);
});

test('a chosen branch shows a spinner on its row and a pending mark on the segment until a refusal arrives', async (t) => {
  const { root, document, window } = mount(t);
  const gate = Promise.withResolvers();
  window.mixdogDesktop.invokeCapability = async (request) => {
    if (request.capability === 'getBranchMenu') return { value: projectMenu() };
    await gate.promise;
    throw new Error(
      'WORKTREE_DIRTY: refused\n[worktree-details] {"reason":"operation-in-progress","operation":"merge"}'
    );
  };
  await act(async () => root.render(React.createElement(ComposerDock, dockProps({ workspace: projectWorkspace() }))));
  const segment = () => document.querySelector('.composer-island-seg-branch');
  const menu = () => document.querySelector('.composer-island-branch-panel');
  await act(async () => segment().click());
  await tick();
  const row = menu().querySelector('[data-branch="pr-67"]');
  assert.equal(segment().getAttribute('aria-busy'), null);
  await act(async () => row.click());
  // Nothing has arrived yet: the choice is already visible.
  assert.equal(row.dataset.pending, 'true');
  assert.ok(row.querySelector('.progress-spinner-turn'), 'the chosen row spins');
  assert.equal(menu().querySelector('[data-branch="main"] .progress-spinner-turn'), null, 'other rows do not');
  assert.equal(segment().getAttribute('aria-busy'), 'true');
  assert.ok(segment().querySelector('.progress-spinner-turn'), 'the segment shows a pending mark');
  assert.equal(segment().querySelector('.composer-island-seg-pending'), null, 'a checkout is not a worktree move');
  gate.resolve();
  await tick();
  assert.ok(menu().querySelector('.branch-menu-notice[role="alert"]'), 'the refusal notice');
  assert.equal(menu().querySelector('[data-pending]'), null);
  assert.equal(segment().getAttribute('aria-busy'), null);
  assert.equal(segment().querySelector('.progress-spinner-turn'), null);
});

test('moving into a worktree with carried changes shows a pending line on the segment until it settles', async (t) => {
  const { root, document, window } = mount(t);
  const gate = Promise.withResolvers();
  window.mixdogDesktop.invokeCapability = async (request) => {
    if (request.capability === 'getBranchMenu') return { value: projectMenu() };
    if (!request.args[0].carryChanges) {
      throw new Error('WORKTREE_DIRTY_CHOICE: dirty\n[worktree-details] {"count":2,"paths":["a.ts","b.ts"]}');
    }
    await gate.promise;
    return { value: { revision: 5, workspace: worktreeWorkspace({ revision: 5 }) } };
  };
  await act(async () => root.render(React.createElement(ComposerDock, dockProps({ workspace: projectWorkspace() }))));
  const segment = () => document.querySelector('.composer-island-seg-branch');
  const text = () => segment().querySelector('.composer-island-seg-text');
  await act(async () => segment().click());
  await tick();
  await act(async () => document.querySelector('.composer-island-branch-panel [data-kind="worktree"]').click());
  assert.ok(dialogTitled('Uncommitted files in the project folder: 2'));
  assert.equal(segment().querySelector('.composer-island-seg-pending'), null, 'nothing runs while the user chooses');
  assert.equal(segment().getAttribute('aria-busy'), null);
  await act(async () => footButton('Bring changes').click());
  // The width never changes: the label stays the branch, the move is named in the tooltip and aria.
  assert.equal(segment().querySelector('.composer-island-seg-pending'), null);
  assert.equal(segment().title, 'Moving to the worktree…');
  assert.match(segment().getAttribute('aria-label'), /Moving to the worktree…$/);
  assert.ok(segment().querySelector('.progress-spinner-turn'));
  assert.equal(segment().getAttribute('aria-busy'), 'true');
  // The branch name keeps its place in the same cell, so the width holds.
  assert.equal(text().querySelector('.composer-island-seg-label').textContent, 'main');
  gate.resolve();
  await tick();
  assert.equal(segment().querySelector('.composer-island-seg-pending'), null);
  assert.equal(segment().getAttribute('aria-busy'), null);
});

test('a shell finishing never drops out of the segment between the running and finished records', async (t) => {
  const { root, document } = mount(t);
  const job = (id, startedAt) => ({ taskId: id, command: 'npm test', startedAt });
  const segment = () => document.querySelector('.composer-island-seg-shell');
  const done = (id, startedAt) => ({
    taskId: id,
    command: 'npm test',
    startedAt,
    status: 'completed',
    exitCode: 0,
    finishedAt: Date.now(),
  });
  await act(async () => root.render(React.createElement(ComposerDock, dockProps())));
  await publish({ shellJobs: { count: 2, jobs: [job('a', 1000), job('b', 2000)], finished: [done('z', 500)] } });
  assert.equal(segment().textContent, '2 shells', 'running shells only');
  // The host drops "b" from the running list before it lists it as finished.
  await publish({ shellJobs: { count: 1, jobs: [job('a', 1000)], finished: [done('z', 500)] } });
  await act(() => sleep(40));
  assert.equal(segment().textContent, '2 shells', 'the count does not dip');
  assert.ok(segment().querySelector('.composer-island-pulse'), 'still running');
  await publish({ shellJobs: { count: 1, jobs: [job('a', 1000)], finished: [done('b', 2000), done('z', 500)] } });
  // Lane publications coalesce per animation frame.
  await act(() => sleep(40));
  assert.equal(segment().textContent, '1 shell');
});

test('a shell whose finished record never comes leaves the segment after the grace', async (t) => {
  t.mock.timers.enable({ apis: ['setTimeout', 'Date'], now: 1_000_000 });
  const { root, document } = mount(t);
  await act(async () => root.render(React.createElement(ComposerDock, dockProps())));
  await publish({ shellJobs: { count: 1, jobs: [{ taskId: 'a', command: 'x', startedAt: 1000 }] } });
  await publish({ shellJobs: { count: 0, jobs: [] } });
  await act(async () => t.mock.timers.tick(20));
  assert.ok(document.querySelector('.composer-island-seg-shell'), 'kept during the grace');
  await act(async () => t.mock.timers.tick(2100));
  assert.equal(document.querySelector('.composer-island-seg-shell'), null);
});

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

test('the branch tab lives in the island: search, branches with ✓, footer actions', async (t) => {
  const { document, island, panel, open } = await mountBranchTab(t);
  // No floating popup anywhere: the menu lives in the island.
  await open();
  assert.equal(document.querySelector('.branch-menu'), null);
  assert.ok(island().contains(panel()));
  assert.equal(island().dataset.expanded, 'branch');
  assert.equal(document.querySelector('.composer-island-slot').dataset.mode, 'panel');
  assert.equal(panel().querySelector('.composer-island-phead .composer-island-tab').textContent, 'main');
  assert.ok(panel().querySelector('.composer-island-tab svg.lucide-git-branch'));
  assert.equal(panel().querySelector('input[type="search"]').placeholder, 'Search branches');
  assert.equal(panel().querySelector('.branch-menu-list [data-kind="worktree"]'), null, 'no "Worktree" row');
  assert.equal(panel().querySelector('.composer-island-panel-foot [data-kind="worktree"]').textContent, 'New worktree');
  assert.ok(panel().querySelector('[data-branch="main"] .branch-menu-check'), '✓ on the current branch');
  assert.equal(panel().querySelectorAll('.branch-menu-check').length, 1);
  assert.equal(panel().querySelector('[data-branch="ext"]').title, 'Checked out in an unmanaged worktree: /elsewhere');
  assert.equal(panel().querySelector('[data-branch="ext"]').getAttribute('aria-disabled'), 'true');
  const prune = panel().querySelector('.composer-island-panel-foot-end [data-kind="prune"]');
  assert.ok(prune, 'Clean up worktrees in the footer');
  assert.ok(prune.classList.contains('composer-island-button'), 'styled like New branch');
  assert.equal(prune.parentElement.previousElementSibling?.dataset.kind, 'worktree', 'at the end, after New worktree');
  assert.ok(prune.querySelector('svg.lucide-brush-cleaning'));
  assert.ok(
    panel().querySelector('[data-branch="ext"] svg[class*="lucide-folder-git"]'),
    'a worktree branch shows the folder icon'
  );
});

test('the ✕ closes the branch tab and hands focus back', async (t) => {
  const { document, island, segment, panel, open } = await mountBranchTab(t);
  await open();
  await act(async () => panel().querySelector('.composer-island-close').click());
  assert.equal(panel(), null);
  assert.equal(island().dataset.expanded, undefined);
  assert.equal(document.activeElement, segment());
});

test('an outside press closes the branch tab', async (t) => {
  const { document, window, panel, open } = await mountBranchTab(t);
  await open();
  await act(async () =>
    document.body.dispatchEvent(new window.MouseEvent('pointerdown', { bubbles: true, button: 0 }))
  );
  assert.equal(panel(), null);
});

test('Escape closes the branch tab', async (t) => {
  const { document, window, panel, open } = await mountBranchTab(t);
  await open();
  await act(async () => document.dispatchEvent(new window.KeyboardEvent('keydown', { key: 'Escape' })));
  assert.equal(panel(), null);
});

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

test('an in-use branch row sits under Worktrees, names its holder even before its title loads, and shares its folder', async (t) => {
  const { root, document, window } = mount(t);
  const base = worktreeMenu();
  const menuWithHolder = {
    ...base,
    branches: [...base.branches, { name: 'held', remote: false }],
    occupancy: [...base.occupancy, { branch: 'held', kind: 'session', sessionId: 'holder-1' }],
  };
  window.mixdogDesktop.invokeCapability = async (request) => ({
    value: request.capability === 'getBranchMenu' ? menuWithHolder : null,
  });
  await act(async () => root.render(React.createElement(ComposerDock, dockProps({ workspace: worktreeWorkspace() }))));
  await act(async () => document.querySelector('.composer-island-seg-worktree').click());
  await tick();
  const row = document.querySelector('.composer-island-branch-panel [data-branch="held"]');
  const groupHead = row.closest('.branch-row-shell').previousElementSibling;
  assert.equal(groupHead?.querySelector('.branch-menu-group-name')?.textContent, 'Worktrees');
  assert.equal(groupHead?.querySelector('.branch-menu-group-count')?.textContent, '1');
  assert.equal(row.dataset.tooltip, undefined);
  assert.equal(row.title, 'Another session', 'a holder whose title is not loaded is still named');
  assert.ok(row.querySelector('svg[class*="lucide-folder-git"]'));
});
test('first frame: a snapshot workspace paints the branch segment at once and the menu is not read until used', async (t) => {
  const { root, document, window } = mount(t);
  const reads = [];
  window.mixdogDesktop.invokeCapability = async (request) => {
    if (request.capability === 'getBranchMenu') reads.push(request.capability);
    return new Promise(() => {});
  };
  await act(async () => root.render(React.createElement(ComposerDock, dockProps({ workspace: projectWorkspace() }))));
  await tick();
  assert.equal(document.querySelector('.composer-island-seg-branch .composer-island-seg-label').textContent, 'main');
  assert.deepEqual(reads, [], 'booting reads no branch menu (it is large over the relay)');
  await act(async () => document.querySelector('.composer-island-seg-branch').click());
  assert.deepEqual(reads, ['getBranchMenu'], 'opening the tab reads it');
});

test('a turn transition re-reads the menu while the tab is open, and not while it is closed', async (t) => {
  const { root, document, window } = mount(t);
  let reads = 0;
  window.mixdogDesktop.invokeCapability = async (request) => {
    if (request.capability !== 'getBranchMenu') return { value: null };
    reads += 1;
    return { value: projectMenu() };
  };
  const render = (reviewBusy) =>
    act(async () =>
      root.render(React.createElement(ComposerDock, dockProps({ workspace: projectWorkspace(), reviewBusy })))
    );
  await render(false);
  await tick();
  // Closed: a turn starting and ending reads nothing.
  await render(true);
  await render(false);
  await tick();
  assert.equal(reads, 0);
  // Open: the next transition keeps the rows current.
  await act(async () => document.querySelector('.composer-island-seg-branch').click());
  await tick();
  const opened = reads;
  assert.ok(opened > 0);
  await render(true);
  await tick();
  assert.ok(reads > opened, 'the open tab follows the turn');
});

test('the branch list is ready before the tab opens: its rows render in the first frame', async (t) => {
  const { root, document, window } = mount(t);
  let reads = 0;
  let gate = null;
  window.mixdogDesktop.invokeCapability = async (request) => {
    if (request.capability !== 'getBranchMenu') return { value: null };
    reads += 1;
    if (gate) await gate.promise;
    return { value: projectMenu() };
  };
  await act(async () => root.render(React.createElement(ComposerDock, dockProps({ workspace: projectWorkspace() }))));
  await tick();
  assert.equal(reads, 0, 'nothing is read at mount');
  const segment = () => document.querySelector('.composer-island-seg-branch');
  // Hover and focus read it ahead of the click.
  await act(async () =>
    segment().dispatchEvent(new window.MouseEvent('pointerover', { bubbles: true, relatedTarget: document.body }))
  );
  await tick();
  assert.equal(reads, 1, 'hover reads ahead');
  await act(async () => segment().focus());
  await tick();
  assert.equal(reads, 2, 'focus reads ahead');
  // Opening while a re-read is outstanding: the rows are there in the very first frame.
  gate = Promise.withResolvers();
  const frames = [];
  const observer = new window.MutationObserver(() => {
    const panel = document.querySelector('.composer-island-branch-panel');
    if (panel) frames.push(panel.querySelectorAll('[data-kind="branch"]').length);
  });
  observer.observe(document.body, { childList: true, subtree: true });
  await act(async () => segment().click());
  observer.disconnect();
  assert.ok(frames.length > 0);
  assert.ok(
    frames.every((count) => count === 3),
    'never an empty or loading panel'
  );
  assert.equal(document.querySelector('.composer-island-branch-panel [data-loading]'), null);
  gate.resolve();
  await tick();
  assert.equal(document.querySelectorAll('.composer-island-branch-panel [data-kind="branch"]').length, 3);
});

test('a stub snapshot workspace falls back to the menu read, which also brings the segment', async (t) => {
  const { root, document, window } = mount(t);
  let reads = 0;
  window.mixdogDesktop.invokeCapability = async (request) => {
    if (request.capability !== 'getBranchMenu') return { value: null };
    reads += 1;
    return { value: projectMenu() };
  };
  const stub = projectWorkspace({ branch: null, repoCommonDir: null });
  await act(async () => root.render(React.createElement(ComposerDock, dockProps({ workspace: stub }))));
  await tick();
  assert.equal(reads, 1);
  assert.equal(document.querySelector('.composer-island-seg-branch .composer-island-seg-label').textContent, 'main');
});

test('a failed read keeps the last good menu and is retried with backoff', async (t) => {
  t.mock.timers.enable({ apis: ['setTimeout'] });
  const { root, document, window } = mount(t);
  let reads = 0;
  window.mixdogDesktop.invokeCapability = async (request) => {
    if (request.capability !== 'getBranchMenu') return { value: null };
    reads += 1;
    if (reads === 2) throw new Error('WORKTREE_BUSY_JOBS: busy');
    if (reads === 1 || reads === 3) return { value: projectMenu() };
    throw new Error('unexpected read');
  };
  const stub = projectWorkspace({ branch: null, repoCommonDir: null });
  await act(async () =>
    root.render(React.createElement(ComposerDock, dockProps({ workspace: stub, reviewBusy: false })))
  );
  assert.equal(document.querySelector('.composer-island-seg-branch .composer-island-seg-label').textContent, 'main');
  // Work starts and settles: the re-read fails, the segment keeps the last good menu.
  await act(async () =>
    root.render(React.createElement(ComposerDock, dockProps({ workspace: stub, reviewBusy: true })))
  );
  assert.equal(reads, 2);
  assert.equal(document.querySelector('.composer-island-seg-branch .composer-island-seg-label').textContent, 'main');
  await act(async () => t.mock.timers.tick(900));
  assert.equal(reads, 3, 'retried after the first backoff');
  assert.equal(document.querySelector('.composer-island-seg-branch .composer-island-seg-label').textContent, 'main');
});
test('a route session without its first lane snapshot mounts no island; it then mounts whole, branch included', async (t) => {
  const { root, document } = mount(t);
  await act(async () =>
    root.render(
      React.createElement(
        ComposerDock,
        dockProps({ sessionId: '', reviewSessionId: 'island-session', workspace: null })
      )
    )
  );
  assert.equal(document.querySelector('.composer-island'), null, 'no empty island while the snapshot is outstanding');
  const frames = [];
  const observer = new window.MutationObserver(() => {
    const island = document.querySelector('.composer-island');
    if (island) frames.push(Boolean(island.querySelector('.composer-island-seg-branch')));
  });
  observer.observe(document.body, { childList: true, subtree: true });
  await act(async () => root.render(React.createElement(ComposerDock, dockProps({ workspace: projectWorkspace() }))));
  observer.disconnect();
  assert.ok(frames.length > 0);
  assert.ok(frames.every(Boolean), 'every observed island state already has the branch segment');
});

test('with its snapshot a session outside any git repository mounts its island once, without a branch segment', async (t) => {
  const { root, document } = mount(t);
  await act(async () => root.render(React.createElement(ComposerDock, dockProps({ workspace: null }))));
  assert.ok(document.querySelector('.composer-island'));
  assert.equal(document.querySelector('.composer-island-seg-branch'), null);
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

test('pill order: agents · shells │ branch · files · git action', async (t) => {
  const { document } = await gitDock(t, {
    cwd: 'C:/git-order',
    files: ['a.ts'],
    pool: [poolAgent('order-a')],
    shells: { count: 1, jobs: [{ taskId: 'order-j', command: 'npm test', startedAt: Date.now() - 10_000 }] },
  });
  const kinds = [...document.querySelectorAll('.composer-island-pill [data-item]')].flatMap((item) => {
    if (item.matches('.composer-separator')) return ['divider'];
    const drawn = item.querySelector(':scope > :not([hidden])');
    if (!drawn) return [];
    for (const [kind, selector] of [
      ['agents', '.composer-island-seg-agents'],
      ['shells', '.composer-island-seg-shell'],
      ['branch', '.composer-island-seg-branch'],
      ['files', '.turn-review-segment'],
      ['git', '.composer-island-git'],
    ]) {
      if (drawn.matches(selector)) return [kind];
    }
    return [drawn.className];
  });
  assert.deepEqual(kinds, ['agents', 'shells', 'divider', 'branch', 'files', 'git']);
});

test('the git action shows with files or commits ahead, and never outside a repository', async (t) => {
  await t.test('files', async (t) => {
    const { document } = await gitDock(t, { cwd: 'C:/git-vis-files', files: ['a.ts'] });
    assert.ok(gitMain(document));
    assert.equal(gitMain(document).textContent, translate('Git'));
    // One island segment: a single button, no separate menu chevron.
    const segment = document.querySelector('.composer-island-git');
    assert.ok(segment.classList.contains('composer-island-seg'));
    assert.deepEqual(
      [...segment.children].map((node) => node.className),
      ['composer-island-git-main']
    );
    assert.equal(segment.querySelector('svg.lucide-chevron-down'), null);
  });
  await t.test('ahead only', async (t) => {
    const { document } = await gitDock(t, { cwd: 'C:/git-vis-ahead', ahead: 2 });
    assert.ok(gitMain(document));
  });
  await t.test('nothing to commit or push', async (t) => {
    const { document } = await gitDock(t, { cwd: 'C:/git-vis-clean' });
    assert.ok(document.querySelector('.composer-island-seg-branch'));
    assert.equal(document.querySelector('.composer-island-git'), null);
  });
  await t.test('not a repository', async (t) => {
    const { document } = await gitDock(t, { cwd: 'C:/git-vis-none', files: ['a.ts'], repository: false });
    assert.equal(document.querySelector('.composer-island-git'), null);
  });
});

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

test('the worktree menu prefetches Changes on open and on pressing or focusing View changes', async (t) => {
  const { createRoot } = await import('react-dom/client');
  const { useSessionChanges, setSessionChangesSource } = await import('./session-changes-store.ts');
  const { root, document, window } = mount(t);
  setSessionChangesSource('uncommitted');
  // A workspace no other test read, so no earlier answer is held for it.
  const cwd = '/data/worktrees/prefetch-wt';
  let batches = 0;
  let onBatch = null;
  // Resolves once the mock has been asked `count` times.
  const asked = (count) =>
    batches >= count
      ? Promise.resolve()
      : new Promise((resolve) => {
          onBatch = () => {
            if (batches < count) return;
            onBatch = null;
            resolve();
          };
        });
  // Opening and pressing fail; focusing succeeds: three signals, three reads.
  window.mixdogDesktop.gitReview = async () => ({
    repository: true,
    root: cwd,
    base: 'HEAD',
    files: [{ path: 'a.ts', status: 'M', additions: 1, deletions: 1, untracked: false }],
  });
  window.mixdogDesktop.gitReviewDiffs = async (_cwd, requested) => {
    batches += 1;
    onBatch?.();
    if (batches <= 2) throw new Error('read failed');
    return { patches: requested.map(({ path }) => ({ path, patch: `@@ -1 +1 @@\n-a\n+b\n` })), omitted: [] };
  };
  window.mixdogDesktop.invokeCapability = async (request) => {
    if (request.capability === 'getBranchMenu') return { value: worktreeMenu() };
    return { value: null };
  };
  // Something already reads this session's changes (the files chip), naming its workspace.
  function Reader() {
    useSessionChanges({ cwd, sessionId: 'island-session', active: true });
    return null;
  }
  const host = document.createElement('div');
  document.body.append(host);
  const readerRoot = createRoot(host);
  t.after(() => act(async () => readerRoot.unmount()));
  await act(async () => readerRoot.render(React.createElement(Reader)));
  await act(async () =>
    root.render(
      React.createElement(
        ComposerDock,
        dockProps({ workspace: worktreeWorkspace(), reviewSessionId: 'island-session', onOpenSessionDiff: () => {} })
      )
    )
  );
  const flush = (count) => act(async () => asked(count));
  assert.equal(batches, 0, 'nothing is read before the user signals intent');
  await act(async () => document.querySelector('.composer-island-seg-worktree').click());
  await flush(1);
  assert.equal(batches, 1, 'opening the menu starts the load');
  const viewChanges = () => document.querySelector('[data-action-id="view-changes"]');
  await act(async () => viewChanges().dispatchEvent(new window.Event('pointerdown', { bubbles: true })));
  await flush(2);
  assert.equal(batches, 2, 'pressing View changes asks again');
  // The first action already holds focus from the open: leave and return.
  await act(async () => viewChanges().blur());
  await act(async () => viewChanges().focus());
  await flush(3);
  assert.equal(batches, 3, 'focusing View changes asks again');
  window.localStorage.removeItem('mixdog.session-changes-source.v1');
});

function petSwitchPage(t) {
  return realPage(
    t,
    PET_SWITCH_PAGE,
    readFileSync(new URL('./styles.css', import.meta.url), 'utf8') +
      resolvedImports(new URL('./desktop.css', import.meta.url))
  );
}

/** In the page: resolves once the island shows its session's segments (the reads landed), its fit is applied, none of
 *  it animates, and a frame passes with no new pet report (the publisher reports at most once a frame). */
function defineIslandSettled(page) {
  return page.evaluate(() => {
    window.__islandSettled = async () => {
      const segments = ['.composer-island-seg-branch', '.composer-island-seg-agents', '.turn-review-segment'];
      for (let quiet = false; !quiet; ) {
        const island = document.querySelector('.composer-island');
        const ready =
          island?.hasAttribute('data-fit') &&
          segments.every((selector) => island.querySelector(selector)) &&
          !document
            .getAnimations()
            .some((a) => a.playState === 'running' && Number.isFinite(a.effect?.getComputedTiming().endTime));
        const sent = window.__sent.length;
        await window.__frame();
        quiet = ready && window.__sent.length === sent;
      }
    };
  });
}

function resolvedImports(url) {
  return readFileSync(url, 'utf8').replace(/@import "(.+?)";/g, (_, spec) =>
    spec.endsWith('.css') ? resolvedImports(new URL(spec, url)) : ''
  );
}

for (const width of [1100, 560, 480]) {
  test(`a session switch publishes the pinned pet only the island's fitted span (${width}px)`, async (t) => {
    const page = await petSwitchPage(t);
    await page.setViewport({ width, height: 800 });
    await defineIslandSettled(page);
    const { sent } = await page.evaluate(async () => {
      window.__render('sw-a');
      await window.__islandSettled();
      const before = window.__sent.length;
      window.__render('sw-b');
      for (let i = 0; i < 40; i += 1) await window.__frame();
      return { sent: window.__sent.slice(before).map((entry) => entry.value) };
    });
    assert.ok(sent.length > 0, 'the new session’s island is published');
    const settled = sent.at(-1);
    assert.ok(settled.islandSpan.right - settled.islandSpan.left <= settled.width, 'the island fits inside the card');
    assert.deepEqual(
      sent.map((composer) => composer.islandSpan),
      sent.map(() => settled.islandSpan),
      'no pre-fit span is published on the way'
    );
  });
}

for (const width of [440, 480]) {
  test(`an island switched to for the first time keeps no room for its files, and settles as the island it replaced (${width}px)`, async (t) => {
    const page = await petSwitchPage(t);
    await page.setViewport({ width, height: 800 });
    await defineIslandSettled(page);
    const result = await page.evaluate(async () => {
      const state = () => {
        const island = document.querySelector('.composer-island');
        const box = (selector) => {
          const node = island.querySelector(selector);
          const rect = node?.getBoundingClientRect();
          return rect ? [Math.round(rect.left), Math.round(rect.width)] : null;
        };
        return {
          gaveWay: island.getAttribute('data-fit') !== '',
          width: Math.round(island.getBoundingClientRect().width),
          branch: box('.composer-island-seg-branch'),
          agents: box('.composer-island-seg-agents'),
          blank: [...island.querySelectorAll('[data-island-pending]')].filter((node) => node.getClientRects().length)
            .length,
        };
      };
      window.__render('sw-a');
      await window.__islandSettled();
      const before = state();
      window.__render('sw-c');
      // The commit itself, before any frame or observer delivery.
      const committed = state();
      for (let i = 0; i < 30; i += 1) await window.__frame();
      return { before, committed, settled: state() };
    });
    assert.equal(result.before.gaveWay, true, 'the width takes labels off the island');
    assert.equal(result.committed.blank, 0, 'the first committed state');
    assert.deepEqual(result.settled, result.before);
  });
}

function fitStabilityPage(t) {
  return realPage(t, FIT_STABILITY_PAGE);
}

test('the fit holds its form near the threshold: updates never flip it, and it expands once with real room', async (t) => {
  const page = await fitStabilityPage(t);
  await page.setViewport({ width: 1200, height: 800 });
  await page.evaluate(async () => {
    window.__render(9);
    await window.__frame();
    await window.__frame();
  });
  const needed = await page.evaluate(() => window.__needed());
  const frames = (count = 3) =>
    page.evaluate(async (n) => {
      for (let i = 0; i < n; i += 1) await window.__frame();
    }, count);
  await page.evaluate(() => window.__watch());
  const resizeTo = async (width) => {
    await page.setViewport({ width, height: 800 });
    await frames();
  };
  await resizeTo(needed + 10);
  assert.equal(await page.evaluate(() => window.__compact()), false, 'the full labels fit');
  await resizeTo(needed - 10);
  assert.equal(await page.evaluate(() => window.__compact()), true, 'they overflow: the words give way');
  // Just wide enough for the full labels again, but without room to spare.
  await resizeTo(needed + 10);
  assert.equal(await page.evaluate(() => window.__compact()), true, 'no clear room: they stay off');
  const toggles = await page.evaluate(() => window.__toggles);
  // Updates at the threshold, a digit wider and back, and re-renders of the same content.
  for (const count of [10, 9, 10, 10, 9, 9, 10]) {
    await page.evaluate((n) => window.__render(n), count);
    await frames(2);
  }
  assert.equal(await page.evaluate(() => window.__compact()), true);
  assert.equal(await page.evaluate(() => window.__toggles), toggles, 'no update changed the fit state');
  await resizeTo(needed + 60);
  assert.equal(await page.evaluate(() => window.__compact()), false, 'clear room expands it');
  assert.equal(await page.evaluate(() => window.__toggles), toggles + 1, 'once');
});

/** Every segment the pill carries (a Goal with its elapsed time, agents,
 *  shells, a worktree branch, files with line counts, the git action) on one
 *  page the cases below share; reduced motion, so nothing glides. */
let fullPill;
/** `dock`: the island inside a composer region and its pane, as the app
 *  mounts it (the pill and gap heights, the panel's room); it closes with `t` so
 *  no second persistent tab backgrounds the shared page. `phone`: marked as
 *  one, where the pill gives way label by label and then wraps. */
function fullPillPage(t, { dock = false, phone = false } = {}) {
  const create = async () => {
    const page = await realPage(
      // The shared page closes with the shared browser; a dock page closes with its test.
      dock ? t : { after() {} },
      FULL_PILL_PAGE,
      readFileSync(new URL('./desktop/22-markdown.css', import.meta.url), 'utf8') +
        readFileSync(new URL('./session-rail.css', import.meta.url), 'utf8')
    );
    await page.emulateMediaFeatures([{ name: 'prefers-reduced-motion', value: 'reduce' }]);
    await page.setViewport({ width: 1200, height: 800 });
    if (dock) {
      await page.evaluate(() => {
        document.body.classList.add('conversation');
        document.getElementById('root').classList.add('composer-region');
      });
    }
    return page;
  };
  const mark = async (page) => {
    await page.evaluate((on) => document.documentElement.toggleAttribute('data-mixdog-mobile-tabs', on), phone);
    return page;
  };
  if (dock) return create().then(mark);
  // A background tab runs no frames or resize deliveries.
  fullPill ??= create();
  return fullPill.then(async (page) => {
    t.after(async () => {
      // An error the page is about to throw arrives before the answer.
      await page.evaluate(() => new Promise((resolve) => setTimeout(resolve)));
      assertNoneLeftOut(page);
    });
    await page.bringToFront();
    return mark(page);
  });
}

test('a case on the shared page fails when the page reaches a library left out of it', async () => {
  const hooks = [];
  const page = await fullPillPage({ after: (hook) => hooks.push(hook) });
  await page.evaluate((message) => {
    setTimeout(() => {
      throw new Error(message);
    });
  }, `echarts ${LEFT_OUT}`);
  assert.equal(hooks.length, 1);
  await assert.rejects(hooks[0], new RegExp(`echarts ${LEFT_OUT}`));
  await hooks[0]();
});

/** The pill's labels, least needed first. */
const PILL_LABELS = [
  ['Git', '.composer-island-git-main > span'],
  ['files word', '.turn-review-segment .composer-island-seg-word'],
  ['line counts', '.turn-review-segment .diff-stats'],
  ['shell word', '.composer-island-seg-shell .composer-island-seg-word'],
  ['agents word', '.composer-island-seg-agents .composer-island-seg-word'],
  ['Goal time', '.session-goal-trigger-time'],
  ['branch prefix', '.composer-island-seg-branch .composer-island-seg-prefix'],
  ['branch name', '.composer-island-seg-branch .composer-island-seg-text'],
];

test('the pill gives way one label at a time, least needed first, and takes them back in reverse', async (t) => {
  const page = await fullPillPage(t, { phone: true });
  const sweep = await page.evaluate(async (labels) => {
    window.__render();
    const figures = [
      '.session-goal-ring',
      '.session-goal-progress',
      ...['.composer-island-seg-agents', '.composer-island-seg-shell', '.turn-review-segment'].map(
        (segment) => `${segment} :is(.composer-island-seg-word, .composer-island-seg-num)`
      ),
      '.composer-island-seg-agents .composer-island-mark-slot',
      '.composer-island-seg-shell .composer-island-mark-slot',
    ];
    const island = document.querySelector('.composer-island');
    const pill = island.querySelector('.composer-island-pill');
    const name = island.querySelector('.composer-island-seg-branch .composer-island-seg-text');
    const shown = (selector) => [...island.querySelectorAll(selector)].some((node) => node.getClientRects().length > 0);
    const widths = [];
    for (let width = 1160; width >= 200; width -= 10) widths.push(width);
    const samples = [];
    for (const width of [...widths, ...widths.slice(0, -1).reverse()]) {
      await window.__room(width);
      samples.push({
        room: island.parentElement.clientWidth,
        form: island.getAttribute('data-fit'),
        pill: pill.getBoundingClientRect().width,
        overflow: pill.scrollWidth > pill.clientWidth || island.getBoundingClientRect().width > width,
        labels: labels.filter(([, selector]) => shown(selector)).map(([name]) => name),
        figures: figures.every(shown),
        nameCut: name.scrollWidth > name.clientWidth,
      });
    }
    return { down: samples.slice(0, widths.length), up: samples.slice(widths.length - 1) };
  }, PILL_LABELS);
  const names = PILL_LABELS.map(([name]) => name);
  // Each change of form, with the labels it took off or brought back.
  const changes = (samples) =>
    samples.slice(1).flatMap((sample, index) => {
      const before = samples[index];
      if (sample.form === before.form) return [];
      return [
        {
          from: before,
          to: sample,
          off: before.labels.filter((name) => !sample.labels.includes(name)),
          on: sample.labels.filter((name) => !before.labels.includes(name)),
        },
      ];
    });
  const down = changes(sweep.down);
  assert.deepEqual(sweep.down[0].labels, names, 'every label shows with room');
  // One label per step in the order given, then the segments' spacing tightens.
  assert.deepEqual(
    down.map((change) => change.off),
    [...names.map((name) => [name]), []],
    JSON.stringify(down.map((change) => [change.to.room, change.off]))
  );
  assert.ok(down.every((change) => change.on.length === 0));
  assert.ok(down.at(-1).to.pill < down.at(-1).from.pill, 'the last step narrows the pill');
  // The fullest form at each width: the form one step fuller is wider than the
  // room wherever it gave way (its width read where it rested unsqueezed).
  const natural = new Map();
  for (const sample of sweep.down) if (sample.pill < sample.room - 0.5) natural.set(sample.form, sample.pill);
  for (const change of down.slice(0, names.indexOf('branch prefix') + 1)) {
    const fuller = natural.get(change.from.form);
    for (const sample of sweep.down.filter((each) => each.form === change.to.form)) {
      assert.ok(fuller > sample.room, `the fuller form (${fuller}px) fits ${sample.room}px`);
    }
  }
  const up = changes(sweep.up);
  assert.deepEqual(
    up.map((change) => change.on),
    [[], ...names.map((name) => [name]).reverse()],
    JSON.stringify(up.map((change) => [change.to.room, change.on]))
  );
  assert.ok(up.every((change) => change.off.length === 0));
  for (const sample of [...sweep.down, ...sweep.up]) {
    assert.ok(sample.figures, `a count or mark gave way at ${sample.room}px`);
    // Only the capped name squeezes toward its glyph: the full name is never cut.
    if (sample.labels.includes('branch prefix')) assert.equal(sample.nameCut, false, `name cut at ${sample.room}px`);
    assert.equal(sample.overflow, false, `overflows at ${sample.room}px`);
  }
});

test('a quota resume gives way to its time, then its clock, and no segment is cut off at any width', async (t) => {
  const page = await fullPillPage(t, { phone: true });
  const scenes = await page.evaluate(async () => {
    const widths = [];
    for (let width = 1160; width >= 120; width -= 10) widths.push(width);
    const sweep = async (options) => {
      window.__render(options);
      const island = document.querySelector('.composer-island');
      const pill = island.querySelector('.composer-island-pill');
      const resume = pill.querySelector('.composer-island-seg-warning');
      const shown = (node) => Boolean(node) && node.getClientRects().length > 0;
      const parts = ['.composer-island-seg-text', '.composer-island-seg-time', '.composer-island-seg-sub'];
      const samples = [];
      for (const width of [...widths, ...widths.slice(0, -1).reverse()]) {
        await window.__room(width);
        const room = island.parentElement.getBoundingClientRect();
        const box = island.getBoundingClientRect();
        const outside = (rect) =>
          rect.left < box.left - 0.5 ||
          rect.right > box.right + 0.5 ||
          rect.top < box.top - 0.5 ||
          rect.bottom > box.bottom + 0.5;
        samples.push({
          room: Math.round(room.width),
          form: island.getAttribute('data-fit'),
          overflow: pill.scrollWidth > pill.clientWidth || box.left < room.left - 0.5 || box.right > room.right + 0.5,
          cut: [...pill.querySelectorAll(':scope > :is(.composer-island-seg, .session-goal-island), svg')]
            .filter(shown)
            .some((node) => outside(node.getBoundingClientRect())),
          clock: shown(resume.querySelector('svg')),
          resume: parts.filter((selector) => shown(resume.querySelector(selector))),
          text: resume.querySelector('.composer-island-seg-text').textContent,
          time: resume.querySelector('.composer-island-seg-time')?.textContent ?? '',
        });
      }
      return samples;
    };
    return {
      // The reported pane: the resume beside a Goal and the branch, nothing else.
      reported: await sweep({ resume: true, session: 'quota-stopped', parts: ['goal', 'branch'] }),
      every: await sweep({ resume: true }),
    };
  });
  for (const [scene, samples] of Object.entries(scenes)) {
    for (const sample of samples) {
      assert.equal(
        sample.overflow || sample.cut,
        false,
        `${scene}: cut off at ${sample.room}px: ${JSON.stringify(sample)}`
      );
      assert.ok(sample.clock, `${scene}: the resume's clock gave way at ${sample.room}px`);
    }
  }
  const forms = scenes.reported
    .map((sample) => sample.resume.join(' '))
    .filter((form, index, all) => form !== all[index - 1]);
  const sentence = '.composer-island-seg-text .composer-island-seg-sub';
  const time = '.composer-island-seg-time';
  assert.deepEqual(forms, [sentence, time, '', time, sentence], 'the sentence, the time alone, the clock, and back');
  const timed = scenes.reported.find((sample) => sample.resume.join(' ') === time);
  assert.ok(timed.time !== '' && timed.text.includes(timed.time), JSON.stringify(timed));
});

/** The full pill with a resume, wrapped onto more than one line. */
const WRAPPED_ROOM = 260;

test('a pill that first reaches its last step in one move leaves measuring and wraps inside its room', async (t) => {
  const page = await fullPillPage(t, { phone: true });
  const read = await page.evaluate(async (room) => {
    // A model name no earlier case read, so no width of its forms is remembered.
    window.__render({ resume: 'First-Wrap-Model' });
    await window.__room(1160);
    await window.__room(room);
    const island = document.querySelector('.composer-island');
    const pill = island.querySelector('.composer-island-pill');
    return {
      measuring: island.getAttribute('data-measuring'),
      tight: island.getAttribute('data-fit').split(' ').includes('tight'),
      overflow: pill.scrollWidth > pill.clientWidth,
      height: pill.getBoundingClientRect().height,
      line: Number.parseFloat(getComputedStyle(pill).minHeight),
    };
  }, WRAPPED_ROOM);
  assert.equal(read.measuring, null, JSON.stringify(read));
  assert.ok(read.tight, JSON.stringify(read));
  assert.equal(read.overflow, false, JSON.stringify(read));
  assert.ok(read.height > read.line + 10, `the pill did not wrap: ${JSON.stringify(read)}`);
});

test("a wrapped pill's later lines open without a separator, and no group divider stands at a line's end", async (t) => {
  const page = await fullPillPage(t, { phone: true });
  const lines = await page.evaluate(async (room) => {
    window.__render({ resume: true });
    await window.__room(1160);
    await window.__room(room);
    const pill = document.querySelector('.composer-island-pill');
    const shown = [...pill.children].filter((child) => child.getClientRects().length > 0);
    const rows = [];
    for (const child of shown) {
      const rect = child.getBoundingClientRect();
      const row = rows.find((each) => rect.top < each.bottom - 0.5 && rect.bottom > each.top + 0.5);
      const item = {
        name: child.className,
        separator: getComputedStyle(child, '::before').content !== 'none',
        margin: Number.parseFloat(getComputedStyle(child).marginInlineStart) || 0,
      };
      if (row) row.items.push(item);
      else rows.push({ top: rect.top, bottom: rect.bottom, items: [item] });
    }
    return rows.map((row) => row.items);
  }, WRAPPED_ROOM);
  assert.ok(lines.length > 1, `one line only: ${JSON.stringify(lines)}`);
  assert.ok(
    lines.flat().every((item) => !item.name.includes('composer-island-divider')),
    JSON.stringify(lines)
  );
  for (const line of lines) {
    assert.deepEqual(
      [line[0].separator, line[0].margin],
      [false, 0],
      `a line opens with a gap: ${JSON.stringify(line)}`
    );
    for (const item of line.slice(1)) {
      const expectsGroupBoundary = item.name.includes('composer-island-seg-branch');
      assert.equal(
        item.separator,
        expectsGroupBoundary,
        `only the work/repository boundary carries a separator: ${JSON.stringify(line)}`
      );
    }
  }
});

test('a panel opened from a wrapped pill rises from its resting floor and keeps the slot height', async (t) => {
  const page = await fullPillPage(t, { dock: true, phone: true });
  const read = await page.evaluate(async (room) => {
    window.__render({ resume: true });
    await window.__room(1160);
    await window.__room(room);
    await window.__frame();
    const slot = document.querySelector('.composer-island-slot');
    const island = document.querySelector('.composer-island');
    const rest = {
      slot: slot.getBoundingClientRect().height,
      bottom: island.getBoundingClientRect().bottom,
      pill: island.querySelector('.composer-island-pill').getBoundingClientRect().height,
    };
    document.querySelector('.composer-island-seg-shell').click();
    await window.__frame();
    await window.__frame();
    const open = {
      mode: island.getAttribute('data-mode'),
      slot: slot.getBoundingClientRect().height,
      bottom: island.getBoundingClientRect().bottom,
    };
    document.querySelector('.composer-island-close').click();
    await window.__frame();
    return { rest, open };
  }, WRAPPED_ROOM);
  assert.equal(read.open.mode, 'panel');
  assert.ok(read.rest.pill > 40, `the pill did not wrap: ${JSON.stringify(read)}`);
  assert.ok(Math.abs(read.open.slot - read.rest.slot) < 0.5, `the slot moved: ${JSON.stringify(read)}`);
  assert.ok(Math.abs(read.open.bottom - read.rest.bottom) < 0.5, `the panel left the floor: ${JSON.stringify(read)}`);
});

test('a shortened resume keeps the whole sentence and the time left in its accessible name', async (t) => {
  const page = await fullPillPage(t, { phone: true });
  const shown = await page.evaluate(async (room) => {
    window.__render({ resume: true });
    await window.__room(1160);
    await window.__room(room);
    const resume = document.querySelector('.composer-island-seg-resume');
    return {
      text: resume.querySelector('.composer-island-seg-text').textContent,
      remaining: resume.querySelector('.composer-island-seg-sub').textContent,
      sentence: resume.querySelector('.composer-island-seg-text').getClientRects().length > 0,
    };
  }, WRAPPED_ROOM);
  assert.equal(shown.sentence, false, 'the sentence gave way at this width');
  const button = await page.$('.composer-island-seg-resume');
  let node;
  try {
    node = await page.accessibility.snapshot({ root: button });
  } finally {
    await button.dispose();
  }
  assert.ok(shown.remaining !== '', JSON.stringify(shown));
  assert.equal(node.name, `${shown.text}, ${shown.remaining}`);
});

test('a pill that wraps lays out its segments on multiple lines without glide animations', async (t) => {
  const page = await fullPillPage(t, { phone: true });
  await page.evaluate(async () => {
    window.__render({ resume: true });
    await window.__room(1160);
    await window.__frame();
  });
  await page.emulateMediaFeatures([{ name: 'prefers-reduced-motion', value: 'no-preference' }]);
  try {
    const read = await page.evaluate(async (room) => {
      const island = document.querySelector('.composer-island');
      const segments = [...island.querySelector('.composer-island-pill').children].filter(
        (child) => child.getClientRects().length > 0
      );
      const before = new Map(segments.map((segment) => [segment, segment.getBoundingClientRect().top]));
      await window.__room(room);
      const glides = island
        .getAnimations({ subtree: true })
        .filter((animation) => animation.id === 'island-glide').length;
      const dropped = segments
        .filter((segment) => segment.isConnected && segment.getClientRects().length > 0)
        .map((segment) => before.get(segment) - segment.getBoundingClientRect().top)
        .filter((dy) => Math.abs(dy) > 1);
      return { dropped, glides };
    }, WRAPPED_ROOM);
    assert.ok(read.dropped.length > 0, `nothing moved to another line: ${JSON.stringify(read)}`);
    assert.equal(read.glides, 0, `no glide animation should run: ${JSON.stringify(read)}`);
  } finally {
    await page.emulateMediaFeatures([{ name: 'prefers-reduced-motion', value: 'reduce' }]);
  }
});

test('resizing a tight pill across a line-wrap boundary refreshes glide positions without jumping on the next text tick', async (t) => {
  const page = await fullPillPage(t, { phone: true });
  const pair = await page.evaluate(async () => {
    window.__render({ resume: true });
    const island = document.querySelector('.composer-island');
    const pill = island.querySelector('.composer-island-pill');
    const lineCount = () => {
      const tops = [];
      for (const child of pill.children) {
        if (child.getClientRects().length === 0) continue;
        const rect = child.getBoundingClientRect();
        if (!tops.some((each) => rect.top < each.bottom - 0.5 && rect.bottom > each.top + 0.5)) {
          tops.push({ top: rect.top, bottom: rect.bottom });
        }
      }
      return tops.length;
    };
    let prev = null;
    for (let width = 460; width >= 140; width -= 20) {
      await window.__room(width);
      const fit = island.getAttribute('data-fit') ?? '';
      const lines = lineCount();
      if (prev && prev.fit === fit && fit.split(' ').includes('tight') && lines > prev.lines) {
        return { from: prev.width, to: width, fit, linesBefore: prev.lines, linesAfter: lines };
      }
      prev = { width, fit, lines };
    }
    return null;
  });
  assert.ok(pair, 'expected two widths sharing data-fit~="tight" across a wrap boundary');
  await page.evaluate(async (width) => {
    await window.__room(width);
    await window.__frame();
  }, pair.from);
  await page.emulateMediaFeatures([{ name: 'prefers-reduced-motion', value: 'no-preference' }]);
  try {
    const read = await page.evaluate(async (toWidth) => {
      const island = document.querySelector('.composer-island');
      const fitBefore = island.getAttribute('data-fit');
      const activeGlides = () =>
        island
          .getAnimations({ subtree: true })
          .filter((animation) => animation.id === 'island-glide')
          .map((animation) => ({
            pseudo: animation.effect?.pseudoElement ?? null,
            from: animation.effect?.getKeyframes?.()[0] ?? null,
          }));
      await window.__room(toWidth);
      const fitAfter = island.getAttribute('data-fit');
      const resizeGlides = activeGlides();
      const sub = island.querySelector('.composer-island-seg-resume .composer-island-seg-sub');
      const original = sub.textContent;
      sub.firstChild.data = original === '4h 53m' ? '4h 52m' : '4h 53m';
      await Promise.resolve();
      await Promise.resolve();
      const tickGlides = activeGlides();
      sub.firstChild.data = original;
      return { fitBefore, fitAfter, resizeGlides, tickGlides };
    }, pair.to);
    assert.equal(read.fitAfter, read.fitBefore, `data-fit changed unexpectedly: ${JSON.stringify(read)}`);
    assert.deepEqual(read.resizeGlides, [], `spurious glides fired on tight resize: ${JSON.stringify(read)}`);
    for (const glide of read.tickGlides) {
      if (glide.pseudo === '::before') {
        assert.ok(
          Math.abs(Number.parseFloat(glide.from?.top ?? '0')) <= 0.5 &&
            Math.abs(Number.parseFloat(glide.from?.bottom ?? '0')) <= 0.5,
          `stale frame vertical jump on text tick: ${JSON.stringify(read)}`
        );
      } else if (glide.from?.transform) {
        const y = Number(/translate\([^,]+,\s*(-?[\d.]+)px\)/.exec(glide.from.transform)?.[1] ?? 0);
        assert.ok(Math.abs(y) <= 0.5, `stale segment vertical jump on text tick: ${JSON.stringify(read)}`);
      }
    }
  } finally {
    await page.emulateMediaFeatures([{ name: 'prefers-reduced-motion', value: 'reduce' }]);
  }
});

test('an opened panel is as wide as the pill at rest, between its floor and the approval card, and holds while open', async (t) => {
  const page = await fullPillPage(t);
  const open = (room, all, resume = false) =>
    page.evaluate(
      async (width, every, resume) => {
        window.__render({ all: every, resume });
        await window.__room(width);
        // The pill's refitted width lands in the frame's next resize delivery.
        await window.__frame();
        const rest = document.querySelector('.composer-island').getBoundingClientRect().width;
        document.querySelector('.composer-island-seg-shell').click();
        await window.__frame();
        const panel = () => document.querySelector('.composer-island-panel').getBoundingClientRect().width;
        const opened = panel();
        // Rows arrive while it is open.
        window.__shells(3);
        await window.__frame();
        const grown = { width: panel(), rows: document.querySelectorAll('.composer-island-row').length };
        document.querySelector('.composer-island-close').click();
        window.__shells(1);
        await window.__frame();
        return { rest, opened, grown };
      },
      room,
      all,
      resume
    );
  const between = await open(660, true, true);
  assert.ok(between.rest > 440 && between.rest < 680, JSON.stringify(between));
  assert.ok(Math.abs(between.opened - between.rest) < 0.5, `takes the pill's width: ${JSON.stringify(between)}`);
  assert.equal(between.grown.rows, 3);
  assert.equal(between.grown.width, between.opened, 'holds its width as rows arrive');
  const wide = await open(1200, true);
  assert.ok(wide.rest > 680, JSON.stringify(wide));
  assert.equal(wide.opened, 680, 'no wider than the ceiling');
  const narrow = await open(1200, false);
  assert.ok(narrow.rest < 440, JSON.stringify(narrow));
  assert.equal(narrow.opened, 440, "never narrower than every panel's content needs");
  assert.equal(narrow.grown.width, narrow.opened);
  // A phone held sideways or a tablet on the mobile layout.
  await page.evaluate(() => document.documentElement.setAttribute('data-mixdog-mobile-tabs', ''));
  const mobile = await open(1200, true);
  await page.evaluate(() => document.documentElement.removeAttribute('data-mixdog-mobile-tabs'));
  assert.equal(mobile.opened, 560, 'the mobile layout keeps its panel width');
});

function shellPanelPage(t) {
  return realPage(
    t,
    SHELL_PANEL_PAGE,
    readFileSync(new URL('./styles.css', import.meta.url), 'utf8') +
      resolvedImports(new URL('./desktop.css', import.meta.url))
  );
}

for (const [surface, width, phone] of [
  ['desktop', 900, false],
  ['phone', 412, true],
])
  test(`a running shell's Stop stands under the panel head's close mark, inside the panel's inset (${surface})`, async (t) => {
    const page = await shellPanelPage(t);
    await page.setViewport({ width, height: 800 });
    if (phone) await page.evaluate(() => document.documentElement.setAttribute('data-mixdog-mobile-tabs', ''));
    const read = await page.evaluate(async () => {
      window.__render();
      for (let i = 0; i < 4; i += 1) await window.__frame();
      document.querySelector('.composer-island-seg-shell').click();
      for (let i = 0; i < 4; i += 1) await window.__frame();
      const panel = document.querySelector('.composer-island-panel');
      const box = (node) => node.getBoundingClientRect();
      const center = (rect) => (rect.left + rect.right) / 2;
      const close = box(panel.querySelector('.composer-island-close svg'));
      const button = panel.querySelector('.composer-island-row-dismiss[data-icon="stop"]');
      const stop = box(button.querySelector('svg'));
      return {
        off: center(stop) - center(close),
        stopRight: stop.right,
        contentEdge: box(panel).right - parseFloat(getComputedStyle(panel).getPropertyValue('--island-panel-inset')),
        tap: [box(button).width, box(button).height],
      };
    });
    assert.ok(
      Math.abs(read.off) <= 0.5,
      `the Stop mark stands ${read.off.toFixed(1)}px off the close mark: ${JSON.stringify(read)}`
    );
    assert.ok(
      read.stopRight <= read.contentEdge + 0.5,
      `the Stop mark reaches past the panel's inset: ${JSON.stringify(read)}`
    );
    if (phone) assert.ok(read.tap[0] >= 28 && read.tap[1] >= 40, `the Stop tap box shrank: ${read.tap}`);
  });

test('smaller text with the same content brings back the labels the room now holds', async (t) => {
  const page = await fullPillPage(t);
  const shown = await page.evaluate(async (labels) => {
    window.__render();
    await window.__room(1160);
    await window.__frame();
    // Room for the full pill and the margin a form needs to come back.
    const full = document.querySelector('.composer-island-pill').getBoundingClientRect().width;
    await window.__room(Math.ceil(full) + 30);
    const read = () =>
      labels.filter(([, selector]) =>
        [...document.querySelectorAll(selector)].some((node) => node.getClientRects().length > 0)
      ).length;
    const settle = async () => {
      await window.__frame();
      await window.__frame();
    };
    document.documentElement.style.fontSize = '20px';
    await settle();
    const large = read();
    document.documentElement.style.fontSize = '';
    await settle();
    return { large, small: read() };
  }, PILL_LABELS);
  assert.ok(shown.large < PILL_LABELS.length, `the larger text gives way: ${JSON.stringify(shown)}`);
  assert.equal(shown.small, PILL_LABELS.length, 'every label is back at the smaller size');
});

test("the approval card keeps its width whatever the pill's, and the session panel's branch popup its host's", async (t) => {
  const page = await fullPillPage(t);
  const widths = await page.evaluate(async () => {
    window.__render({ all: false });
    await window.__room(1200);
    window.__render({ all: false, approval: true });
    await window.__frame();
    const card = document.querySelector('.composer-island-approval').getBoundingClientRect().width;
    window.__render();
    const host = document.body.appendChild(document.createElement('div'));
    host.className = 'branch-tab-host';
    host.style.width = '300px';
    host.innerHTML = '<section class="composer-island-panel"></section>';
    const popup = host.firstElementChild.getBoundingClientRect().width;
    host.remove();
    return { card, popup };
  });
  assert.deepEqual(widths, { card: 560, popup: 300 });
});

test('wrapped tight mode keeps group hairline past an intervening undecided segment and recomputes --island-rest-pill-height on panel resize', async (t) => {
  const page = await fullPillPage(t, { phone: true });
  const result = await page.evaluate(async () => {
    window.__render({ all: true, resume: true });
    // Narrow enough to force tight wrapped multi-line pill.
    await window.__room(220);
    await window.__frame();
    const stage = document.querySelector('.composer-island-stage');
    const island = document.querySelector('.composer-island');
    const pill = island.querySelector('.composer-island-pill');
    const divider = pill.querySelector('.composer-island-divider');
    // An undecided segment's marker right after the divider, before the first git-group segment.
    const marker = document.createElement('span');
    marker.hidden = true;
    marker.setAttribute('data-island-pending', 'branch');
    divider.after(marker);
    const segAfterMarker = marker.nextElementSibling;
    const hadLineStart = segAfterMarker?.hasAttribute('data-line-start') ?? false;
    segAfterMarker?.removeAttribute('data-line-start');
    const beforeContent = segAfterMarker ? getComputedStyle(segAfterMarker, '::before').content : '';
    if (hadLineStart) segAfterMarker?.setAttribute('data-line-start', '');
    marker.remove();

    // Post-refit --island-rest-pill-height matches the wrapped pill height immediately (no 1-frame lag).
    const wrappedPillHeight = pill.getBoundingClientRect().height;
    const wrappedRestHeight = Number.parseFloat(stage.style.getPropertyValue('--island-rest-pill-height'));

    // Open an own panel (shells) while wrapped, then widen the pane to a single-line width while panel stays open.
    island.querySelector('.composer-island-seg-shell').click();
    await window.__frame();
    const modeWhileOpen = island.getAttribute('data-mode');
    await window.__room(900);
    await window.__frame();
    const widenedRestHeight = Number.parseFloat(stage.style.getPropertyValue('--island-rest-pill-height'));
    // Narrow back while the panel stays open to confirm wrapped height recomputes in both directions.
    await window.__room(220);
    await window.__frame();
    const renarrowedRestHeight = Number.parseFloat(stage.style.getPropertyValue('--island-rest-pill-height'));
    island.querySelector('.composer-island-close')?.click();
    await window.__frame();
    return {
      tight: (island.getAttribute('data-fit') ?? '').split(' ').includes('tight'),
      beforeContent,
      wrappedPillHeight,
      wrappedRestHeight,
      modeWhileOpen,
      widenedRestHeight,
      renarrowedRestHeight,
    };
  });
  assert.equal(result.beforeContent, '""', `expected hairline ::before past the marker: ${JSON.stringify(result)}`);
  assert.ok(
    Math.abs(result.wrappedRestHeight - result.wrappedPillHeight) < 1,
    `expected post-refit rest height to match wrapped pill: ${JSON.stringify(result)}`
  );
  assert.equal(result.modeWhileOpen, 'panel');
  assert.ok(
    result.widenedRestHeight < result.wrappedRestHeight - 10,
    `expected --island-rest-pill-height to shrink when widened while panel is open: ${JSON.stringify(result)}`
  );
  assert.ok(
    Math.abs(result.renarrowedRestHeight - result.wrappedPillHeight) < 1,
    `expected --island-rest-pill-height to grow back when narrowed while panel is open: ${JSON.stringify(result)}`
  );
});

for (const phone of [false, true]) {
  test(`an undecided files segment takes no room: the pill stands as it does without one at every width (${phone ? 'phone' : 'desktop'})`, async (t) => {
    const page = await fullPillPage(t, { dock: true, phone });
    const sweeps = await page.evaluate(async (phone) => {
      const widths = [];
      for (let width = 1160; width >= 200; width -= 20) widths.push(width);
      const sweep = async () => {
        const island = document.querySelector('.composer-island');
        const pill = island.querySelector('.composer-island-pill');
        const samples = [];
        for (const width of widths) {
          await window.__room(width);
          const box = pill.getBoundingClientRect();
          samples.push({ width, form: island.getAttribute('data-fit'), pill: [box.width, box.height] });
        }
        return samples;
      };
      const session = `undecided-${phone ? 'phone' : 'desktop'}`;
      // The session's files were shown before: their width is not kept for them either.
      window.__render({ key: 'present', session });
      await window.__room(1170);
      window.__render({ key: 'without', session, parts: ['goal', 'branch', 'git'] });
      const without = await sweep();
      await window.__room(1170);
      window.__render({ key: 'pending', session, pendingFiles: true });
      const marked = Boolean(document.querySelector('[data-island-pending="files"]'));
      const pending = await sweep();
      return { marked, without, pending };
    }, phone);
    assert.ok(sweeps.marked, 'the files segment is undecided');
    const differs = sweeps.without.flatMap((without, index) => {
      const pending = sweeps.pending[index];
      const same =
        pending.form === without.form &&
        Math.abs(pending.pill[0] - without.pill[0]) < 0.5 &&
        Math.abs(pending.pill[1] - without.pill[1]) < 0.5;
      return same ? [] : [{ without, pending }];
    });
    assert.deepEqual(differs, [], 'widths where the undecided segment lays the pill out otherwise');
  });
}

test('on a crowded phone the slot keeps the height its session rested at until every segment is decided', async (t) => {
  const page = await fullPillPage(t, { dock: true, phone: true });
  const run = await page.evaluate(async () => {
    const height = () => document.querySelector('.composer-island-slot').getBoundingClientRect().height;
    const settle = async () => {
      for (let i = 0; i < 4; i += 1) await window.__frame();
    };
    const parts = ['goal', 'branch', 'git'];
    // A room that takes one line more with the files than without.
    let whole = 0;
    let without = 0;
    for (let width = 420; width >= 150 && whole < without + 20; width -= 5) {
      window.__render({ key: `w${width}`, session: 'crowded-less', parts });
      await window.__room(width);
      await settle();
      without = height();
      window.__render({ key: `a${width}`, session: 'crowded' });
      await settle();
      whole = height();
    }
    const heights = [];
    window.__render({ key: 'back', session: 'crowded', pendingFiles: true });
    heights.push(height());
    for (let i = 0; i < 6; i += 1) {
      await window.__frame();
      heights.push(height());
    }
    window.__render({ key: 'back', session: 'crowded' });
    await settle();
    heights.push(height());
    window.__render({ key: 'again', session: 'crowded', pendingFiles: true });
    await settle();
    heights.push(height());
    window.__render({ key: 'again', session: 'crowded', parts });
    await settle();
    return { whole, without, heights: [...new Set(heights)], decided: height() };
  });
  assert.ok(run.whole >= run.without + 20, JSON.stringify(run));
  assert.deepEqual(run.heights, [run.whole], 'while the files are undecided, and as they come in');
  assert.equal(run.decided, run.without, 'decided absent, their line goes');
});

test('on a phone a branch folded to its glyph takes its name back as the room allows, though another segment is undecided', async (t) => {
  const page = await fullPillPage(t, { dock: true, phone: true });
  const names = await page.evaluate(async () => {
    const name = () =>
      document.querySelector('.composer-island-seg-branch .composer-island-seg-text').getClientRects().length;
    window.__render({ key: 'pending', session: 'glyph', pendingFiles: true });
    await window.__room(200);
    const folded = name();
    await window.__room(700);
    return { folded, back: name() };
  });
  assert.deepEqual(names, { folded: 0, back: 1 });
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

test('a shell output closed by the pill, by Escape or by a session switch reopens on the list, not the output', async (t) => {
  const { root, document, window } = mount(t);
  window.mixdogDesktop.readShellJobOutput = async () => ({
    found: true,
    running: false,
    status: 'failed',
    exitCode: 1,
    text: 'FAIL\n',
    offset: 0,
    nextOffset: 5,
    truncated: false,
  });
  await publish({
    shellJobs: {
      count: 0,
      jobs: [],
      finished: [
        {
          taskId: 'job_kept',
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
  const renderDock = (sessionId) =>
    act(async () => root.render(React.createElement(ComposerDock, dockProps({ sessionId }))));
  const openShells = () => act(async () => document.querySelector('.composer-island-seg-shell').click());
  const openOutput = async () => {
    await act(async () => document.querySelector('.composer-island-row[data-shell-task-id="job_kept"]').click());
    assert.ok(document.querySelector('.composer-island-output'), 'the output is open');
  };
  const assertList = (how) => {
    assert.equal(document.querySelector('.composer-island-output'), null, `${how}: no output`);
    assert.ok(document.querySelector('.composer-island-row[data-shell-task-id="job_kept"]'), `${how}: the list`);
  };
  const panelClosed = () => document.querySelector('.composer-island-slot').dataset.mode === 'pill';

  await renderDock('island-session');
  await openShells();
  await openOutput();
  await openShells();
  assert.ok(panelClosed(), 'the pill closes the panel');
  await openShells();
  assertList('after the pill');

  await openOutput();
  await act(async () => document.dispatchEvent(new window.KeyboardEvent('keydown', { key: 'Escape', bubbles: true })));
  assert.ok(panelClosed(), 'Escape closes the panel');
  await openShells();
  assertList('after Escape');

  await openOutput();
  await renderDock('other-session');
  await renderDock('island-session');
  assert.ok(panelClosed(), 'a session switch closes the panel');
  await openShells();
  assertList('after a session switch');
});
