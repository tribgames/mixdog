import assert from 'node:assert/strict';
import test from 'node:test';
import { renderCount, resetRenderCount } from './test-support/react-render-count.mjs';
import { installTestDom } from './test-support/test-dom.mjs';

const { restore } = installTestDom(null, {
  jsdom: { pretendToBeVisual: true },
  expose: ['navigator', 'Node', 'Element', 'HTMLElement', 'Event', 'CustomEvent', 'MouseEvent', 'MutationObserver'],
});
test.after(() => restore());
window.matchMedia = () => ({ matches: false, addEventListener() {}, removeEventListener() {} });
globalThis.getComputedStyle = window.getComputedStyle.bind(window);
window.mixdogDesktop = {
  invokeCapability: async () => ({ value: null }),
  visualizeCommand: async () => ({}),
};

const { default: React, act } = await import('react');
const { createRoot } = await import('react-dom/client');
const { renderToStaticMarkup } = await import('react-dom/server');
const { COMPOSER_EXTRA_ELEMENTS } = await import('./composer-extra-elements.tsx');
const { ComposerElementActionsProvider } = await import('./composer-element-actions.ts');
const { ComposerIslandTabs, useIslandTabs } = await import('./composer-island-state.ts');
const { publishConversationRuns } = await import('./conversation-run-store.ts');
const { PaneKeyContext } = await import('./pane-key-context.ts');
const { publishCatalogApprovalSessions } = await import('./session-catalog-approvals.ts');
const { defaultSessionLaneStore } = await import('./session-lane-store.ts');
const { updateSidebarReference } = await import('./sidebar-reference-cache.ts');
const { studioRuns, StudioValue } = await import('./composer-element-studio.tsx');
const { DEFAULT_WORKBENCH_SIDE_VIEW_LAYOUT } = await import('./side-view-groups.ts');
const { SurfaceActiveContext } = await import('./surface-activity.ts');
const { focusQuotaUsage, peekQuotaFocus } = await import('./usage-surface-mode.ts');
const { applyVisualizeEvent } = await import('./visualize-store.ts');

const NOW = 1_800_000_000_000;
const SECOND = 1_000;
const MINUTE = 60 * SECOND;
const h = React.createElement;

const descriptors = new Map(
  ['terminal', 'browser', 'files', 'visualize'].map((id) => [id, { id, label: `View ${id}`, icon: () => h('svg') }])
);

/** The element `id` in a pane of the app's shell, with what its clicks asked for and the panel they opened. */
async function mount(t, id, props = {}, { views = DEFAULT_WORKBENCH_SIDE_VIEW_LAYOUT.right } = {}) {
  const asked = [];
  const actions = {
    openView: (...args) => asked.push(['view', ...args]),
    openSessions: () => asked.push(['sessions']),
    openUsage: () => asked.push(['usage']),
    views,
    descriptors,
  };
  const host = document.createElement('main');
  document.body.append(host);
  const root = createRoot(host);
  const unmount = () => act(async () => root.unmount());
  t.after(async () => {
    await unmount();
    host.remove();
    defaultSessionLaneStore.clear();
  });
  const painted = [];
  let opened = '';
  function Opened() {
    [opened] = useIslandTabs();
    return null;
  }
  const Element = COMPOSER_EXTRA_ELEMENTS[id];
  function Beside() {
    return h('i');
  }
  const render = ({ active = true, ...more } = {}) =>
    act(async () =>
      root.render(
        h(
          ComposerElementActionsProvider,
          { value: actions },
          h(
            PaneKeyContext.Provider,
            { value: 'pane-1' },
            h(
              SurfaceActiveContext.Provider,
              { value: active },
              h(
                ComposerIslandTabs,
                { scope: 's1' },
                h(
                  React.Profiler,
                  { id, onRender: () => painted.push(host.textContent) },
                  h(Element, { compact: false, sessionId: 's1', projectPath: '', projectLabel: '', ...props, ...more })
                ),
                h(Opened)
              )
            ),
            h(Beside)
          )
        )
      )
    );
  await render();
  return {
    asked,
    opened: () => opened,
    render,
    unmount,
    /** What each commit of the element left on screen. */
    painted,
    node: () => host.querySelector('.composer-element'),
    text: () => host.querySelector('.composer-element')?.textContent ?? null,
    click: () => act(async () => host.querySelector('button.composer-element').click()),
  };
}

