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
/** The places the clocks' one observer watches, and its callback: it reports only what a test says. */
const watched = new Set();
let report;
globalThis.IntersectionObserver = class {
  constructor(callback) {
    report = callback;
  }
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
const { OutputsSection } = await import('./session-rail-outputs.tsx');
const { GoalSection } = await import('./session-rail-goal.tsx');
const { SessionGoalIsland, useSessionGoal } = await import('./SessionGoalIsland.tsx');
const { ComposerIsland } = await import('./ComposerIsland.tsx');
const { useComposerIslandTab } = await import('./composer-island-state.ts');
const { SurfaceActiveContext } = await import('./surface-activity.ts');
const { applyVisualizeEvent } = await import('./visualize-store.ts');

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
const restingAgents = () => hundredAgents().filter(({ tag }) => !tag.startsWith('run-'));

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

  test(`${name}: with no agent at work no timer is alive, and one starts and ends with the work`, async (t) => {
    const clock = installClock(t);
    const { host, render } = await mount(t, list(restingAgents()));
    await openKinds(host);
    assert.equal(clock.alive(), 0);
    await render(list([...restingAgents(), working('late', 5 * SECOND)]));
    assert.equal(agentTime(host, 'late').textContent, '0:05');
    assert.equal(clock.alive(), 1);
    await render(list(restingAgents()));
    assert.equal(clock.alive(), 0);
  });

  test(`${name}: a row renders when its own agent changes, not when the list does`, async (t) => {
    installClock(t);
    const pool = hundredAgents();
    const opened = [];
    const { host, render } = await mount(t, list(pool));
    await openKinds(host);
    const again = await rendersOf(() => render(list(pool, (sessionId) => opened.push(sessionId))));
    assert.equal(again.AgentIslandRow, undefined);
    await act(async () => agentRow(host, 'done-5').click());
    assert.deepEqual(opened, ['done-5'], 'a row left alone still opens through the newest handler');
    const settled = pool.map((row) => (row.tag === 'run-20' ? agent('run-20', 'completed') : row));
    assert.equal((await rendersOf(() => render(list(settled)))).AgentIslandRow, 1);
    assert.equal(agentTime(host, 'run-20').textContent, 'Idle');
  });
}

for (const [name, list] of Object.entries(SHELL_LISTS)) {
  test(`${name}: a second renders the times of the 2 running commands of 30`, async (t) => {
    const clock = installClock(t);
    const { host, render } = await mount(t, list(shells()));
    assert.equal(shellTime(host, 'dev'), '0:59');
    assert.deepEqual(await rendersOf(() => clock.pass(SECOND)), { ShellElapsed: 2 });
    assert.deepEqual([shellTime(host, 'dev'), shellTime(host, 'end-0')], ['1:00', 'Exited']);
    assert.equal((await rendersOf(() => render(list(shells())))).ShellJobItem, undefined);

    await render(list([ended('dev'), shell('test', { terminationUnconfirmed: true })]));
    assert.equal(shellTime(host, 'test'), 'Termination unconfirmed');
    assert.equal(clock.alive(), 0, 'nothing shown runs');
  });
}

test('an open command output renders its time alone each second', async (t) => {
  const clock = installClock(t);
  window.mixdogDesktop.readShellJobOutput = () => new Promise(noop);
  t.after(() => delete window.mixdogDesktop.readShellJobOutput);
  const { host } = await mount(
    t,
    h(ShellsPanel, {
      sessionId: LEAD,
      shells: [shell('dev')],
      selectedJob: shell('dev'),
      onSelectJob: noop,
      onClose: noop,
      onDismiss: noop,
    })
  );
  const time = () => host.querySelector('.composer-island-output-state').textContent;
  assert.equal(time(), '0:59');
  assert.deepEqual(await rendersOf(() => clock.pass(SECOND)), { ShellElapsed: 1 });
  assert.equal(time(), '1:00');
});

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

test('a surface off screen holds no timer', async (t) => {
  const clock = installClock(t);
  const surface = (active) =>
    h(SurfaceActiveContext.Provider, { value: active }, AGENT_LISTS["the island's panel"](hundredAgents()));
  const { host, render } = await mount(t, surface(false));
  assert.equal(clock.alive(), 0);
  await clock.pass(MINUTE);
  await render(surface(true));
  assert.equal(agentTime(host, 'run-0').textContent, '1:59');
  assert.equal(clock.alive(), 1);
});

