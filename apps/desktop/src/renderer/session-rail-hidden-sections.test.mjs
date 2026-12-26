// A section hidden in the session panel stays hidden outside it, on the real PaneConversation: only the pickers, a goal
// not finished yet and a running shell come back to the composer.
import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import { t as tr } from './i18n.ts';
import { installPhonePaneDom } from './test-support/phone-pane-dom.mjs';

const PANE = 'pane-hidden';
const SESSION = 'hidden-sections';
const CWD = 'C:/work/app';
const STARTED = Date.now() - 60_000;

/** Each section's content where the pane shows it without the panel; Info's is the branch, beside the model picker.
 *  Outputs has no place in the conversation: its tabs are the Visualize dock's. */
const OUTSIDE = {
  info: '.composer-island .composer-island-seg-branch',
  context: '.composer-model-aside .session-context-indicator[data-active="true"]',
  goal: '.composer-island .session-goal-island[data-state]',
  todo: '.composer-island .session-goal-trigger .session-goal-progress',
  agents: '.composer-island .composer-island-seg-agents',
  shells: '.composer-island .composer-island-seg-shell',
  changes: '.composer-island .turn-review-segment',
  git: '.composer-island .composer-island-git',
};
const SECTIONS = Object.keys(OUTSIDE);
const BRANCH_CHIP = '.composer-model-line .branch-chip-trigger';
const SHELL = { taskId: 'j1', command: 'npm run dev', startedAt: STARTED };

const workspace = {
  projectPath: CWD,
  repoCommonDir: `${CWD}/.git`,
  cwd: CWD,
  worktreeId: null,
  branch: 'main',
  baseCommit: null,
  mergeTarget: null,
  revision: 1,
  transition: { state: 'idle', txId: null },
};
const agent = {
  tag: 'agent-1',
  agent: 'worker',
  status: 'running',
  stage: 'running',
  startedAt: STARTED,
  turnStartedAt: STARTED,
};