const lane = (sessionId, fields) =>
  act(async () =>
    defaultSessionLaneStore.apply({ sessionId, frameSource: 'live', snapshot: { sessionId, ...fields } })
  );

/** The clock and the window's timers in the test's hands. */
function fakeClock(t) {
  t.mock.timers.enable({ apis: ['setTimeout', 'setInterval', 'Date'], now: NOW });
  const names = ['setTimeout', 'clearTimeout', 'setInterval', 'clearInterval'];
  const previous = names.map((name) => window[name]);
  const ticking = new Set();
  Object.assign(window, {
    setTimeout: globalThis.setTimeout,
    clearTimeout: globalThis.clearTimeout,
    setInterval: (run, ms) => {
      const timer = setInterval(run, ms);
      ticking.add(timer);
      return timer;
    },
    clearInterval: (timer) => {
      ticking.delete(timer);
      clearInterval(timer);
    },
  });
  t.after(() => Object.assign(window, Object.fromEntries(names.map((name, index) => [name, previous[index]]))));
  return { ticking, pass: (ms) => act(async () => t.mock.timers.tick(ms)) };
}

test('outputs: how many the conversation shows, and a click opens their panel, which goes with the last', async (t) => {
  const view = await mount(t, 'outputs', { sessionId: 'outputs-1' });
  assert.equal(view.node(), null);
  const tab = (id) => ({
    id,
    label: id,
    revision: 0,
    panes: [{ kind: 'html', label: id, target: id, url: `x://${id}` }],
  });
  await act(async () =>
    applyVisualizeEvent({
      sessionId: 'outputs-1',
      state: { sessionId: 'outputs-1', tabs: [tab('a'), tab('b')], active: 'a' },
    })
  );
  assert.equal(view.text(), 'Outputs 2');
  await view.click();
  assert.equal(view.opened(), 'panel:outputs');
  assert.equal(view.node().getAttribute('aria-expanded'), 'true');
  await view.render({ compact: true });
  assert.equal(view.text(), '2');
  assert.equal(view.node().getAttribute('aria-label'), 'Outputs 2');
  await act(async () =>
    applyVisualizeEvent({ sessionId: 'outputs-1', state: { sessionId: 'outputs-1', tabs: [], active: null } })
  );
  assert.deepEqual([view.node(), view.opened()], [null, '']);
});

test('time: the running turn counts by itself, stands while it waits on the person, then keeps its length', async (t) => {
  const { pass } = fakeClock(t);
  const view = await mount(t, 'time');
  assert.equal(view.node(), null, 'a conversation with no turn has no time');
  const end = (id, elapsedMs) => ({ id, kind: 'turndone', elapsedMs });
  await lane('s1', { busy: false, items: [end('e1', 125_400)] });
  assert.equal(view.text(), '2m 5s');
  assert.equal(view.node().title, 'Worked for 2m 5s');
  await lane('s1', { busy: false, items: [end('e1', 125_400), { ...end('e0', 3_000), reacted: true }] });
  assert.equal(view.text(), '2m 5s', 'a turn that ended without a word shows no length of its own');

  // Sent, and no phase yet: the last length stands until the turn names its start.
  await lane('s1', { busy: true, spinner: null, items: [end('e1', 125_400)] });
  assert.equal(view.text(), '2m 5s');
  const spinner = { active: true, mode: 'responding', startedAt: NOW - 58 * SECOND };
  await lane('s1', { busy: true, spinner, items: [end('e1', 125_400)] });
  assert.equal(view.text(), '58s');
  assert.equal(view.node().tagName, 'BUTTON');
  assert.equal(view.node().querySelector('[data-fit]').dataset.fit, '59s');

  resetRenderCount();
  await pass(SECOND);
  assert.equal(view.text(), '59s');
  const { names: drawn } = renderCount();
  assert.equal(drawn.TimeElement, 1);
  assert.equal(drawn.Beside, undefined, 'nothing beside it is drawn for a second');

  // Between two phases the clock goes on.
  await lane('s1', { busy: true, spinner: null, items: [end('e1', 125_400)] });
  await pass(2 * SECOND);
  assert.equal(view.text(), '1m 1s');

  const waiting = { ...spinner, pausedMs: 0, pausedSince: NOW + 3 * SECOND };
  await lane('s1', { busy: true, spinner: waiting, items: [end('e1', 125_400)] });
  await pass(MINUTE);
  assert.equal(view.text(), '1m 1s');
  await view.render({ compact: true });
  assert.equal(view.text(), '1:01');

  await lane('s1', { busy: false, spinner: null, items: [end('e1', 125_400), end('e2', 61_000)] });
  assert.equal(view.text(), '1:01');
  assert.equal(view.node().title, 'Worked for 1m 1s');
});

