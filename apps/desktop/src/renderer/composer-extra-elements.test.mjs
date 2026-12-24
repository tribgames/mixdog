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
const { COMPOSER_EXTRA_ELEMENTS } = await import('./composer-extra-elements.tsx');
const { ComposerElementActionsProvider } = await import('./composer-element-actions.ts');
const { publishConversationRuns } = await import('./conversation-run-store.ts');
const { PaneKeyContext } = await import('./pane-key-context.ts');
const { publishCatalogApprovalSessions } = await import('./session-catalog-approvals.ts');
const { defaultSessionLaneStore } = await import('./session-lane-store.ts');
const { DEFAULT_WORKBENCH_SIDE_VIEW_LAYOUT } = await import('./side-view-groups.ts');
const { SideViewArrangementProvider } = await import('./side-view-title.tsx');
const { applyVisualizeEvent, onVisualizeRevealRequested, visualizeStateFor } = await import('./visualize-store.ts');

const NOW = 1_800_000_000_000;
const SECOND = 1_000;
const MINUTE = 60 * SECOND;
const h = React.createElement;

const descriptors = new Map(
  ['terminal', 'browser', 'files', 'visualize'].map((id) => [id, { id, label: `View ${id}`, icon: () => h('svg') }])
);

/** The element `id` in a pane of the app's shell, with what its clicks asked for. */
async function mount(t, id, props = {}, { arrangement = { layout: DEFAULT_WORKBENCH_SIDE_VIEW_LAYOUT } } = {}) {
  const asked = [];
  const actions = {
    openView: (...args) => asked.push(['view', ...args]),
    openSessions: () => asked.push(['sessions']),
    openUsage: () => asked.push(['usage']),
  };
  const host = document.createElement('main');
  document.body.append(host);
  const root = createRoot(host);
  t.after(async () => {
    await act(async () => root.unmount());
    host.remove();
    defaultSessionLaneStore.clear();
  });
  const Element = COMPOSER_EXTRA_ELEMENTS[id];
  function Beside() {
    return h('i');
  }
  const render = (more = {}) =>
    act(async () =>
      root.render(
        h(
          ComposerElementActionsProvider,
          { value: actions },
          h(
            SideViewArrangementProvider,
            { value: arrangement && { ...arrangement, descriptors } },
            h(
              PaneKeyContext.Provider,
              { value: 'pane-1' },
              h(Element, { compact: false, sessionId: 's1', projectPath: '', projectLabel: '', ...props, ...more }),
              h(Beside)
            )
          )
        )
      )
    );
  await render();
  return {
    asked,
    render,
    node: () => host.querySelector('.composer-element'),
    text: () => host.querySelector('.composer-element')?.textContent ?? null,
    click: () => act(async () => host.querySelector('button.composer-element').click()),
  };
}

const lane = (sessionId, fields) =>
  act(async () =>
    defaultSessionLaneStore.apply({ sessionId, frameSource: 'live', snapshot: { sessionId, ...fields } })
  );

test('outputs: how many the conversation shows, and a click brings the one in front to the panel', async (t) => {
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
  const revealed = [];
  t.after(onVisualizeRevealRequested((sessionId) => revealed.push(sessionId)));
  await view.click();
  assert.deepEqual(revealed, ['outputs-1']);
  assert.equal(visualizeStateFor('outputs-1').active, 'a');
  await view.render({ compact: true });
  assert.equal(view.text(), '2');
  assert.equal(view.node().getAttribute('aria-label'), 'Outputs 2');
});

test('time: the running turn counts by itself, stands while it waits on the person, then keeps its length', async (t) => {
  t.mock.timers.enable({ apis: ['setTimeout', 'setInterval', 'Date'], now: NOW });
  const names = ['setTimeout', 'clearTimeout', 'setInterval', 'clearInterval'];
  const previous = names.map((name) => window[name]);
  for (const name of names) window[name] = globalThis[name];
  t.after(() => Object.assign(window, Object.fromEntries(names.map((name, index) => [name, previous[index]]))));
  const pass = (ms) => act(async () => t.mock.timers.tick(ms));

  const view = await mount(t, 'time');
  assert.equal(view.node(), null, 'a conversation with no turn has no time');
  const end = (id, elapsedMs) => ({ id, kind: 'turndone', elapsedMs });
  await lane('s1', { busy: false, items: [end('e1', 125_400)] });
  assert.equal(view.text(), '2m 5s');
  assert.equal(view.node().title, 'Worked for 2m 5s');

  // Sent, and no phase yet: the last length stands until the turn names its start.
  await lane('s1', { busy: true, spinner: null, items: [end('e1', 125_400)] });
  assert.equal(view.text(), '2m 5s');
  const spinner = { active: true, mode: 'responding', startedAt: NOW - 58 * SECOND };
  await lane('s1', { busy: true, spinner, items: [end('e1', 125_400)] });
  assert.equal(view.text(), '58s');
  assert.equal(view.node().getAttribute('role'), 'timer');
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
  assert.deepEqual(view.asked, [['sessions']]);
  await publish([row('s1'), row('s4', { leadWorking: true, awaitingApproval: true, awaitingQuestion: true })]);
  await view.render({ compact: true });
  assert.match(view.node().title, /Needs you 1$/);
});

