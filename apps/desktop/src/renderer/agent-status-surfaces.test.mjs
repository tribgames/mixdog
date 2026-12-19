import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test, { after } from 'node:test';
import React, { act } from 'react';
import { installTestDom } from './test-support/test-dom.mjs';

// react-dom's one-time event-support detection needs a DOM at import time.
const { restore: restoreBootstrapDom } = installTestDom(null);
after(restoreBootstrapDom);
const [
  { desktopAgentActivityState, desktopAgentFailureReason },
  { agentElapsedText },
  { AgentActivityPane },
  { AGENT_GROUP_EXPANSION_EVENT },
  { ComposerDock },
  { defaultSessionLaneStore },
  { clearBranchSegmentCache },
  { resetDismissedShellJobsCache },
  { quietCueText },
  { LiveActivity },
  { publishAgentModeSessions },
  { resetBotOrder, setGroupHidden },
  { default: i18n },
  { adapter: phoneSettings },
  { AutoCleanupSetting },
] = await Promise.all([
  import('../shared/agent-activity.ts'),
  import('./agent-row-meta.ts'),
  import('./AgentActivityPane.tsx'),
  import('./agent-group-visibility.tsx'),
  import('./ComposerDock.tsx'),
  import('./session-lane-store.ts'),
  import('./WorktreeIslandSegment.tsx'),
  import('./background-jobs-dismissed-store.ts'),
  import('./quiet-cue.tsx'),
  import('./transcript-status.tsx'),
  import('./agent-chat-mode.ts'),
  import('./bot-order-store.ts'),
  import('./i18n.ts'),
  import('./remote-protocol-settings.ts'),
  import('./settings/auto-cleanup-setting.tsx'),
]);

// The Agents pane lists agent-mode chats only (AgentActivityPane `visibleGroups`
// filters on isAgentChatSession; an ordinary coding session's work stays with
// that session), so the owner session of these pool rows is published as one.
function publishAgentModeOwner(t, id) {
  publishAgentModeSessions([{ id, sessionMode: 'agent' }]);
  t.after(() => publishAgentModeSessions([]));
}

const NOW = Date.now();
const iso = (ms) => new Date(ms).toISOString();

function mount(t, host) {
  // The Agents section is hidden by default; these tests opt in like a user.
  resetBotOrder();
  setGroupHidden('agents', false);
  const { dom, root } = installTestDom(t, {
    jsdom: { url: 'http://localhost/' },
    expose: [
      'HTMLElement',
      'Element',
      'Node',
      'KeyboardEvent',
      'MouseEvent',
      'MutationObserver',
      'navigator',
      'getComputedStyle',
    ],
    rootId: 'root',
  });
  t.after(resetBotOrder);
  dom.window.matchMedia = () => ({ matches: false, addEventListener() {}, removeEventListener() {} });
  dom.window.requestAnimationFrame = (callback) => dom.window.setTimeout(() => callback(Date.now()), 16);
  dom.window.cancelAnimationFrame = (id) => dom.window.clearTimeout(id);
  // Every subscriber of the window's sections hears the pool, as the core's pushes reach each one.
  const poolListeners = new Set();
  let poolRows = [];
  dom.window.mixdogDesktop = {
    listAgentPool: async () => poolRows,
    subscribeAgentPool: (listener) => {
      poolListeners.add(listener);
      return () => poolListeners.delete(listener);
    },
    ...host,
  };
  clearBranchSegmentCache();
  resetDismissedShellJobsCache();
  t.after(() => defaultSessionLaneStore.clear());
  const publishPool = (rows) =>
    act(async () => {
      poolRows = rows;
      for (const listener of [...poolListeners]) listener(rows);
    });
  return { root, document: dom.window.document, window: dom.window, publishPool };
}

const lead = {
  tag: 'lead:lead-a',
  agent: 'lead',
  sessionId: 'lead-a',
  ownerSessionId: 'lead-a',
  status: 'running',
  stage: 'running',
  startedAt: NOW - 60_000,
};
const worker = (tag, overrides = {}) => ({
  tag,
  agent: 'worker',
  sessionId: `s-${tag}`,
  ownerSessionId: 'lead-a',
  parentSessionId: 'lead-a',
  status: 'idle',
  stage: 'idle',
  startedAt: NOW - 50_000,
  idleSince: iso(NOW - 10_000),
  settledAt: iso(NOW - 10_000),
  ...overrides,
});