test('time: a turn that waits on the person shows what it worked up to its wait, from the first paint and with no timer', async (t) => {
  const { pass, ticking } = fakeClock(t);
  await lane('idle', { busy: false, items: [] });
  const view = await mount(t, 'time', { sessionId: 'idle' });
  await pass(10 * MINUTE);
  const spinner = { active: true, mode: 'responding', startedAt: NOW + MINUTE, pausedMs: 0 };
  // Four minutes of work, one of an earlier wait among them, and a wait that began five minutes ago.
  await lane('away', {
    busy: true,
    spinner: { ...spinner, pausedMs: MINUTE, pausedSince: NOW + 5 * MINUTE },
    items: [],
  });
  view.painted.length = 0;
  await view.render({ sessionId: 'away' });
  assert.deepEqual(new Set(view.painted), new Set(['3m']));
  assert.equal(ticking.size, 0);
  await pass(MINUTE);
  assert.equal(view.text(), '3m');

  // A wait that begins between two ticks: what was worked since the last one counts.
  const running = { ...spinner, startedAt: NOW + 11 * MINUTE - 59_500 };
  await lane('here', { busy: true, spinner: running, items: [] });
  await view.render({ sessionId: 'here' });
  assert.equal(view.text(), '59s');
  assert.equal(ticking.size, 1);
  await pass(900);
  await lane('here', { busy: true, spinner: { ...running, pausedSince: NOW + 11 * MINUTE + 800 }, items: [] });
  await pass(50);
  assert.equal(view.text(), '1m');
  assert.equal(ticking.size, 0);
});

test('others: the other listed conversations at work and those that wait, never this one', async (t) => {
  const row = (id, more = {}) => ({ id, classification: 'task', archived: false, ...more });
  const publish = (rows) =>
    act(async () => {
      publishConversationRuns(rows);
      publishCatalogApprovalSessions(rows);
    });
  t.after(() => publish([]));
  const view = await mount(t, 'others');
  await publish([
    row('s1', { leadWorking: true }),
    row('worker', { leadWorking: true, agentSession: true }),
    row('old', { leadWorking: true, archived: true }),
    row('bot', { leadWorking: true, agentHome: 'mixy' }),
  ]);
  assert.equal(view.node(), null);
  await publish([
    row('s1', { leadWorking: true }),
    row('s2', { leadWorking: true }),
    row('s3', { agentWorking: true }),
    row('s4', { leadWorking: true, awaitingApproval: true }),
  ]);
  assert.equal(view.text(), 'Running 2Waiting for approval 1');
  assert.equal(view.node().title, 'Other conversations · Running 2 · Waiting for approval 1');
  assert.equal(view.node().querySelector('[data-tone="warning"]').textContent, 'Waiting for approval 1');
  await view.click();
  assert.deepEqual([view.opened(), view.asked], ['panel:others', []]);
  await publish([row('s1'), row('s4', { leadWorking: true, awaitingApproval: true, awaitingQuestion: true })]);
  await view.render({ compact: true });
  assert.match(view.node().title, /Needs you 1$/);
});

test('project: its name in a conversation that has one', async (t) => {
  const view = await mount(t, 'project');
  assert.equal(view.node(), null);
  await view.render({ projectLabel: 'mixdog' });
  assert.equal(view.text(), 'mixdog');
  await view.click();
  assert.equal(view.opened(), 'panel:project');
  await view.render({ projectLabel: 'mixdog', compact: true });
  assert.equal(view.text(), '');
  assert.equal(view.node().getAttribute('aria-label'), 'mixdog');
  await view.render({ projectLabel: 'mixdog', sessionId: '' });
  assert.equal(view.node(), null, 'a new task has its own picker');
});