test('agents at work scrolled or folded out of sight wait, and are right as they come into sight', async (t) => {
  const clock = installClock(t);
  const ROW = 20;
  const measured = window.Element.prototype.getBoundingClientRect;
  t.after(() => {
    window.Element.prototype.getBoundingClientRect = measured;
  });
  const reviewer = working('review', 59 * SECOND, { agent: 'reviewer' });
  const { host } = await mount(t, AGENT_LISTS["the island's panel"]([...hundredAgents(), reviewer]));
  const list = host.querySelector('[role="tree"]');
  list.style.overflowY = 'auto';
  let scrolled = 0;
  // The list shows ten lines of its rows, one line each.
  window.Element.prototype.getBoundingClientRect = function () {
    const line = [...list.children].findIndex((child) => child.contains(this));
    const top = line < 0 ? 0 : line * ROW - scrolled;
    return new window.DOMRect(0, top, 100, line < 0 ? 10 * ROW : ROW);
  };
  assert.deepEqual(await rendersOf(() => clock.pass(SECOND)), { AgentRowElapsed: 1 });
  assert.deepEqual([agentTime(host, 'run-0').textContent, agentTime(host, 'run-40').textContent], ['1:00', '0:59']);

  await clock.leap(MINUTE);
  scrolled = 40 * ROW;
  await act(async () => list.dispatchEvent(new window.Event('scroll')));
  assert.equal(agentTime(host, 'run-40').textContent, '2:00', 'scrolled to: before the next tick');
  assert.equal(agentTime(host, 'review').textContent, '0:59');

  scrolled = 0;
  await act(async () => host.querySelector('.composer-island-agent-fold').click());
  assert.equal(agentTime(host, 'review').textContent, '2:00', 'the fold above it closed: before the next tick');
});

test('a second measures no clock the browser reports on; one it reports in sight again is right at once', async (t) => {
  const clock = installClock(t);
  const measured = window.Element.prototype.getBoundingClientRect;
  let measures = 0;
  window.Element.prototype.getBoundingClientRect = function () {
    measures += 1;
    return measured.call(this);
  };
  t.after(() => {
    window.Element.prototype.getBoundingClientRect = measured;
  });
  const agents = [working('near', 59 * SECOND), working('far', 59 * SECOND)];
  const { host, render } = await mount(t, AGENT_LISTS["the island's panel"](agents));
  await openKinds(host);
  const entry = (id, isIntersecting) => ({
    target: [...watched].find((place) => agentRow(host, id).contains(place)),
    isIntersecting,
  });
  report([entry('near', true), entry('far', false)]);
  measures = 0;
  assert.deepEqual(await rendersOf(() => clock.pass(SECOND)), { AgentRowElapsed: 1 });
  assert.deepEqual([agentTime(host, 'near').textContent, agentTime(host, 'far').textContent], ['1:00', '0:59']);
  assert.equal(measures, 0);
  await act(async () => report([entry('far', true)]));
  assert.equal(agentTime(host, 'far').textContent, '1:00');
  await render(null);
  assert.equal(watched.size, 0);
});

test('an output reads its age with no ticking: one wait for the next text, none once it is a day', async (t) => {
  const clock = installClock(t);
  const put = (minutes) => {
    const tabs = [
      {
        id: 't1',
        label: 'Page',
        revision: 0,
        panes: [{ kind: 'html', label: 'a', target: 'a', url: 'http://127.0.0.1:1/a' }],
        versions: [{ n: 1, at: NOW - minutes * MINUTE }],
      },
    ];
    applyVisualizeEvent({ sessionId: 'outputs', state: { sessionId: 'outputs', tabs, active: 't1' } });
  };
  put(0);
  const { host } = await mount(t, h(OutputsSection, { sessionId: 'outputs', open: true, onToggle: noop }));
  const age = () => host.querySelector('time').textContent;
  assert.equal(age(), 'Just now');
  assert.deepEqual(await rendersOf(() => clock.pass(59 * SECOND)), {});
  assert.deepEqual(await rendersOf(() => clock.pass(SECOND)), { OutputAge: 1 });
  assert.equal(age(), '1m ago');
  await clock.pass(58 * MINUTE);
  assert.equal(age(), '59m ago');
  await clock.pass(MINUTE);
  assert.equal(age(), '1h ago');
  assert.deepEqual(await rendersOf(() => clock.pass(HOUR - SECOND)), {});
  await clock.pass(SECOND);
  assert.equal(age(), '2h ago');
  assert.equal(clock.alive(), 1);
  await clock.pass(22 * HOUR);
  assert.equal(age(), new Date(NOW).toLocaleDateString('en-US', { month: 'short', day: 'numeric' }));
  assert.equal(clock.alive(), 0);
});