test('a failed or watchdog-stopped agent is failed with its reason, never a completion or a rest', () => {
  for (const status of ['failed', 'error', 'timeout', 'fail']) {
    assert.equal(desktopAgentActivityState({ status, stage: status }, { unread: true }), 'failed', status);
  }
  // Failure is classified before the generic finished bucket; a cancel still outranks it.
  assert.equal(desktopAgentActivityState({ status: 'cancelled', stage: 'error' }), 'cancelled');
  // The copied runtime phase never fails a worker whose lifecycle still runs.
  assert.equal(desktopAgentActivityState({ status: 'running', stage: 'error' }), 'running');
  assert.equal(desktopAgentFailureReason({ status: 'failed', failureReason: 'process-restart' }), 'process-restart');
  assert.equal(desktopAgentFailureReason({ status: 'failed', failureReason: 'stalled' }), 'stalled');
  assert.equal(desktopAgentFailureReason({ status: 'error' }), 'error');
  assert.equal(desktopAgentFailureReason({ status: 'idle', failureReason: 'stalled' }), '');
  const restarted = { status: 'failed', stage: 'failed', failureReason: 'process-restart' };
  assert.equal(agentElapsedText('failed', restarted, NOW), 'Failed');
  assert.equal(agentElapsedText('failed', { status: 'failed', failureReason: 'stalled' }, NOW), 'Failed');
});

test('the Agents pane shows the failure with its reason, and Clear finished removes settled rows only', async (t) => {
  publishAgentModeOwner(t, 'lead-a');
  const { root, document, window, publishPool } = mount(t);
  const sessions = [{ id: 'lead-a', title: 'Lead A', preview: '', updatedAt: 1, messageCount: 1 }];
  await act(async () => root.render(React.createElement(AgentActivityPane, { active: false, sessions })));
  await publishPool([
    lead,
    worker('crashed', { status: 'failed', stage: 'failed', failureReason: 'process-restart' }),
    worker('stopped', { status: 'cancelled', stage: 'cancelled' }),
    worker('rested'),
    worker('busy', { status: 'running', stage: 'running', idleSince: null }),
  ]);
  await act(async () => window.dispatchEvent(new window.CustomEvent(AGENT_GROUP_EXPANSION_EVENT, { detail: true })));
  const elapsed = (tag) => document.querySelector(`.agent-pool-row[data-agent-tag="${tag}"] .agent-activity-elapsed`);
  assert.equal(elapsed('crashed').dataset.state, 'failed');
  assert.equal(elapsed('crashed').textContent, 'Failed');
  await act(async () => document.querySelector('[data-agent-owner-session-id="lead-a"] .row-overflow-trigger').click());
  await act(async () => document.querySelector('[data-action-id="clear-finished-agents"]').click());
  const tags = () => [...document.querySelectorAll('.agent-pool-row')].map((row) => row.dataset.agentTag);
  assert.deepEqual(tags(), ['lead:lead-a', 'busy']);
  // A cleared agent comes back once it settles again (new work, new outcome).
  await publishPool([
    lead,
    worker('rested', { idleSince: iso(NOW), settledAt: iso(NOW) }),
    worker('busy', { status: 'running' }),
  ]);
  assert.deepEqual(tags().sort(), ['busy', 'lead:lead-a', 'rested']);
});