test('cost: the usage ledger’s, whatever the live stats count', async (t) => {
  const asked = [];
  const { invokeCapability } = window.mixdogDesktop;
  t.after(() => Object.assign(window.mixdogDesktop, { invokeCapability }));
  window.mixdogDesktop.invokeCapability = async (request) => {
    asked.push(request);
    const costUsd = request.sessionId === 'ledger-cost' ? 3.4 : 0;
    return { value: { turns: 2, costUsd, costUnpricedTurns: 0, unmeasuredTurns: 0 } };
  };
  await lane('s1', { stats: { costUsd: 9 } });
  const free = await mount(t, 'cost');
  assert.equal(free.node(), null);
  const view = await mount(t, 'cost', { sessionId: 'ledger-cost' });
  assert.deepEqual(
    asked.map(({ capability, sessionId }) => [capability, sessionId]),
    [
      ['getSessionUsage', 's1'],
      ['getSessionUsage', 'ledger-cost'],
    ]
  );
  assert.equal(view.text(), '$3.40');
  assert.equal(view.node().title, '$3.40 est. cost');
  // A limit pressed whose window closed before it had loaded.
  focusQuotaUsage({ provider: 'openai-oauth' });
  await view.click();
  assert.deepEqual([view.opened(), view.asked], ['', [['usage']]]);
  assert.equal(window.localStorage.getItem('mixdog.desktop.usage-surface-mode.v1'), 'tokens');
  assert.equal(peekQuotaFocus(), null, 'the window opens on the token usage');
});

const HOUR = 60 * MINUTE;
const pullRequest = (number, headRefName, more = {}) => ({
  number,
  headRefName,
  baseRefName: 'main',
  url: `https://github.test/pull/${number}`,
  checks: { total: 3, passing: 3, failing: 0, pending: 0 },
  ...more,
});
const ended = (id, at) => ({ id, kind: 'turndone', elapsedMs: SECOND, at });

/** Folders as git and GitHub answer for them, and what GitHub was asked. */
function fakeRepositories(t, folders) {
  const reads = [];
  const opened = [];
  let statuses = 0;
  Object.assign(window.mixdogDesktop, {
    gitStatus: async (cwd) => {
      statuses += 1;
      const { branch, ahead = 0, upstream = true } = folders[cwd];
      return { repository: true, root: cwd, branch, remote: true, upstream, ahead, files: [] };
    },
    openExternal: async (url) => opened.push(url),
    ghPrList: async (cwd) => {
      reads.push(cwd);
      const { prs } = folders[cwd];
      const rows = await (typeof prs === 'function' ? prs() : prs);
      return [
        { key: 'created', label: '', prs: [] },
        { key: 'all', label: '', prs: rows },
      ];
    },
  });
  t.after(() => {
    for (const name of ['gitStatus', 'openExternal', 'ghPrList']) delete window.mixdogDesktop[name];
  });
  const round = () => act(async () => new Promise((resolve) => setImmediate(resolve)));
  const until = async (done, what) => {
    for (let rounds = 0; !done(); rounds += 1) {
      assert.ok(rounds < 200, what);
      await round();
    }
    await round();
  };
  return {
    reads,
    opened,
    round,
    statuses: () => statuses,
    shows: (view, text) => until(() => view.text() === text, `shows ${text}`),
    asked: (count) => until(() => reads.length >= count, `${count} reads`),
    /** Changes the folder and has its status read again. */
    async change(cwd, more) {
      Object.assign(folders[cwd], more);
      const before = statuses;
      await act(async () => window.dispatchEvent(new window.Event('mixdog:git-changed')));
      await until(() => statuses > before, 'the status is read again');
    },
  };
}

