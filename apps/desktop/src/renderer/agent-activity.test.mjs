import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import { createRoot } from 'react-dom/client';
import { installTestDom } from './test-support/test-dom.mjs';

import {
  AgentActivityPane,
  agentActivityGroups,
  flattenAgentActivityNodes,
  liveAgentRows,
} from './AgentActivityPane.tsx';
import { AGENT_GROUP_EXPANSION_EVENT } from './agent-group-visibility.tsx';
import i18n from './i18n.ts';
import { publishAgentModeSessions } from './agent-chat-mode.ts';
import * as orderStore from './bot-order-store.ts';
import { SurfaceActiveContext } from './surface-activity.ts';

// The pane lists agent-mode sessions' work only; these owners are agent chats
// (`internal-control` stays an ordinary session on purpose).
publishAgentModeSessions(
  [
    'lead-a',
    'lead-b',
    'lead-w',
    'lead-o',
    'lead-shell',
    'lead-empty',
    'child-a',
    'ghost-a',
    'unrelated',
    'older-idle',
    'newest-idle',
    'first',
    'second',
  ].map((id) => ({ id, sessionMode: 'agent' }))
);

// The Agents section is hidden by default; these tests exercise it, so each
// opts in the way a user would (a stored `shown:agents`).
function installDom() {
  orderStore.resetBotOrder();
  orderStore.setGroupHidden('agents', false);
  const { restore } = installTestDom(null, { jsdom: { url: 'http://localhost/' }, expose: ['navigator'] });
  return {
    root: createRoot(document.getElementById('root')),
    close: restore,
  };
}

async function expandAllAgentGroups() {
  await act(async () => window.dispatchEvent(new window.CustomEvent(AGENT_GROUP_EXPANSION_EVENT, { detail: true })));
}

async function mountAgentGroups() {
  const dom = installDom();
  const opened = [];
  window.mixdogDesktop = {
    async listAgentPool() {
      return [
        {
          tag: 'lead:lead-a',
          agent: 'lead',
          status: 'running',
          stage: 'running',
          sessionId: 'lead-a',
          ownerSessionId: 'lead-a',
          turnStartedAt: Date.now() - 5_000,
          model: 'grok-4.6',
          provider: 'xai',
        },
        {
          tag: 'research',
          agent: 'researcher',
          title: 'Research current behavior',
          status: 'running',
          stage: 'running',
          sessionId: 'child-a',
          ownerSessionId: 'lead-a',
          model: 'gpt-5.6',
          provider: 'openai',
        },
        {
          tag: 'legacy-session',
          agent: 'reviewer',
          title: 'Review dependency update',
          status: 'idle',
          stage: 'idle',
          updatedAt: new Date(Date.now() - 65_000).toISOString(),
          sessionId: 'child-b',
          ownerSessionId: 'lead-b',
          model: 'gpt-5.6',
          provider: 'openai',
        },
        {
          tag: 'memory',
          agent: 'maintainer',
          status: 'running',
          stage: 'running',
          sessionId: 'maintainer-a',
          ownerSessionId: 'lead-a',
        },
        {
          tag: 'native-search',
          agent: 'web_search',
          status: 'running',
          stage: 'running',
          sessionId: 'search-a',
          ownerSessionId: 'lead-a',
        },
        {
          tag: 'lead:internal-control',
          agent: 'lead',
          status: 'idle',
          stage: 'idle',
          sessionId: 'internal-control',
          ownerSessionId: 'internal-control',
          model: 'gpt-5.6',
          provider: 'openai',
        },
      ];
    },
    subscribeAgentPool() {
      return () => {};
    },
  };
  await act(async () => {
    dom.root.render(
      React.createElement(AgentActivityPane, {
        active: true,
        sessions: [
          {
            id: 'lead-a',
            title: 'First task',
            preview: '',
            updatedAt: 2,
            messageCount: 1,
            cwd: 'C:\\a',
            classification: 'task',
            projectPath: null,
            working: true,
            leadWorking: true,
            agentWorking: true,
          },
          {
            id: 'lead-b',
            title: 'Second task',
            preview: '',
            updatedAt: 1,
            messageCount: 1,
            cwd: 'C:\\b',
            classification: 'task',
            projectPath: null,
            working: true,
            leadWorking: true,
            agentWorking: true,
          },
          {
            id: 'idle',
            title: 'Idle task',
            preview: '',
            updatedAt: 3,
            messageCount: 1,
            cwd: 'C:\\idle',
            classification: 'task',
            projectPath: null,
          },
        ],
        onOpenLeadSession: (sessionId) => opened.push(['lead', sessionId]),
        onOpenSession: (sessionId, title, ownerSessionId) => opened.push(['agent', sessionId, title, ownerSessionId]),
      })
    );
  });

  await expandAllAgentGroups();
  return {
    opened,
    finish: async () => {
      await act(async () => dom.root.unmount());
      dom.close();
    },
  };
}