test("the composer island's head reads as its segment, a failure is its row's state, and its foot has no Clean up", async (t) => {
  const { root, document, publishPool } = mount(t);
  await act(async () =>
    root.render(
      React.createElement(
        ComposerDock,
        {
          sessionId: 'lead-a',
          goalSubmissionId: '',
          showProjectSelector: false,
          reviewItems: [],
          reviewActive: true,
          reviewBusy: false,
          reviewSessionId: '',
          reviewCwd: '',
        },
        React.createElement('form', { className: 'composer' })
      )
    )
  );
  await publishPool([
    lead,
    worker('stalled', { status: 'failed', stage: 'failed', failureReason: 'stalled' }),
    worker('rested'),
    worker('busy', { status: 'running', stage: 'running', idleSince: null }),
  ]);
  const segment = () => document.querySelector('.composer-island-seg-agents');
  assert.doesNotMatch(segment().title, /failed/);
  await act(async () => segment().click());
  const row = (tag) => document.querySelector(`.agent-pool-row[data-agent-tag="${tag}"] .agent-activity-elapsed`);
  assert.equal(row('stalled').textContent, 'Failed');
  // "Agents 1 ●": the name, how many are in progress (the failed and the rested one are not), the mark; no state
  // counts beside it.
  assert.equal(document.querySelector('.composer-island-phead').textContent, 'Agents1');
  assert.ok(document.querySelector('.composer-island-phead .composer-island-head-count + .composer-island-mark-slot'));
  // The header keeps only the close button; the foot, with finished rows listed, holds no button at all.
  assert.equal(document.querySelectorAll('.composer-island-phead button').length, 1);
  assert.ok(document.querySelector('.composer-island-panel-foot'));
  assert.equal(document.querySelector('.composer-island-panel-foot button'), null);
});

test('a settled agent stays in the island while its report is coming, leaves once delivered, and at once when it never will be', async (t) => {
  const { root, document, publishPool } = mount(t);
  await act(async () =>
    root.render(
      React.createElement(
        ComposerDock,
        {
          sessionId: 'lead-a',
          goalSubmissionId: '',
          showProjectSelector: false,
          reviewItems: [],
          reviewActive: true,
          reviewBusy: false,
          reviewSessionId: '',
          reviewCwd: '',
        },
        React.createElement('form', { className: 'composer' })
      )
    )
  );
  const busy = worker('busy', { status: 'running', stage: 'running', idleSince: null, settledAt: null });
  const owed = worker('owed', { status: 'failed', stage: 'failed' });
  await publishPool([
    lead,
    busy,
    owed,
    worker('told', { delivered: true }),
    worker('stopped', { status: 'cancelled', stage: 'cancelled', undeliverable: true }),
  ]);
  await act(async () => document.querySelector('.composer-island-seg-agents').click());
  const tags = () => [...document.querySelectorAll('.agent-pool-row')].map((node) => node.dataset.agentTag);
  assert.deepEqual(tags(), ['busy', 'owed']);
  await publishPool([lead, busy, { ...owed, delivered: true }]);
  assert.deepEqual(tags(), ['busy']);
});

/** A host whose stored "Auto cleanup" choice can change; `announce` re-reads it as a settings announcement does.
 *  `answer` replaces how a settings read is answered; `extra` adds host calls. */
function autoCleanupHost(autoCleanupFinished, extra = {}) {
  const listeners = new Set();
  let settings = { autoCleanupFinished };
  let answer = () => Promise.resolve(settings);
  let lastRead = Promise.resolve();
  const api = {
    readSettings: () => {
      lastRead = answer();
      return lastRead;
    },
    subscribeSettingsChanged: (listener) => {
      listeners.add(listener);
      return () => listeners.delete(listener);
    },
    ...extra,
  };
  const readsAfter = (trigger) =>
    act(async () => {
      trigger();
      await lastRead.catch(() => undefined);
    });
  return {
    api,
    answerWith: (next) => {
      answer = next;
    },
    settled: () => readsAfter(() => {}),
    readsAfter,
    announce: (next) =>
      readsAfter(() => {
        settings = { autoCleanupFinished: next };
        for (const listener of [...listeners]) listener({ scope: 'desktop' });
      }),
  };
}

const islandDock = () =>
  React.createElement(
    ComposerDock,
    {
      sessionId: 'lead-a',
      goalSubmissionId: '',
      showProjectSelector: false,
      reviewItems: [],
      reviewActive: true,
      reviewBusy: false,
      reviewSessionId: '',
      reviewCwd: '',
    },
    React.createElement('form', { className: 'composer' })
  );

const finishedShell = (taskId, extra = {}) => ({
  taskId,
  command: `run ${taskId}`,
  cwd: '',
  startedAt: 1,
  status: 'completed',
  exitCode: 0,
  finishedAt: 2,
  ...extra,
});