test('pull: the branch’s open pull request and its checks', async (t) => {
  const cwd = '/repo/face';
  const pending = { total: 3, passing: 2, failing: 0, pending: 1 };
  const hub = fakeRepositories(t, {
    [cwd]: { branch: 'topic', prs: [pullRequest(1, 'other'), pullRequest(692, 'topic', { checks: pending })] },
  });
  await lane('s1', {});
  const view = await mount(t, 'pull', { projectPath: cwd });
  await hub.shows(view, '#692running');
  assert.equal(view.node().title, 'Pull Request #692 · 1 check pending');
  await view.render({ compact: true });
  assert.equal(view.text(), '#692');
  assert.equal(view.node().querySelector('svg').dataset.tone, 'warning');
  await view.click();
  assert.deepEqual([view.opened(), hub.opened], ['panel:pull', []]);
});

test('pull: GitHub is asked at a push, a branch change and a turn’s end, not at a commit or a turn’s start', async (t) => {
  const cwd = '/repo/moments';
  const hub = fakeRepositories(t, {
    [cwd]: { branch: 'topic', prs: [pullRequest(692, 'topic'), pullRequest(7, 'next')] },
  });
  const before = ended('e1', Date.now() - HOUR);
  await lane('s1', { items: [before] });
  const view = await mount(t, 'pull', { projectPath: cwd });
  await hub.shows(view, '#692passed');
  assert.equal(hub.reads.length, 1);
  await hub.change(cwd, { ahead: 2 });
  assert.equal(hub.reads.length, 1, 'a commit that is not pushed');
  await hub.change(cwd, { ahead: 0 });
  assert.equal(hub.reads.length, 2, 'a push');
  await lane('s1', { busy: true, items: [before] });
  await hub.round();
  assert.equal(hub.reads.length, 2, 'a turn that starts');
  await lane('s1', { busy: false, items: [before, ended('e2', Date.now() + SECOND)] });
  await hub.round();
  assert.equal(hub.reads.length, 3, 'a turn that ended');
  await view.unmount();

  const again = await mount(t, 'pull', { projectPath: cwd });
  await hub.change(cwd, { branch: 'next' });
  await hub.shows(again, '#7passed');
  assert.equal(hub.reads.length, 4, 'another branch');
});

test('pull: a read that failed is an answer until the next moment', async (t) => {
  const cwd = '/repo/failing';
  let failing = true;
  const hub = fakeRepositories(t, {
    [cwd]: {
      branch: 'topic',
      prs: () => {
        if (failing) throw new Error('gh is signed out');
        return [pullRequest(692, 'topic')];
      },
    },
  });
  await lane('s1', { items: [] });
  await lane('s2', { items: [] });
  const view = await mount(t, 'pull', { projectPath: cwd });
  await hub.asked(1);
  assert.equal(view.node(), null);
  await lane('s1', { busy: true, items: [] });
  await mount(t, 'pull', { sessionId: 's2', projectPath: cwd });
  await hub.round();
  assert.equal(hub.reads.length, 1, 'neither a turn’s start nor another pane asks again');
  failing = false;
  await lane('s1', { busy: false, items: [ended('e1', Date.now() + SECOND)] });
  await hub.shows(view, '#692passed');
  failing = true;
  await lane('s1', { busy: false, items: [ended('e2', Date.now() + 2 * SECOND)] });
  await hub.asked(3);
  assert.equal(view.text(), '#692passed', 'and leaves what was known');
});

test('pull: panes and remounts share a folder’s answer, until a turn has ended since', async (t) => {
  const cwd = '/repo/shared';
  const hub = fakeRepositories(t, { [cwd]: { branch: 'topic', prs: [pullRequest(692, 'topic')] } });
  await lane('s1', { items: [ended('e1', Date.now() - 2 * HOUR)] });
  await lane('s2', { items: [ended('e2', Date.now() - HOUR)] });
  const first = await mount(t, 'pull', { projectPath: cwd });
  await hub.shows(first, '#692passed');
  const second = await mount(t, 'pull', { sessionId: 's2', projectPath: cwd });
  await first.unmount();
  const again = await mount(t, 'pull', { projectPath: cwd });
  await hub.round();
  assert.equal(second.painted[0], '#692passed');
  assert.equal(again.painted[0], '#692passed');
  assert.equal(hub.reads.length, 1);
  await lane('s3', { items: [ended('e3', Date.now() + SECOND)] });
  await mount(t, 'pull', { sessionId: 's3', projectPath: cwd });
  await hub.round();
  assert.equal(hub.reads.length, 2, 'a conversation whose turn ended after the answer');
});