async function mountPane(t) {
  const pane = await installPhonePaneDom(t, { mobile: false });
  const { document } = pane.dom.window;
  globalThis.getComputedStyle = pane.dom.window.getComputedStyle.bind(pane.dom.window);
  t.after(() => delete globalThis.getComputedStyle);
  const folds = await import('./session-rail-folds.ts');
  const { publishSessionRailSlot } = await import('./session-rail-layout.ts');
  const { preloadSessionGoalIsland } = await import('./app-snapshot-views.tsx');
  const { sessionRailModule } = await import('./conversation-pane-composer-dock.tsx');
  await (await import('./markdown-body-loader.ts')).preloadMarkdownBody();
  await preloadSessionGoalIsland();
  await sessionRailModule.load();
  const files = [{ path: 'src/app.ts', status: 'M', additions: 3, deletions: 1, untracked: false }];
  const requests = [];
  pane.dom.window.mixdogDesktop = {
    sections: {
      core: async () => false,
      snapshot: async () => ({
        status: 'ready',
        entries: [
          {
            section: 'agentPool',
            key: null,
            revision: 1,
            value: [
              { ...agent, sessionId: 'sess-1', ownerSessionId: SESSION, parentSessionId: SESSION, createdAt: STARTED },
            ],
          },
        ],
      }),
      subscribe: () => () => {},
    },
    gitStatus: async () => ({ repository: true, root: CWD, branch: 'main', ahead: 0, behind: 0, files }),
    gitReview: async () => ({ repository: true, root: CWD, base: 'HEAD', files }),
    invokeCapability: async (request) => {
      requests.push(request);
      if (request.capability === 'goalControl') return { value: { ok: true } };
      if (request.capability === 'getBranchMenu')
        return { value: { workspace, branches: [], occupancy: [], retainedWorktree: null } };
      return { value: null };
    },
    moveTranscriptWindow: async () => false,
  };
  const railHost = document.createElement('div');
  document.body.append(railHost);
  const panel = (shown) =>
    publishSessionRailSlot(PANE, shown ? { element: railHost, sessionId: SESSION, draftId: '' } : null);
  panel(true);
  pane.defaultSessionLaneStore.setShownSessionIds([SESSION]);
  t.after(() => {
    panel(false);
    pane.defaultSessionLaneStore.setShownSessionIds([]);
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
  let snapshot = {};
  const publish = (change) => {
    snapshot = { ...snapshot, ...change };
    pane.defaultSessionLaneStore.apply({ sessionId: SESSION, frameSource: 'live', snapshot });
  };
  publish({
    sessionId: SESSION,
    provider: 'openai-oauth',
    model: 'test-model',
    busy: false,
    workspace,
    currentProject: CWD,
    items: [{ kind: 'user', id: 'u1', text: 'question', at: STARTED }],
    agentWorkers: [agent],
    agentJobs: [],
    shellJobs: { count: 1, jobs: [SHELL] },
    goal: { id: 'g', objective: 'Ship it', title: 'Ship', status: 'paused' },
    todo: {
      completed: 1,
      total: 2,
      phases: [
        {
          name: 'Work',
          tasks: [
            { content: 'one', status: 'completed' },
            { content: 'two', status: 'pending' },
          ],
        },
      ],
    },
    contextWindow: 200_000,
    displayContextWindow: 200_000,
    stats: {
      currentContextTokens: 20_000,
      currentContextSource: 'last_api_request',
      currentContextUpdatedAt: 1,
      usageReadout: { input: 1_000, cacheRead: 500, cacheWrite: 0, output: 200 },
    },
  });
  await act(async () =>
    pane.root.render(
      React.createElement(pane.PaneConversation, {
        ...pane.props(SESSION),
        activeProjectPath: CWD,
        onOpenSessionDiff() {},
        paneLeafId: PANE,
      })
    )
  );
  await settle();
  return {
    document,
    requests,
    /** The sections with content outside the panel, and the ones the panel shows. */
    outside: () => SECTIONS.filter((id) => document.querySelector(OUTSIDE[id])),
    inPanel: () => SECTIONS.filter((id) => railHost.querySelector(`[data-category="${id}"]`)),
    /** What the line under the composer holds. */
    line: () =>
      Object.entries({
        model: '.model-trigger',
        branch: '.branch-chip-trigger',
        usage: '.composer-usage-readout',
        context: '.session-context-indicator',
      })
        .filter(([, selector]) => document.querySelector(`.composer-model-line ${selector}`))
        .map(([id]) => id),
    publish: async (change) => {
      await act(async () => publish(change));
      await settle();
    },
    toggle: async (...ids) => {
      await act(async () => ids.forEach(folds.toggleSessionRailSection));
      await settle();
    },
    panel: async (shown) => {
      await act(async () => panel(shown));
      await settle();
    },
    click: async (selector) => {
      await act(async () => document.querySelector(selector).click());
      await settle();
    },
  };
}

test('a section hidden in the panel stays hidden outside it, but for the pickers, the open goal and a running shell', async (t) => {
  const view = await mountPane(t);
  assert.deepEqual([view.inPanel(), view.outside(), view.line()], [SECTIONS, [], []]);
  for (const id of SECTIONS) {
    await view.toggle(id);
    assert.deepEqual(
      [view.inPanel(), view.outside(), view.line()],
      [
        SECTIONS.filter((other) => other !== id),
        ['goal', 'shells'].includes(id) ? [id] : [],
        id === 'info' ? ['model', 'branch'] : [],
      ],
      `${id} hidden`
    );
    await view.toggle(id);
    assert.deepEqual([view.inPanel(), view.outside(), view.line()], [SECTIONS, [], []], `${id} back`);
  }
  await view.toggle(...SECTIONS);
  assert.deepEqual(
    [view.inPanel(), view.outside(), view.line()],
    [[], ['goal', 'shells'], ['model', 'branch']],
    'all hidden'
  );
  await view.toggle(...SECTIONS);
  await view.panel(false);
  assert.deepEqual([view.outside(), view.line()], [SECTIONS, ['model', 'usage', 'context']], 'without the panel');
});

test('with "Hide the island while the side panel is open" off, the island beside the panel is whole and the line stays as beside it', async (t) => {
  const view = await mountPane(t);
  const { getComposerLayout, setComposerLayout } = await import('./composer-layout.ts');
  const layout = getComposerLayout();
  await act(async () => setComposerLayout({ ...layout, hideIslandBesidePanel: false }));
  await view.panel(true);
  const island = SECTIONS.filter((id) => id !== 'context');
  assert.deepEqual([view.inPanel(), view.outside(), view.line()], [SECTIONS, island, []]);
  await act(async () => setComposerLayout(layout));
  await view.panel(true);
  assert.deepEqual([view.inPanel(), view.outside(), view.line()], [SECTIONS, [], []], 'on again');
});

test('what the user put under the composer stays beside the panel, but for what the panel shows itself', async (t) => {
  const view = await mountPane(t);
  await view.publish({
    items: [
      { kind: 'user', id: 'u1', text: 'question', at: STARTED },
      { kind: 'turndone', id: 'd1', elapsedMs: 4_000, status: 'completed', at: STARTED + 4_000 },
    ],
    shellJobs: {
      count: 0,
      jobs: [],
      finished: [{ ...SHELL, status: 'failed', exitCode: 1, finishedAt: STARTED + 6_000 }],
    },
    goal: { id: 'g', objective: 'Ship it', title: 'Ship', status: 'complete' },
  });
  const { getComposerLayout, setComposerLayout } = await import('./composer-layout.ts');
  const layout = getComposerLayout();
  const line = ['goal', 'files', 'time', 'agents', 'tokens', 'git', 'shells', 'context', 'model'];
  const places = { ...layout.places, 'island-mid': [], 'below-left': [line], 'below-right': [] };
  await act(async () => setComposerLayout({ ...layout, places }));
  const shown = () =>
    [...view.document.querySelectorAll('.composer-model-line .composer-item')]
      .filter((item) => item.querySelector('button'))
      .map((item) => item.dataset.item);
  await view.panel(true);
  assert.deepEqual([shown(), view.outside()], [['time'], []]);
  const own = {
    info: ['branch', 'tokens', 'model'],
    context: ['context'],
    goal: ['goal'],
    todo: ['goal'],
    agents: ['agents'],
    shells: ['shells'],
    changes: ['files'],
    git: ['git'],
  };
  for (const [id, back] of Object.entries(own)) {
    await view.toggle(id);
    const wanted = ['branch', ...line].filter((item) => item === 'time' || back.includes(item));
    assert.deepEqual(shown(), wanted, `${id} hidden`);
    assert.equal(view.document.querySelector('.composer-island .composer-island-seg'), null, `${id}: no island`);
    await view.toggle(id);
  }
  await view.panel(false);
  assert.deepEqual(shown(), line);
  await act(async () => setComposerLayout(layout));
});

test('with Info hidden, the model and the route of a hidden island are picked under the composer', async (t) => {
  const view = await mountPane(t);
  await view.publish({ workflow: { id: 'default', name: 'Default' }, orchestrationMode: 'swarm' });
  const { getComposerLayout, setComposerLayout } = await import('./composer-layout.ts');
  const layout = getComposerLayout();
  const places = { ...layout.places, 'below-left': [], 'below-right': [] };
  const pickers = () => [
    ...view.document.querySelectorAll('.composer-model-line :is(.composer-route-label, .model-trigger)'),
  ];
  await view.toggle('info');
  for (const island of [
    { 'island-mid': [['goal', 'route', 'model']] },
    { 'island-start': [['route']], 'island-mid': [['goal']], 'island-end': [['model']] },
    { 'island-end': [['model']], 'below-right': [['route']] },
  ]) {
    await act(async () => setComposerLayout({ ...layout, places: { ...places, 'island-mid': [], ...island } }));
    await view.panel(true);
    const shown = pickers();
    assert.equal(shown.length, 2, JSON.stringify(island));
    assert.ok(shown[0].matches('.composer-route-label'));
  }
  await view.toggle('info');
  assert.deepEqual(pickers(), [], 'the panel has them');
  await view.panel(false);
  assert.equal(view.document.querySelectorAll('.composer-island .model-trigger').length, 1, 'the island is back');
  await act(async () => setComposerLayout(layout));
});

test('a hidden goal shows in the island until it is finished, and is resumed or dismissed there', async (t) => {
  const view = await mountPane(t);
  await view.toggle('goal');
  const goal = { id: 'g', objective: 'Ship it', title: 'Ship' };
  for (const [status, shown] of [
    ['active', true],
    ['blocked', true],
    ['usage_limited', true],
    ['complete', false],
    ['stopped', false],
    ['paused', true],
  ]) {
    await view.publish({ goal: { ...goal, status } });
    assert.deepEqual(view.outside(), shown ? ['goal'] : [], status);
  }
  await view.click('.session-goal-trigger');
  const drawer = view.document.querySelector('.session-goal-drawer');
  assert.equal(drawer.getAttribute('aria-hidden'), 'false');
  assert.ok(
    [...drawer.querySelectorAll('button')].some((button) =>
      [button.getAttribute('aria-label'), button.textContent].includes(tr('Resume'))
    ),
    'its controls'
  );
  await view.click('.session-goal-dismiss');
  assert.deepEqual(view.requests.find(({ capability }) => capability === 'goalControl')?.args, [
    { action: 'dismiss', expectedGoalId: 'g' },
  ]);
  await view.toggle('goal');
});

test('hidden shells show in the island only while one runs; without the panel a finished one stays', async (t) => {
  const view = await mountPane(t);
  await view.toggle('shells');
  assert.deepEqual(view.outside(), ['shells']);
  await view.publish({
    shellJobs: {
      count: 0,
      jobs: [],
      finished: [{ ...SHELL, status: 'failed', exitCode: 1, finishedAt: STARTED + 6_000 }],
    },
  });
  assert.deepEqual(view.outside(), []);
  await view.panel(false);
  assert.ok(view.outside().includes('shells'));
  await view.toggle('shells');
});

test('with Info hidden the branch menu opens over its chip, and switches nothing while work runs', async (t) => {
  const view = await mountPane(t);
  await view.toggle('info');
  assert.equal(view.document.querySelector(`${BRANCH_CHIP} .branch-chip-label`).textContent, 'main');
  await view.click(BRANCH_CHIP);
  const panel = view.document.querySelector('.branch-tab-host .composer-island-branch-panel');
  assert.equal(panel.dataset.locked, 'true');
  await view.publish({ agentWorkers: [], shellJobs: { count: 0, jobs: [] } });
  assert.equal(view.document.querySelector('.composer-island-seg-branch'), null);
  await view.click(BRANCH_CHIP);
  assert.equal(view.document.querySelector('.branch-tab-host'), null);
  await view.toggle('info');
});