const publishShells = (finished) =>
  act(async () =>
    defaultSessionLaneStore.apply({
      sessionId: 'lead-a',
      snapshot: { sessionId: 'lead-a', shellJobs: { count: 0, jobs: [], finished } },
    })
  );

const islandAgentTags = (document) =>
  [...document.querySelectorAll('.composer-island .agent-pool-row')].map((node) => node.dataset.agentTag);
const islandCommands = (document) =>
  [...document.querySelectorAll('.composer-island .composer-island-shell-command')].map((node) => node.textContent);

test('with Auto cleanup off, a delivered command and settled or closed agents stay in the island until cleared by hand', async (t) => {
  publishAgentModeOwner(t, 'lead-a');
  const host = autoCleanupHost(false);
  const { root, document, publishPool } = mount(t, host.api);
  const sessions = [{ id: 'lead-a', title: 'Lead A', preview: '', updatedAt: 1, messageCount: 1 }];
  await act(async () =>
    root.render(
      React.createElement(
        React.Fragment,
        null,
        islandDock(),
        React.createElement(AgentActivityPane, { active: false, sessions })
      )
    )
  );
  await host.settled();
  await publishShells([finishedShell('told', { delivered: true })]);
  await publishPool([
    lead,
    worker('busy', { status: 'running', stage: 'running', idleSince: null, settledAt: null }),
    worker('told', { delivered: true }),
    worker('closed', { delivered: true, released: true }),
  ]);
  await act(async () => document.querySelector('.composer-island-seg-agents').click());
  assert.deepEqual(islandAgentTags(document), ['busy', 'told', 'closed']);

  await act(async () => document.querySelector('[data-agent-owner-session-id="lead-a"] .row-overflow-trigger').click());
  await act(async () => document.querySelector('[data-action-id="clear-finished-agents"]').click());
  assert.deepEqual(islandAgentTags(document), ['busy'], 'Clear finished still clears');

  await act(async () => document.querySelector('.composer-island-seg-shell').click());
  assert.deepEqual(islandCommands(document), ['run told']);
  await act(async () => document.querySelector('.composer-island-row-dismiss[aria-label="Dismiss: run told"]').click());
  assert.deepEqual(islandCommands(document), [], 'Dismiss still clears');
});

test('turning Auto cleanup on clears what is then delivered, as it does by default; undelivered work stays', async (t) => {
  const host = autoCleanupHost(false);
  const { root, document, publishPool } = mount(t, host.api);
  await act(async () => root.render(islandDock()));
  await host.settled();
  await publishShells([finishedShell('told', { delivered: true }), finishedShell('owed')]);
  await publishPool([
    lead,
    worker('busy', { status: 'running', stage: 'running', idleSince: null, settledAt: null }),
    worker('owed', { status: 'failed', stage: 'failed' }),
    worker('told', { delivered: true }),
  ]);
  await act(async () => document.querySelector('.composer-island-seg-agents').click());
  assert.deepEqual(islandAgentTags(document), ['busy', 'owed', 'told']);

  await host.announce(true);
  assert.deepEqual(islandAgentTags(document), ['busy', 'owed']);
  await act(async () => document.querySelector('.composer-island-seg-shell').click());
  assert.deepEqual(islandCommands(document), ['run owed']);
});

const busyWorker = () => worker('busy', { status: 'running', stage: 'running', idleSince: null, settledAt: null });

test('a cold phone connection whose saved Auto cleanup is off keeps its delivered rows', async (t) => {
  // The phone's settings read before the app snapshot arrived: no config subtree is held yet; the core answers it.
  const sent = [];
  const client = {
    call: async (method, params) => {
      sent.push(method);
      return { config: params.keys.includes('desktop') ? { desktop: { autoCleanupFinished: false } } : {} };
    },
    store: { section: () => undefined, subscribe: () => () => {} },
    on: () => () => {},
  };
  const phone = { ctx: {}, client: () => client, declareLane() {} };
  const host = autoCleanupHost(true);
  host.answerWith(() => phoneSettings.calls.readSettings([], phone));
  const { root, document, publishPool } = mount(t, host.api);
  await act(async () => root.render(islandDock()));
  await host.settled();
  await publishShells([finishedShell('told', { delivered: true })]);
  await publishPool([lead, busyWorker(), worker('told', { delivered: true })]);
  await act(async () => document.querySelector('.composer-island-seg-agents').click());
  assert.deepEqual(islandAgentTags(document), ['busy', 'told']);
  await act(async () => document.querySelector('.composer-island-seg-shell').click());
  assert.deepEqual(islandCommands(document), ['run told']);
  assert.ok(sent.includes('config/read'));
});