test('pull: a folder is watched once, for both forms and every pane, and not at all off screen', async (t) => {
  const cwd = '/repo/watched';
  const hub = fakeRepositories(t, { [cwd]: { branch: 'topic', prs: [pullRequest(692, 'topic')] } });
  const { addEventListener, removeEventListener } = window;
  t.after(() => Object.assign(window, { addEventListener, removeEventListener }));
  let watchers = 0;
  for (const [name, own, step] of [
    ['addEventListener', addEventListener, 1],
    ['removeEventListener', removeEventListener, -1],
  ]) {
    window[name] = (type, ...rest) => {
      if (type === 'mixdog:git-changed') watchers += step;
      return own.call(window, type, ...rest);
    };
  }
  await lane('s1', { items: [ended('e1', Date.now() - HOUR)] });
  const words = await mount(t, 'pull', { projectPath: cwd });
  const figures = await mount(t, 'pull', { projectPath: cwd, compact: true });
  await hub.shows(words, '#692passed');
  await hub.shows(figures, '#692');
  assert.equal(watchers, 1);

  for (const view of [words, figures]) await view.render({ active: false });
  assert.equal(watchers, 0);
  const statuses = hub.statuses();
  await act(async () => window.dispatchEvent(new window.Event('mixdog:git-changed')));
  await lane('s1', { items: [ended('e1', Date.now() - HOUR), ended('e2', Date.now() + SECOND)] });
  await hub.round();
  assert.deepEqual([hub.statuses(), hub.reads.length], [statuses, 1]);

  words.painted.length = 0;
  await words.render();
  assert.equal(words.painted[0], '#692passed', 'what was known stands from the first paint');
  await hub.asked(2);
  assert.ok(hub.statuses() > statuses, 'and is read again');
});

test('pull: what happens during a read is asked for once it is over', async (t) => {
  const cwd = '/repo/slow';
  const answers = [];
  const hub = fakeRepositories(t, {
    [cwd]: { branch: 'topic', prs: () => new Promise((resolve) => answers.push(resolve)) },
  });
  await lane('s1', { items: [] });
  const view = await mount(t, 'pull', { projectPath: cwd });
  await hub.asked(1);
  for (const [index, id] of ['e1', 'e2'].entries())
    await lane('s1', { items: [ended(id, Date.now() + (index + 1) * SECOND)] });
  assert.equal(hub.reads.length, 1);
  answers[0]([]);
  await hub.asked(2);
  answers[1]([pullRequest(692, 'topic')]);
  await hub.shows(view, '#692passed');
  assert.equal(hub.reads.length, 2);
});

test('pull: no folder is shown or asked for with another folder’s status', async (t) => {
  const hub = fakeRepositories(t, {
    '/repo/a': { branch: 'topic', prs: [pullRequest(692, 'topic')] },
    '/repo/b': { branch: 'fix', prs: [pullRequest(9, 'topic'), pullRequest(10, 'fix')] },
    '/repo/c': { branch: '', prs: [pullRequest(11, 'topic')] },
  });
  await lane('s1', {});
  const other = await mount(t, 'pull', { projectPath: '/repo/b' });
  await hub.shows(other, '#10passed');
  const view = await mount(t, 'pull', { projectPath: '/repo/a' });
  await hub.shows(view, '#692passed');
  view.painted.length = 0;
  await view.render({ projectPath: '/repo/b' });
  await hub.round();
  assert.deepEqual(new Set(view.painted), new Set(['#10passed']));
  await view.render({ projectPath: '/repo/a' });
  await view.render({ projectPath: '/repo/c' });
  await hub.round();
  assert.equal(view.node(), null);
  assert.deepEqual(hub.reads, ['/repo/b', '/repo/a']);

  // A conversation not read yet can have a checkout of its own.
  view.painted.length = 0;
  await view.render({ sessionId: 'later', projectPath: '/repo/a' });
  await lane('later', { workspace: { cwd: '/repo/b' } });
  await hub.shows(view, '#10passed');
  assert.deepEqual(new Set(view.painted), new Set(['', '#10passed']));
});

