// What a second costs the lists that show elapsed times: the times of what runs and is in sight, nothing else.
import assert from 'node:assert/strict';
import test from 'node:test';
import { renderCount, resetRenderCount } from './test-support/react-render-count.mjs';
import { installTestDom } from './test-support/test-dom.mjs';

const { restore } = installTestDom(null, {
  jsdom: { pretendToBeVisual: true },
  expose: ['navigator', 'Node', 'Element', 'HTMLElement', 'Event', 'CustomEvent', 'MutationObserver'],
});
test.after(() => restore());
window.matchMedia = () => ({ matches: false, addEventListener() {}, removeEventListener() {} });
window.mixdogDesktop = { invokeCapability: async () => ({ value: null }) };
globalThis.getComputedStyle = window.getComputedStyle.bind(window);
/** The places the clocks' one observer watches. */
const watched = new Set();
globalThis.IntersectionObserver = class {
  observe = (place) => watched.add(place);
  unobserve = (place) => watched.delete(place);
  disconnect() {}
};
test.after(() => delete globalThis.IntersectionObserver);

const { default: React, act } = await import('react');
const { createRoot } = await import('react-dom/client');
const { islandAgentRows } = await import('./agent-activity-model.ts');
const { AgentsPanel } = await import('./island-agent-list.tsx');
const { ShellsPanel } = await import('./island-shell-list.tsx');
const { AgentsSection, ShellsSection } = await import('./session-rail-jobs.tsx');

const NOW = 1_800_000_000_000;
const SECOND = 1_000;
const MINUTE = 60 * SECOND;
const HOUR = 60 * MINUTE;
const LEAD = 'lead-clock';
const h = React.createElement;
const noop = () => {};

/** A mocked clock, and the window's timers that are alive on it. */
function installClock(t) {
  t.mock.timers.enable({ apis: ['setTimeout', 'setInterval', 'Date'], now: NOW });
  const now = Date.now;
  let ahead = 0;
  t.mock.method(Date, 'now', () => now() + ahead);
  const alive = new Set();
  const names = ['setTimeout', 'clearTimeout', 'setInterval', 'clearInterval'];
  const previous = names.map((name) => window[name]);
  window.setInterval = (run, ms) => {
    const timer = setInterval(run, ms);
    alive.add(timer);
    return timer;
  };
  window.setTimeout = (run, ms) => {
    const timer = setTimeout(() => {
      alive.delete(timer);
      run();
    }, ms);
    alive.add(timer);
    return timer;
  };
  window.clearInterval = (timer) => {
    alive.delete(timer);
    clearInterval(timer);
  };
  window.clearTimeout = (timer) => {
    alive.delete(timer);
    clearTimeout(timer);
  };
  t.after(() => {
    names.forEach((name, index) => {
      window[name] = previous[index];
    });
  });
  const pass = (ms) => act(async () => t.mock.timers.tick(ms));
  return {
    alive: () => alive.size,
    pass,
    /** The wall clock alone moves on, then one second passes: one tick for a long time. */
    leap: (ms) => {
      ahead += ms - SECOND;
      return pass(SECOND);
    },
  };
}

async function mount(t, element) {
  const host = document.createElement('main');
  document.body.append(host);
  const root = createRoot(host);
  t.after(async () => {
    await act(async () => root.unmount());
    host.remove();
  });
  const render = (next) => act(async () => root.render(next));
  await render(element);
  return { host, render };
}

/** The components `run` rendered, by name. */
async function rendersOf(run) {
  resetRenderCount();
  await run();
  return renderCount().names;
}

function setVisibility(value) {
  Object.defineProperty(document, 'visibilityState', { configurable: true, value });
  document.dispatchEvent(new window.Event('visibilitychange'));
}

const agent = (id, status, extra = {}) => ({
  tag: id,
  sessionId: id,
  ownerSessionId: LEAD,
  parentSessionId: LEAD,
  agent: 'worker',
  status,
  stage: status === 'running' ? 'streaming' : status,
  ...extra,
});
const working = (id, ms, extra) => agent(id, 'running', { turnStartedAt: NOW - ms, ...extra });
/** 100 agents: four at work and one waiting on its own tasks, spread among 95 whose state is a word. */
const hundredAgents = () =>
  Array.from({ length: 100 }, (_, index) => {
    if (index % 20 === 0) return working(`run-${index}`, 59 * SECOND, index === 80 ? { awaitingTask: 'wait' } : {});
    if (index === 1) return agent('queued', 'running', { stage: 'resource_wait' });
    if (index === 2) return working('asks', 30 * SECOND, { awaitingUser: 'approval' });
    if (index === 3) return agent('unconfirmed', 'cancel-unconfirmed', { turnStartedAt: NOW - 30 * SECOND });
    return agent(`done-${index}`, 'completed', { turnStartedAt: NOW - HOUR, settledAt: NOW - MINUTE });
  });