test('turning Auto cleanup on dismisses nothing until the save succeeds, and a rejected save shows its error', async (t) => {
  let rejectSave;
  const host = autoCleanupHost(false, {
    updateSetting: () =>
      new Promise((_resolve, reject) => {
        rejectSave = reject;
      }),
  });
  const { root, document, publishPool } = mount(t, host.api);
  await act(async () =>
    root.render(
      React.createElement(React.Fragment, null, islandDock(), React.createElement(AutoCleanupSetting, { pending: '' }))
    )
  );
  await host.settled();
  await publishShells([finishedShell('told', { delivered: true })]);
  await publishPool([lead, busyWorker(), worker('told', { delivered: true })]);
  await act(async () => document.querySelector('.composer-island-seg-agents').click());
  const toggle = document.querySelector('input[aria-label="Auto cleanup"]');
  await act(async () => toggle.click());
  assert.equal(toggle.checked, true, 'the choice shows while it saves');
  assert.deepEqual(islandAgentTags(document), ['busy', 'told'], 'nothing is cleared while the save is in flight');
  await act(async () => rejectSave(new Error('write failed')));
  assert.deepEqual(islandAgentTags(document), ['busy', 'told']);
  assert.equal(document.querySelector('.settings-error[role="alert"]')?.textContent, 'The setting could not be saved.');
  await act(async () => document.querySelector('.composer-island-seg-shell').click());
  assert.deepEqual(islandCommands(document), ['run told']);
});

test('a settings read that fails leaves cleanup waiting, and the read after a reconnect resumes it', async (t) => {
  const pushes = new Set();
  let poolEntry = { section: 'agentPool', key: null, revision: 1, value: [] };
  const host = autoCleanupHost(true, {
    sections: {
      core: async () => false,
      snapshot: async () => ({ status: 'ready', entries: [poolEntry] }),
      subscribe: (listener) => {
        pushes.add(listener);
        return () => pushes.delete(listener);
      },
    },
  });
  host.answerWith(() => Promise.reject(new Error('core not up')));
  const { root, document } = mount(t, host.api);
  const push = (message) =>
    act(async () => {
      for (const listener of [...pushes]) listener(message);
    });
  await act(async () => root.render(islandDock()));
  await host.settled();
  await publishShells([finishedShell('told', { delivered: true })]);
  poolEntry = { ...poolEntry, revision: 2, value: [lead, busyWorker(), worker('told', { delivered: true })] };
  await push({ kind: 'sections', changes: [{ section: 'agentPool', key: null, entry: poolEntry }] });
  await act(async () => document.querySelector('.composer-island-seg-agents').click());
  assert.deepEqual(islandAgentTags(document), ['busy', 'told']);

  host.answerWith(() => Promise.resolve({ autoCleanupFinished: true }));
  await host.readsAfter(() => {
    for (const listener of [...pushes]) listener({ kind: 'status', status: 'ready' });
  });
  assert.deepEqual(islandAgentTags(document), ['busy']);
});

test('a settings read that failed on a live connection is asked again when finished work waits on it', async (t) => {
  const host = autoCleanupHost(true);
  host.answerWith(() => Promise.reject(new Error('read timed out')));
  const { root, document, publishPool } = mount(t, host.api);
  await act(async () => root.render(islandDock()));
  await host.settled();
  await publishPool([lead, busyWorker(), worker('told', { delivered: true })]);
  await host.settled();
  await act(async () => document.querySelector('.composer-island-seg-agents').click());
  assert.deepEqual(islandAgentTags(document), ['busy', 'told']);

  // No reconnect and no announcement: the next finished agent is what asks.
  host.answerWith(() => Promise.resolve({ autoCleanupFinished: true }));
  await publishPool([lead, busyWorker(), worker('told', { delivered: true }), worker('next', { delivered: true })]);
  await host.settled();
  assert.deepEqual(islandAgentTags(document), ['busy']);
});