test('open:*: what the pane’s launcher offers, opened for that pane', async (t) => {
  const terminal = await mount(t, 'open:terminal', { projectPath: '/repo' });
  assert.equal(terminal.text(), 'View terminal');
  assert.equal(terminal.node().title, 'Open View terminal');
  await terminal.click();
  assert.deepEqual(terminal.asked, [['view', 'terminal', 'pane-1', '/repo']]);
  await terminal.render({ sessionId: '' });
  assert.equal(terminal.node(), null, 'a new task has no terminal');

  const files = await mount(t, 'open:files');
  assert.equal(files.node(), null, 'no project, no files');
  await files.render({ projectPath: '/repo', compact: true });
  assert.equal(files.text(), '');
  await files.click();
  assert.deepEqual(files.asked, [['view', 'files', 'pane-1', '/repo']]);

  const without = DEFAULT_WORKBENCH_SIDE_VIEW_LAYOUT.right.filter((group) => !group.includes('browser'));
  const moved = await mount(t, 'open:browser', {}, { views: without });
  assert.equal(moved.node(), null, 'a view the launcher does not have');
});

/** The app's schedules as channel-admin answers for them. */
async function publishSchedules(schedules) {
  await act(async () => updateSidebarReference('channelSetup', { schedules }));
}

test('schedule: when the next one runs, a red dot for one that failed, a pulse while one runs', async (t) => {
  t.after(() => act(async () => publishConversationRuns([])));
  t.after(() => publishSchedules([]));
  await publishSchedules([]);
  const view = await mount(t, 'schedule', { sessionId: '' });
  assert.equal(view.node(), null, 'no schedule, nothing to tell');

  const at = (ms) => new Date(Date.now() + ms).toISOString();
  const row = (name, nextFireAt, more = {}) => ({ name, enabled: true, nextFireAt, ...more });
  await publishSchedules([row('weekly', at(200 * HOUR)), row('digest', at(40 * 60_000), { owner: 'gh' })]);
  assert.equal(view.text(), 'in 40 minutes');
  assert.equal(view.node().title, 'Schedules · in 40 minutes digest');
  const dot = () => view.node().querySelector('.composer-readout-dot');
  assert.equal(dot(), null);

  await publishSchedules([row('digest', at(40 * 60_000), { lastSuccessAt: at(-9 * HOUR), lastFailedAt: at(-HOUR) })]);
  assert.ok(dot());
  assert.match(view.node().title, /digest failed$/);
  assert.equal(view.node().querySelector('.composer-island-mark-slot'), null);
  await act(async () =>
    publishConversationRuns([{ id: 'run', working: true, sourceType: 'schedule', sourceName: 'digest' }])
  );
  assert.ok(view.node().querySelector('.composer-island-mark-slot'));

  await publishSchedules([row('paused', at(HOUR), { enabled: false })]);
  assert.equal(view.text(), 'Schedules');
  await view.click();
  assert.equal(view.opened(), 'panel:schedule');
});

test('studio: how many are under way, and a red dot for a failure the Studio shows', () => {
  const entry = (id, status, more = {}, fromSnapshot = false) => ({
    key: id,
    revision: 1,
    fromSnapshot,
    value: { id, status, ...more },
  });
  const ids = (runs) => ({
    generating: runs.generating.map((job) => job.id),
    failed: runs.failed.map((job) => job.id),
  });
  const entries = [
    entry('a', 'running', { progress: 40 }),
    entry('b', 'queued'),
    entry('c', 'done'),
    entry('d', 'failed'),
    entry('e', 'failed', {}, true),
    entry('f', 'failed', { recovered: true }, true),
    entry('g', 'failed'),
    { key: 'h', revision: 1, value: null },
  ];
  assert.deepEqual(ids(studioRuns(entries, new Set(['g']))), { generating: ['a', 'b'], failed: ['d', 'f'] });
  const face = (props) => renderToStaticMarkup(h(StudioValue, { compact: false, generating: 0, ...props }));
  assert.match(face({ generating: 2 }), /Generating .*2.*composer-island-mark-slot/);
  assert.doesNotMatch(face({ generating: 2 }), /composer-readout-dot/);
  assert.match(face({ failed: true }), /^<span>Studio<\/span><span class="composer-readout-dot"/);
  assert.match(
    face({ generating: 2, compact: true }),
    /^<span class="composer-element-words"><span class="composer-island-seg-count">2</
  );
});