const USAGE = {
  agentTokens: null,
  cacheHitRate: null,
  costUsd: null,
  costFloor: false,
  agentsFloor: false,
  agentRowTokens: new Map(),
  agentRowFloors: new Set(),
};
// Inline callbacks and new row lists on every render, as the surfaces above these lists hand them over.
const AGENT_LISTS = {
  "the island's panel": (pool, onOpenSession = () => {}) =>
    h(AgentsPanel, {
      sessionId: LEAD,
      agents: islandAgentRows([...pool], LEAD),
      usage: USAGE,
      onClose: () => {},
      onOpenSession,
    }),
  "the session panel's section": (pool, onOpenSession = () => {}) =>
    h(AgentsSection, {
      sessionId: LEAD,
      agents: islandAgentRows([...pool], LEAD),
      poolRows: pool,
      busy: false,
      open: true,
      onToggle: () => {},
      onOpenSession,
    }),
};

async function openKinds(host) {
  for (const fold of host.querySelectorAll('.composer-island-agent-fold[aria-expanded="false"]')) {
    await act(async () => fold.click());
  }
}
const agentRow = (host, id) => host.querySelector(`[data-agent-tag="${id}"]`);
const agentTime = (host, id) => agentRow(host, id).querySelector('.agent-activity-elapsed');

const shell = (key, extra = {}) => ({
  key: `shell:${key}`,
  kind: 'shell',
  label: `npm run ${key}`,
  title: `npm run ${key}`,
  startedAt: NOW - 59 * SECOND,
  taskId: key,
  cwd: '',
  ...extra,
});
const ended = (key) => shell(key, { finished: true, exitCode: 0, status: 'completed' });
const shells = () => [shell('dev'), shell('test'), ...Array.from({ length: 28 }, (_, index) => ended(`end-${index}`))];
const SHELL_LISTS = {
  "the island's panel": (rows) =>
    h(ShellsPanel, {
      sessionId: LEAD,
      shells: rows.map((row) => ({ ...row })),
      selectedJob: null,
      onSelectJob: noop,
      onClose: () => {},
      onDismiss: () => {},
    }),
  "the session panel's section": (rows) =>
    h(ShellsSection, {
      sessionId: LEAD,
      shells: rows.map((row) => ({ ...row })),
      shellKeys: null,
      open: true,
      onToggle: () => {},
    }),
};
const shellTime = (host, key) =>
  host.querySelector(`[data-shell-task-id="${key}"] .agent-activity-elapsed`).textContent;

for (const [name, list] of Object.entries(AGENT_LISTS)) {
  test(`${name}: a second renders the times of the 5 agents at work of 100`, async (t) => {
    const clock = installClock(t);
    const { host } = await mount(t, list(hundredAgents()));
    await openKinds(host);
    assert.equal(host.querySelectorAll('[role="treeitem"][data-agent-tag]').length, 100);
    assert.equal(agentTime(host, 'run-0').textContent, '0:59');
    assert.deepEqual(await rendersOf(() => clock.pass(SECOND)), { AgentRowElapsed: 5 });
    for (const id of ['run-0', 'run-20', 'run-40', 'run-60', 'run-80']) {
      assert.equal(agentTime(host, id).textContent, '1:00', id);
      assert.equal(agentTime(host, id).getAttribute('aria-label'), '1:00', id);
    }
    await clock.leap(59 * MINUTE);
    assert.equal(agentTime(host, 'run-0').textContent, '1:00:00');
    assert.equal(agentTime(host, 'asks').textContent, 'Waiting for approval');
  });
}

test('a hidden document holds no timer and renders nothing; shown again, the times are right before any tick', async (t) => {
  const clock = installClock(t);
  t.after(() => delete document.visibilityState);
  const { host } = await mount(
    t,
    h(
      React.Fragment,
      null,
      AGENT_LISTS["the island's panel"](hundredAgents()),
      SHELL_LISTS["the island's panel"](shells())
    )
  );
  assert.equal(clock.alive(), 1);
  await act(async () => setVisibility('hidden'));
  assert.equal(clock.alive(), 0);
  assert.deepEqual(await rendersOf(() => clock.pass(10 * MINUTE)), {});
  await act(async () => setVisibility('visible'));
  assert.deepEqual([agentTime(host, 'run-0').textContent, shellTime(host, 'dev')], ['10:59', '10:59']);
  assert.equal(clock.alive(), 1);

  // A phone that comes back can leave its visibilitychange out: focus says so too.
  await act(async () => setVisibility('hidden'));
  await clock.pass(MINUTE);
  Object.defineProperty(document, 'visibilityState', { configurable: true, value: 'visible' });
  await act(async () => window.dispatchEvent(new window.Event('focus')));
  assert.equal(agentTime(host, 'run-0').textContent, '11:59');
});