test('project: its name in a conversation that has one, and no button', async (t) => {
  const view = await mount(t, 'project');
  assert.equal(view.node(), null);
  await view.render({ projectLabel: 'mixdog' });
  assert.equal(view.text(), 'mixdog');
  assert.equal(view.node().tagName, 'SPAN');
  await view.render({ projectLabel: 'mixdog', compact: true });
  assert.equal(view.text(), '');
  assert.equal(view.node().getAttribute('aria-label'), 'mixdog');
  await view.render({ projectLabel: 'mixdog', sessionId: '' });
  assert.equal(view.node(), null, 'a new task has its own picker');
});

test('cost: the estimate the conversation carries', async (t) => {
  const view = await mount(t, 'cost');
  await lane('s1', { stats: { costUsd: 0 } });
  assert.equal(view.node(), null);
  // A change of the stats alone reaches the readers with the next frame.
  const heard = new Promise((resolve) => t.after(defaultSessionLaneStore.subscribe('s1', resolve)));
  await lane('s1', { stats: { costUsd: 3.4 } });
  await act(async () => heard);
  assert.equal(view.text(), '$3.40');
  assert.equal(view.node().title, '$3.40 est. cost');
  await view.click();
  assert.deepEqual(view.asked, [['usage']]);
});

test('pull: the branch’s open pull request, read again when a turn ends and by no clock', async (t) => {
  const reads = [];
  const opened = [];
  let checks = { total: 3, passing: 2, failing: 0, pending: 1 };
  const pull = (number, headRefName, baseRefName) => ({
    number,
    headRefName,
    baseRefName,
    url: `https://github.test/pull/${number}`,
    checks,
  });
  Object.assign(window.mixdogDesktop, {
    gitStatus: async (cwd) => ({
      repository: true,
      root: cwd,
      branch: 'topic',
      remote: true,
      upstream: true,
      ahead: 0,
      files: [],
    }),
    openExternal: async (url) => opened.push(url),
    ghPrList: async (cwd) => {
      reads.push(cwd);
      if (!checks) throw new Error('gh is signed out');
      return [
        { key: 'created', label: '', prs: [] },
        { key: 'all', label: '', prs: [pull(1, 'other', 'main'), pull(692, 'topic', 'main')] },
      ];
    },
  });
  t.after(() => {
    for (const name of ['gitStatus', 'openExternal', 'ghPrList']) delete window.mixdogDesktop[name];
  });
  const shows = async (text) => {
    for (let round = 0; view.text() !== text && round < 200; round += 1) {
      await act(async () => new Promise((resolve) => setImmediate(resolve)));
    }
    assert.equal(view.text(), text);
  };
  const view = await mount(t, 'pull', { projectPath: '/repo/pull' });
  await lane('s1', { busy: true });
  await shows('#692running');
  assert.equal(view.node().title, 'Pull Request #692 · 1 check pending');
  assert.deepEqual(reads, ['/repo/pull']);

  checks = { total: 3, passing: 3, failing: 0, pending: 0 };
  await lane('s1', { busy: false });
  await shows('#692passed');
  assert.equal(reads.length, 2);
  await lane('s1', { busy: true });
  assert.equal(reads.length, 2, 'a turn that starts asks nothing');

  checks = null;
  await lane('s1', { busy: false });
  assert.equal(reads.length, 3);
  await view.render({ compact: true });
  assert.equal(view.text(), '#692', 'a failed read leaves what was known');
  assert.equal(view.node().querySelector('svg').dataset.tone, 'success');
  await view.click();
  assert.deepEqual(opened, ['https://github.test/pull/692']);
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

  const phone = await mount(t, 'open:browser', {}, { arrangement: null });
  assert.equal(phone.node(), null, 'a surface with no side panel');
});