test("Agents groups every active session and renders each session's live agents", async () => {
  const { finish } = await mountAgentGroups();
  try {
    assert.equal(document.querySelectorAll('[data-agent-owner-session-id]').length, 2);
    assert.match(document.body.textContent, /First task/);
    assert.match(document.body.textContent, /Second task/);
    assert.doesNotMatch(document.body.textContent, /internal-control/);
    assert.match(document.body.textContent, /Idle/);
    assert.doesNotMatch(document.body.textContent, /Idle task/);
    assert.match(document.body.textContent, /Lead/);
    assert.match(document.body.textContent, /Researcher · research/);
    assert.ok(document.querySelector('[data-agent-session-id="lead-a"]'));
    assert.ok(document.querySelector('[data-agent-session-id="child-a"]'));
    assert.ok(document.querySelector('[data-agent-session-id="child-b"]'));
    assert.equal(document.querySelector('[data-agent-session-id="maintainer-a"]'), null);
    assert.equal(document.querySelector('[data-agent-session-id="search-a"]'), null);
  } finally {
    await finish();
  }
});

test('clicking Agent rows opens the Lead session and the exact child session', async () => {
  const { opened, finish } = await mountAgentGroups();
  try {
    await act(async () => document.querySelector('[data-agent-session-id="lead-a"]').click());
    await act(async () => document.querySelector('[data-agent-session-id="child-b"]').click());
    assert.deepEqual(opened, [
      ['lead', 'lead-a'],
      ['agent', 'child-b', 'Review dependency update · legacy-session', 'lead-b'],
    ]);
  } finally {
    await finish();
  }
});

test('a tag started again after a cancel shows its new job, not the cancelled one (#342)', () => {
  const jobs = [
    { task_id: 'task-1', tag: 'review', agent: 'reviewer', status: 'cancelled', startedAt: 1_000 },
    { task_id: 'task-2', tag: 'review', agent: 'reviewer', status: 'running', startedAt: 2_000 },
  ];
  const states = (snapshot) => liveAgentRows(snapshot).map((row) => [row.tag, row.state]);
  assert.deepEqual(states({ agentJobs: jobs }), [['review', 'running']]);
  assert.deepEqual(
    states({ agentWorkers: [{ tag: 'review', agent: 'reviewer', status: 'running' }], agentJobs: jobs }),
    [['review', 'running']]
  );
  // A finished earlier job is no restart: the cancelled tag stays hidden even
  // while its worker row still says running.
  assert.deepEqual(
    states({
      agentWorkers: [{ tag: 'review', agent: 'reviewer', status: 'running' }],
      agentJobs: [
        { task_id: 'task-0', tag: 'review', agent: 'reviewer', status: 'completed', startedAt: 500 },
        { task_id: 'task-1', tag: 'review', agent: 'reviewer', status: 'cancelled', startedAt: 1_000 },
      ],
    }),
    []
  );
});

test('an unconfirmed cancel stays on the live surfaces; only a confirmed one drops', () => {
  const unconfirmed = {
    sessionId: 'lead-a',
    agentWorkers: [
      {
        tag: 'build',
        agent: 'builder',
        stage: 'running',
        status: 'cancel-unconfirmed',
      },
    ],
  };
  // Hiding this row is how a Windows git-bash survivor would vanish from the
  // surface while its process may still be alive.
  assert.deepEqual(
    liveAgentRows(unconfirmed).map((row) => [row.tag, row.state, row.queued]),
    [['build', 'cancel-unconfirmed', false]]
  );
  // A worker still winding down is equally unproven.
  assert.deepEqual(
    liveAgentRows({ agentWorkers: [{ tag: 'plan', agent: 'planner', status: 'cancelling' }] }).map((row) => row.state),
    ['cancel-unconfirmed']
  );
  // Twin rows: the live twin must not hide the unproven truth, in either order.
  assert.deepEqual(
    liveAgentRows({
      agentWorkers: [{ tag: 'build', agent: 'builder', status: 'running', stage: 'running' }],
      agentJobs: [{ task_id: 'task-1', tag: 'build', status: 'cancel-unconfirmed' }],
    }).map((row) => [row.tag, row.state]),
    [['build', 'cancel-unconfirmed']]
  );
  assert.deepEqual(
    liveAgentRows({
      agentWorkers: [{ tag: 'build', agent: 'builder', stage: 'running', status: 'cancel-unconfirmed' }],
      agentJobs: [{ task_id: 'task-1', tag: 'build', status: 'running' }],
    }).map((row) => [row.tag, row.state]),
    [['build', 'cancel-unconfirmed']]
  );
  // A confirmed cancel still drops, exactly like `completed`.
  assert.deepEqual(liveAgentRows({ agentWorkers: [{ tag: 'build', agent: 'builder', status: 'cancelled' }] }), []);
});