test('agent rows show no quiet or wait-reason line, however long a running agent is quiet', async (t) => {
  publishAgentModeOwner(t, 'lead-a');
  const { root, document, window, publishPool } = mount(t);
  const sessions = [{ id: 'lead-a', title: 'Lead A', preview: '', updatedAt: 1, messageCount: 1 }];
  await act(async () => root.render(React.createElement(AgentActivityPane, { active: false, sessions })));
  const running = (tag, quietMs) =>
    worker(tag, {
      status: 'running',
      stage: 'streaming',
      idleSince: null,
      progressAt: Date.now() - quietMs,
      progressStage: 'streaming',
      stallWarnMs: 300_000,
    });
  await publishPool([lead, running('fresh', 30_000), running('quiet', 150_000), running('stuck', 400_000)]);
  await act(async () => window.dispatchEvent(new window.CustomEvent(AGENT_GROUP_EXPANSION_EVENT, { detail: true })));
  assert.equal(document.querySelectorAll('.agent-pool-row').length, 4);
  assert.equal(document.querySelector('.agent-pool-row .quiet-cue'), null);
  assert.equal(
    quietCueText({ quietMs: 200_000, minutes: 3, wait: 'tool', tool: 'shell', escalated: false }),
    'running shell for 3m'
  );
});

test('the live status line shows the published quiet state and escalates with Stop', async (t) => {
  const aborted = [];
  const { root, document } = mount(t, {
    abortSession: async (sessionId) => {
      aborted.push(sessionId);
    },
  });
  const snapshot = (quiet) => ({
    sessionId: 'lead-a',
    busy: true,
    spinner: { active: true, mode: 'requesting', startedAt: Date.now() - 700_000, outputTokens: 12_400, quiet },
  });
  await act(async () => root.render(React.createElement(LiveActivity, { snapshot: snapshot(null) })));
  assert.equal(document.querySelector('.live-activity-quiet'), null);
  assert.ok(document.querySelector('.live-activity-tokens'), 'tokens show while progress counts');
  const since = Date.now() - 150_000;
  await act(async () =>
    root.render(React.createElement(LiveActivity, { snapshot: snapshot({ since, wait: 'provider', warnMs: 600_000 }) }))
  );
  const quiet = document.querySelector('.live-activity-quiet');
  assert.match(quiet.textContent, /waiting on provider/);
  assert.equal(quiet.querySelector('.quiet-cue-stop'), null);
  assert.equal(document.querySelector('.live-activity-tokens'), null, 'the stalled token count yields to the cue');
  await act(async () =>
    root.render(
      React.createElement(LiveActivity, {
        snapshot: snapshot({ since: Date.now() - 650_000, wait: 'provider', warnMs: 600_000 }),
      })
    )
  );
  assert.equal(document.querySelector('.live-activity-quiet').dataset.escalated, 'true');
  await act(async () => document.querySelector('.live-activity-quiet .quiet-cue-stop').click());
  assert.deepEqual(aborted, ['lead-a']);
});

test('the live status line picks up a quiet state that arrives alone on the lane', async (t) => {
  const { root, document, window } = mount(t);
  const frame = (quiet) => ({
    sessionId: 'lead-q',
    busy: true,
    spinner: { active: true, mode: 'requesting', startedAt: Date.now() - 300_000, quiet },
  });
  const initial = frame(null);
  defaultSessionLaneStore.apply({ sessionId: 'lead-q', snapshot: initial });
  // The parent keeps handing over the first snapshot: a silence changes only
  // `spinner.quiet`, which the transcript shell does not re-render on.
  await act(async () => root.render(React.createElement(LiveActivity, { snapshot: initial })));
  assert.equal(document.querySelector('.live-activity-quiet'), null);
  await act(async () => {
    defaultSessionLaneStore.apply({
      sessionId: 'lead-q',
      snapshot: frame({ since: Date.now() - 150_000, wait: 'provider', warnMs: 600_000 }),
    });
    await new Promise((resolve) => window.setTimeout(resolve, 50));
  });
  assert.match(document.querySelector('.live-activity-quiet')?.textContent || '', /waiting on provider/);
});