test('an active goal renders its times alone each second, a paused one holds no timer', async (t) => {
  const clock = installClock(t);
  const snapshot = (status) => ({
    sessionId: LEAD,
    goal: {
      id: 'goal',
      status,
      title: 'Find the leak',
      objective: 'Find the relay leak',
      timeUsedMs: 59 * SECOND,
      snapshotAt: NOW,
    },
  });
  function Rail({ status }) {
    return h(GoalSection, { model: useSessionGoal(snapshot(status)), open: true, onToggle: noop });
  }
  const surfaces = (status) =>
    h(React.Fragment, null, h(Rail, { status }), h(SessionGoalIsland, { snapshot: snapshot(status) }));
  const { host, render } = await mount(t, surfaces('active'));
  const text = (selector) => host.querySelector(selector)?.textContent ?? null;
  assert.equal(text('.session-rail-goal-elapsed'), '·59s elapsed');
  assert.equal(text('.session-goal-trigger-time'), null);
  assert.deepEqual(await rendersOf(() => clock.pass(SECOND)), { GoalClock: 2 });
  assert.equal(text('.session-rail-goal-elapsed'), '·1m elapsed');
  assert.equal(text('.session-goal-trigger-time'), '1:00');

  await clock.pass(5 * SECOND);
  await act(async () => host.querySelector('.session-goal-trigger').click());
  assert.equal(text('.session-goal-time'), '1m 05s', 'the drawer opens on the present time');
  assert.equal(text('.session-goal-statusline'), 'In progress·1m 05s in progress');
  await clock.pass(SECOND);
  assert.equal(text('.session-goal-time'), '1m 06s');

  await render(surfaces('paused'));
  assert.equal(clock.alive(), 0);
  assert.equal(text('.session-rail-goal-elapsed'), '·59s elapsed');
});

test("the island's goal time runs only while its segment or its tab is drawn", async (t) => {
  const clock = installClock(t);
  const goal = { id: 'g', status: 'active', title: 'Leak', objective: 'Leak', timeUsedMs: MINUTE, snapshotAt: NOW };
  // Another segment of the pill, with a tab of its own.
  function Other() {
    const [open, setOpen] = useComposerIslandTab('git');
    return h('button', { type: 'button', className: 'other-segment', onClick: () => setOpen(!open) });
  }
  const goalSegment = h(SessionGoalIsland, { snapshot: { sessionId: LEAD, goal } });
  const git = h(Other);
  const island = (approval) => h(ComposerIsland, { sessionId: '', goal: goalSegment, git, approval });
  const { host, render } = await mount(t, island());
  const text = (selector) => host.querySelector(selector).textContent;
  const press = (selector) => act(async () => host.querySelector(selector).click());
  const stands = async (label) => {
    // The island's own motion timers run out first.
    await clock.pass(5 * SECOND);
    assert.deepEqual(await rendersOf(() => clock.pass(SECOND)), {}, label);
    assert.equal(clock.alive(), 0, label);
  };
  await clock.pass(5 * SECOND);
  assert.deepEqual(await rendersOf(() => clock.pass(SECOND)), { GoalClock: 1 }, 'the segment');
  assert.equal(text('.session-goal-trigger-time'), '1:06');

  await press('.other-segment');
  await stands("another segment's tab hides it");
  await press('.other-segment');
  assert.equal(text('.session-goal-trigger-time'), '1:12', 'back, it is right at once');

  await press('.session-goal-trigger');
  assert.deepEqual(
    await rendersOf(() => clock.pass(SECOND)),
    { GoalClock: 2 },
    "the tab's two times, not the segment's"
  );
  await render(island(h('p', null, 'Allow?')));
  await stands('an approval hides the open tab');
  await render(island());
  assert.equal(text('.session-goal-time'), '1m 19s');
});

test('a tab closed by losing its content shows the goal at the present time in that same commit', async (t) => {
  const clock = installClock(t);
  const goal = { id: 'g', status: 'active', title: 'Leak', objective: 'Leak', timeUsedMs: MINUTE, snapshotAt: NOW };
  const goalSegment = h(SessionGoalIsland, { snapshot: { sessionId: LEAD, goal } });
  const seen = [];
  const read = (node) => {
    const pill = node?.querySelector('.composer-island-pill');
    if (pill && !pill.hidden) seen.push(pill.querySelector('.session-goal-trigger-time').textContent);
  };
  // Reads the DOM of every commit before the effects that follow its paint.
  function Commits({ quotaResume }) {
    const host = React.useRef(null);
    React.useLayoutEffect(() => read(host.current));
    return h('div', { ref: host }, h(ComposerIsland, { sessionId: '', goal: goalSegment, quotaResume }));
  }
  const resume = { resetAt: NOW + 60 * MINUTE, armed: false, onArm() {}, onCancel() {} };
  const { host, render } = await mount(t, h(Commits, { quotaResume: resume }));
  await act(async () => host.querySelector('.composer-island-pill button').click());
  assert.equal(host.querySelector('.composer-island-pill').hidden, true, 'the resume tab is open');
  await clock.pass(5 * SECOND);
  seen.length = 0;
  await render(h(Commits, { quotaResume: undefined }));
  assert.equal(seen[0], '1:05');
});