test('the Agents pane paints a pooled agent blocked on approval as waiting for it, with no timer', async () => {
  const dom = installDom();
  let push = () => {};
  window.mixdogDesktop = {
    async listAgentPool() {
      return [];
    },
    subscribeAgentPool(listener) {
      push = listener;
      return () => {};
    },
  };
  const sessions = [{ id: 'lead-a', title: 'Lead A', preview: '', updatedAt: 1, messageCount: 1 }];
  const elapsedOf = (sessionId) =>
    document.querySelector(`[data-agent-session-id="${sessionId}"] .agent-activity-elapsed`);
  try {
    await act(async () => dom.root.render(React.createElement(AgentActivityPane, { active: false, sessions })));
    // The pool row as the stored worker index projects it while the turn waits.
    const row = (sessionId, extra = {}) => ({
      tag: sessionId,
      agent: 'reviewer',
      stage: 'running',
      status: 'running',
      sessionId,
      ownerSessionId: 'lead-a',
      turnStartedAt: Date.now() - 65_000,
      ...extra,
    });
    await act(async () => push([row('worker-asking', { awaitingUser: 'approval' }), row('worker-busy')]));
    await expandAllAgentGroups();
    const asking = elapsedOf('worker-asking');
    assert.equal(asking.dataset.state, 'needs-user');
    assert.equal(asking.textContent, i18n.t('Waiting for approval'));
    assert.equal(elapsedOf('worker-busy').dataset.state, 'running');
    assert.match(elapsedOf('worker-busy').textContent, /\d/);
    // The released wait returns the row to its working timer.
    await act(async () => push([row('worker-asking'), row('worker-busy')]));
    assert.equal(elapsedOf('worker-asking').dataset.state, 'running');
  } finally {
    await act(async () => dom.root.unmount());
    dom.close();
  }
});

test('a hidden Agents pane is not drawn as agents and sessions change, and is current as it is shown', async () => {
  const dom = installDom();
  let push = () => {};
  window.mixdogDesktop = {
    async listAgentPool() {
      return [];
    },
    subscribeAgentPool(listener) {
      push = listener;
      return () => {};
    },
  };
  // Every draw of the pane looks through its sessions.
  let draws = 0;
  const sessionsTitled = (title) =>
    Object.defineProperty([{ id: 'lead-a', title, preview: '', updatedAt: 1, messageCount: 1 }], 'filter', {
      value(keep) {
        draws += 1;
        return [...this].filter(keep);
      },
    });
  const show = (active, title = 'Lead A') =>
    act(async () =>
      dom.root.render(
        React.createElement(
          SurfaceActiveContext.Provider,
          { value: active },
          React.createElement(AgentActivityPane, { active, sessions: sessionsTitled(title) })
        )
      )
    );
  const worker = (round) => ({
    tag: 'worker',
    agent: 'reviewer',
    stage: 'running',
    status: 'running',
    title: `Round ${round}`,
    sessionId: 'worker-a',
    ownerSessionId: 'lead-a',
    turnStartedAt: Date.now() - 65_000,
  });
  const change = (...rows) => act(async () => push(rows));
  try {
    await show(true);
    await change(worker(0));
    await expandAllAgentGroups();
    const state = () =>
      document.querySelector('[data-agent-session-id="worker-a"] .agent-activity-elapsed')?.dataset.state;
    assert.equal(state(), 'running');
    await show(false);
    assert.ok(draws > 0);
    draws = 0;
    for (let round = 1; round <= 5; round += 1) {
      await change(worker(round));
      await show(false, `Lead ${round}`);
    }
    await change({ ...worker(6), awaitingUser: 'approval' });
    assert.equal(draws, 0);
    await show(true, 'Lead renamed');
    assert.equal(state(), 'needs-user');
    assert.match(document.body.textContent, /Lead renamed/);
  } finally {
    await act(async () => dom.root.unmount());
    dom.close();
  }
});

test('Agent hierarchy survives a cyclic or self-referencing spawn chain', () => {
  const groups = agentActivityGroups(
    [
      {
        tag: 'lead',
        agent: 'lead',
        status: 'running',
        stage: 'running',
        sessionId: 'lead-a',
        ownerSessionId: 'lead-a',
      },
      {
        // A self-parent still belongs to its owner instead of vanishing.
        tag: 'self',
        agent: 'researcher',
        status: 'running',
        stage: 'running',
        sessionId: 'child-self',
        ownerSessionId: 'lead-a',
        parentSessionId: 'child-self',
      },
      {
        tag: 'x',
        agent: 'reviewer',
        status: 'running',
        stage: 'running',
        sessionId: 'cycle-x',
        ownerSessionId: 'lead-a',
        parentSessionId: 'cycle-y',
      },
      {
        tag: 'y',
        agent: 'reviewer',
        status: 'running',
        stage: 'running',
        sessionId: 'cycle-y',
        ownerSessionId: 'lead-a',
        parentSessionId: 'cycle-x',
      },
    ],
    (id) => id === 'lead-a'
  );
  assert.equal(groups.length, 1);
  // Nothing in a cycle is lost: it re-enters the tree beneath the valid root.
  assert.deepEqual(
    flattenAgentActivityNodes(groups[0].nodes).map((node) => [node.sessionId, node.depth]),
    [
      ['lead-a', 0],
      ['child-self', 1],
      ['cycle-x', 1],
      ['cycle-y', 2],
    ]
  );
});