test('the live status line picks up spinner.response transitions and clearing on the lane without outer snapshot rerenders', async (t) => {
  const aborted = [];
  const { root, document, window } = mount(t, {
    abortSession: async (id) => {
      aborted.push(id);
    },
  });
  i18n.addResourceBundle(
    'ko',
    'translation',
    JSON.parse(readFileSync(new URL('./locales/ko.json', import.meta.url), 'utf8'))
  );
  await i18n.changeLanguage('ko');
  t.after(() => i18n.changeLanguage('en'));

  const now = Date.now();
  const frame = (sessionId, response, extra = {}) => ({
    sessionId,
    busy: true,
    spinner: { active: true, mode: 'model-thinking', startedAt: now - 300_000, response, ...extra },
  });
  const push = (sessionId, snapshot) =>
    act(async () => {
      defaultSessionLaneStore.apply({ sessionId, snapshot });
      await new Promise((resolve) => window.setTimeout(resolve, 50));
    });
  const shimmer = () => document.querySelector('.live-activity [data-component="text-shimmer"]')?.textContent ?? '';
  const meta = () => document.querySelector('.live-activity-meta')?.textContent ?? '';

  const initial = frame('lead-r', null);
  defaultSessionLaneStore.apply({ sessionId: 'lead-r', snapshot: initial });
  await act(async () => root.render(React.createElement(LiveActivity, { snapshot: initial })));
  const band = document.querySelector('.live-activity');
  assert.equal(shimmer(), '모델 생각 중');
  assert.match(meta(), /^5분/);

  // Legacy model-thinking (no response sample) keeps the prior label, turn-total clock, and quiet cue.
  await push(
    'lead-r',
    frame('lead-r', null, { quiet: { since: Date.now() - 150_100, wait: 'thinking', warnMs: 600_000 } })
  );
  assert.equal(shimmer(), '모델 생각 중');
  assert.match(meta(), /^5분/);
  assert.equal(document.querySelector('.live-activity-quiet')?.textContent, '모델 생각 중 2분째');
  await push(
    'lead-r',
    frame('lead-r', null, { quiet: { since: Date.now() - 150_100, wait: 'provider', warnMs: 600_000 } })
  );
  assert.equal(document.querySelector('.live-activity-quiet')?.textContent, '프로바이더 대기 2분째');
  await push(
    'lead-r',
    frame('lead-r', null, { quiet: { since: Date.now() - 650_100, wait: 'provider', warnMs: 600_000 } })
  );
  const legacyQuiet = document.querySelector('.live-activity-quiet');
  assert.equal(legacyQuiet?.dataset.escalated, 'true');
  assert.match(legacyQuiet?.textContent ?? '', /프로바이더 대기 10분째/);
  assert.equal(legacyQuiet?.querySelector('.quiet-cue-stop')?.textContent, '중지');
  await act(async () => legacyQuiet?.querySelector('.quiet-cue-stop')?.click());
  assert.deepEqual(aborted.splice(0), ['lead-r']);
  await push(
    'lead-r',
    frame('lead-r', null, { quiet: { since: Date.now() - 150_100, wait: 'slot', warnMs: 600_000 } })
  );
  assert.equal(shimmer(), '모델 생각 중');
  assert.match(meta(), /^5분/);
  assert.match(document.querySelector('.live-activity-quiet')?.textContent ?? '', /슬롯 대기/);

  // Short waiting and thinking phases keep the prior label and turn-total clock without restarting.
  await push('lead-r', frame('lead-r', { phase: 'waiting', since: Date.now() - 10_100 }, { quiet: null }));
  assert.equal(shimmer(), '모델 생각 중');
  assert.match(meta(), /^5분/);
  assert.equal(document.querySelector('.live-activity-quiet'), null);
  await push('lead-r', frame('lead-r', { phase: 'thinking', since: Date.now() - 12_100 }, { quiet: null }));
  assert.equal(shimmer(), '모델 생각 중');
  assert.match(meta(), /^5분/);

  // Stalled waiting (once the quiet cue fires for a response wait) switches to "응답 대기 중" while keeping the turn clock and quiet cue.
  await push(
    'lead-r',
    frame(
      'lead-r',
      { phase: 'waiting', since: Date.now() - 150_100 },
      { quiet: { since: Date.now() - 150_100, wait: 'thinking', warnMs: 600_000 } }
    )
  );
  assert.equal(document.querySelector('.live-activity'), band);
  assert.equal(shimmer(), '응답 대기 중');
  assert.match(meta(), /^5분/);
  assert.equal(document.querySelector('.live-activity-quiet')?.textContent, '모델 생각 중 2분째');

  await push(
    'lead-r',
    frame(
      'lead-r',
      { phase: 'waiting', since: Date.now() - 650_100 },
      { quiet: { since: Date.now() - 650_100, wait: 'provider', warnMs: 600_000 } }
    )
  );
  const waitingQuiet = document.querySelector('.live-activity-quiet');
  assert.equal(shimmer(), '응답 대기 중');
  assert.match(meta(), /^5분/);
  assert.equal(waitingQuiet?.dataset.escalated, 'true');
  assert.match(waitingQuiet?.textContent ?? '', /프로바이더 대기 10분째/);
  assert.equal(waitingQuiet?.querySelector('.quiet-cue-stop')?.textContent, '중지');

  await push(
    'lead-r',
    frame(
      'lead-r',
      { phase: 'waiting', since: Date.now() - 150_100 },
      { quiet: { since: Date.now() - 150_100, wait: 'slot', warnMs: 600_000 } }
    )
  );
  assert.equal(shimmer(), '모델 생각 중');
  assert.match(document.querySelector('.live-activity-quiet')?.textContent ?? '', /슬롯 대기/);

  // Stalled quiet holds its fixed verb without a silence duration, dedupes covered quiet text, preserves escalated Stop, and keeps the turn-total clock.
  await push(
    'lead-r',
    frame(
      'lead-r',
      { phase: 'quiet', since: Date.now() - 150_100 },
      { quiet: { since: Date.now() - 150_100, wait: 'model', warnMs: 600_000 } }
    )
  );
  assert.equal(shimmer(), '새 응답 없음');
  assert.match(meta(), /^5분/);
  assert.doesNotMatch(meta(), /·/);
  assert.equal(document.querySelector('.live-activity-quiet'), null);

  await push(
    'lead-r',
    frame(
      'lead-r',
      { phase: 'quiet', since: Date.now() - 650_100 },
      { quiet: { since: Date.now() - 650_100, wait: 'model', warnMs: 600_000 } }
    )
  );
  const quietEl = document.querySelector('.live-activity-quiet');
  assert.equal(shimmer(), '새 응답 없음');
  assert.match(meta(), /^5분/);
  assert.doesNotMatch(meta(), /·/);
  assert.equal(quietEl?.dataset.escalated, 'true');
  assert.equal(quietEl?.textContent, '중지');
  await act(async () => quietEl?.querySelector('.quiet-cue-stop')?.click());
  assert.deepEqual(aborted, ['lead-r']);

  await push('lead-r', frame('lead-r', { phase: 'streaming', since: Date.now() - 2_100 }, { quiet: null }));
  assert.doesNotMatch(shimmer(), /응답 대기 중|새 응답 없음/);
  assert.match(meta(), /^5분/);

  // Clearing a stalled response on the lane does not fall back to a stale hint on the frozen outer snapshot.
  const stale = frame(
    'lead-r-clear',
    { phase: 'quiet', since: Date.now() - 45_100 },
    { mode: 'requesting', startedAt: now - 120_000 }
  );
  defaultSessionLaneStore.apply({ sessionId: 'lead-r-clear', snapshot: stale });
  await act(async () => root.render(React.createElement(LiveActivity, { key: 'lead-r-clear', snapshot: stale })));
  const clearBand = document.querySelector('.live-activity');
  assert.match(shimmer(), /새 응답 없음/);
  await push('lead-r-clear', { ...stale, spinner: { ...stale.spinner, response: null } });
  assert.equal(document.querySelector('.live-activity'), clearBand);
  assert.doesNotMatch(shimmer(), /새 응답 없음/);
  assert.match(meta(), /^2분/);
});
