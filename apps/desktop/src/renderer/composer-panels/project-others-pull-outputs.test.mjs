import assert from 'node:assert/strict';
import test from 'node:test';
import { dialogTitled, rowTitled } from '../test-support/parts.mjs';
import { installTestDom } from '../test-support/test-dom.mjs';

const { restore } = installTestDom(null, {
  jsdom: { pretendToBeVisual: true },
  expose: ['navigator', 'Node', 'Element', 'HTMLElement', 'Event', 'CustomEvent', 'MouseEvent', 'MutationObserver'],
});
test.after(() => restore());
window.matchMedia = () => ({ matches: false, addEventListener() {}, removeEventListener() {} });
globalThis.getComputedStyle = window.getComputedStyle.bind(window);
window.mixdogDesktop = {};

const { default: React, act } = await import('react');
const { createRoot } = await import('react-dom/client');
const { markPartialCatalog } = await import('../../shared/session-catalog.ts');
const { OPEN_TASK_SESSION_EVENT } = await import('../agent-task-events.ts');
const { useSessionCatalog } = await import('../app-session-catalog.ts');
const { publishConversationRuns } = await import('../conversation-run-store.ts');
const { publishCatalogApprovalSessions } = await import('../session-catalog-approvals.ts');
const { publishSessionGlances } = await import('../session-glance-store.ts');
const { defaultSessionLaneStore } = await import('../session-lane-store.ts');
const { updateSidebarReference } = await import('../sidebar-reference-cache.ts');
const { applyVisualizeEvent, onVisualizeRevealRequested, setVisualizePanelOnScreen } = await import(
  '../visualize-store.ts'
);
const { default: OthersPanel } = await import('./others.tsx');
const { default: OutputsPanel } = await import('./outputs.tsx');
const { default: ProjectPanel } = await import('./project.tsx');
const { default: PullPanel } = await import('./pull.tsx');
const h = React.createElement;
const MINUTE = 60_000;

/** A panel in the island's frame, over the host `api`. */
async function open(t, Panel, props = {}, api = {}) {
  window.mixdogDesktop = api;
  const host = document.createElement('main');
  document.body.append(host);
  const root = createRoot(host);
  let closed = 0;
  const given = {
    sessionId: 's1',
    projectPath: '',
    projectLabel: '',
    readOnly: false,
    close: () => {
      closed += 1;
    },
    ...props,
  };
  const render = (more = {}) =>
    act(async () =>
      root.render(h('section', { className: 'composer-island-panel', tabIndex: -1 }, h(Panel, { ...given, ...more })))
    );
  t.after(async () => {
    await act(async () => root.unmount());
    host.remove();
    defaultSessionLaneStore.clear();
    window.mixdogDesktop = {};
  });
  await render();
  const all = (selector) => [...host.querySelectorAll(selector)];
  const buttons = () => all('button:not(.composer-island-close)');
  return {
    all,
    render,
    closed: () => closed,
    head: () => host.querySelector('.composer-island-tab').textContent,
    meta: () => host.querySelector('.composer-island-phead-meta')?.textContent ?? '',
    body: () => host.querySelector('.composer-island-pbody'),
    buttons,
    press: (text) =>
      act(async () => {
        const button = buttons().find((each) => (each.getAttribute('aria-label') ?? each.textContent).startsWith(text));
        assert.ok(button, `a button for ${text}`);
        button.click();
      }),
    async key(key) {
      await act(async () =>
        document.activeElement.dispatchEvent(
          new window.KeyboardEvent('keydown', { key, bubbles: true, cancelable: true })
        )
      );
      return document.activeElement;
    },
  };
}

const lane = (sessionId, fields) =>
  act(async () =>
    defaultSessionLaneStore.apply({ sessionId, frameSource: 'live', snapshot: { sessionId, ...fields } })
  );

const PROJECTS = [
  { path: 'C:\\work\\mixdog', name: 'mixdog' },
  { path: 'C:\\work\\homepage', name: 'homepage', alias: 'Homepage' },
  { path: 'C:\\work\\notes', name: 'notes' },
];
const listProjects = (projects) => act(async () => updateSidebarReference('projects', projects));

/* ── Other conversations ── */

const conversation = (id, title, more = {}) => ({
  id,
  title,
  preview: title,
  classification: 'task',
  archived: false,
  updatedAt: 1,
  messageCount: 1,
  cwd: '',
  projectPath: null,
  ...more,
});
const publish = (rows) =>
  act(async () => {
    publishSessionGlances(rows);
    publishConversationRuns(rows);
    publishCatalogApprovalSessions(rows);
  });

/** A window's catalog over its host, which lists `rows`; without a startup cache, as in a conversation's own window. */
async function catalog(t, rows, startupCache = false) {
  const listeners = new Set();
  const api = {
    listSessions: async () => rows,
    subscribeSessions(listener) {
      listeners.add(listener);
      return () => listeners.delete(listener);
    },
  };
  window.mixdogDesktop = api;
  let held;
  const Owner = () => {
    held = useSessionCatalog(() => {}, undefined, undefined, startupCache);
    return null;
  };
  const root = createRoot(document.createElement('div'));
  await act(async () => root.render(h(Owner)));
  t.after(async () => {
    await act(async () => held.setSessions([]));
    await publish([]);
    await act(async () => root.unmount());
  });
  return {
    api,
    listeners,
    refresh: () => act(async () => held.refreshSessions()),
    push: (next) =>
      act(async () => {
        for (const listener of listeners) listener(next);
      }),
  };
}
const rowTexts = (panel) => panel.all('.agent-pool-row').map((row) => row.textContent);

test('others: those that wait for the user first, then those at work, each with its project and its state', async (t) => {
  const rows = [
    conversation('s1', 'This one', { leadWorking: true }),
    conversation('s2', 'Release notes', { leadWorking: true, cwd: 'C:/work/homepage/docs' }),
    conversation('s3', 'Tidy up', { agentWorking: true }),
    conversation('s4', 'Login', { leadWorking: true, awaitingApproval: true, projectPath: 'c:/work/mixdog' }),
    conversation('s5', 'Naming', { awaitingApproval: true, awaitingQuestion: true }),
    conversation('s6', 'Resting'),
  ];
  const held = await catalog(t, rows);
  await held.refresh();
  const panel = await open(t, OthersPanel, {}, held.api);
  await listProjects(PROJECTS);
  assert.equal(panel.head(), 'Other conversations4');
  assert.equal(panel.all('.composer-island-tab .composer-island-attention').length, 1);
  assert.deepEqual(rowTexts(panel), [
    'Loginmixdog·Waiting for approval',
    'NamingWaiting for your answer',
    'Release notesHomepage·In progress',
    'Tidy upIn progress',
  ]);
  assert.deepEqual(
    panel.all('.agent-activity-elapsed').map((state) => state.dataset.state),
    ['needs-user', 'needs-user', 'running', 'running']
  );

  const moved = conversation('s3', 'Tidy up', { agentWorking: true, projectPath: 'C:/work/notes' });
  await held.push(rows.map((row) => (row.id === 's3' ? moved : row)));
  assert.equal(rowTexts(panel).at(-1), 'Tidy upnotes·In progress');

  await held.push([moved]);
  assert.equal(panel.head(), 'Other conversations1');
  assert.equal(panel.all('.composer-island-tab .composer-island-pulse').length, 1);
  await held.push([]);
  assert.equal(panel.head(), 'Other conversations');
  assert.equal(panel.body().textContent, 'No other conversation is in progress.');
});

test("others: a conversation's own window and the phone's stored list name the projects, with no startup cache", async (t) => {
  const rows = [conversation('s2', 'Release notes', { leadWorking: true, projectPath: 'C:/work/notes' })];
  for (const [where, startupCache, arrive] of [
    ['own window', false, (held) => held.refresh()],
    ['phone', true, (held) => held.push(markPartialCatalog([...rows]))],
  ]) {
    await t.test(where, async (t) => {
      const held = await catalog(t, rows, startupCache);
      await arrive(held);
      const panel = await open(t, OthersPanel, {}, held.api);
      await listProjects(PROJECTS);
      assert.deepEqual(rowTexts(panel), ['Release notesnotes·In progress']);
      assert.equal(held.listeners.size, 1, 'the panel subscribes to no list of its own');
    });
  }
});

test('others: a catalog that changes nothing shown renders nothing again', async (t) => {
  const rows = [
    conversation('s2', 'Release notes', { leadWorking: true, projectPath: 'C:/work/notes' }),
    conversation('s3', 'Resting'),
  ];
  const held = await catalog(t, rows);
  await held.refresh();
  let commits = 0;
  const onRender = () => {
    commits += 1;
  };
  const Counted = (props) => h(React.Profiler, { id: 'others', onRender }, h(OthersPanel, props));
  const panel = await open(t, Counted, {}, held.api);
  await listProjects(PROJECTS);
  commits = 0;
  const [working, resting] = rows;
  await held.push([{ ...working, updatedAt: 2, messageCount: 2 }, resting]);
  await held.push([
    { ...working, updatedAt: 3 },
    { ...resting, projectPath: 'C:/work/mixdog' },
  ]);
  assert.equal(commits, 0);
  await held.push([{ ...working, projectPath: 'C:/work/mixdog' }, resting]);
  assert.deepEqual([commits, rowTexts(panel)], [1, ['Release notesmixdog·In progress']]);
});

test('others: a press opens the conversation as the Sessions list does and closes the panel', async (t) => {
  t.after(() => publish([]));
  await publish([conversation('s2', 'Release notes', { leadWorking: true })]);
  const asked = [];
  const listen = (event) => asked.push(event.detail.sessionId);
  window.addEventListener(OPEN_TASK_SESSION_EVENT, listen);
  t.after(() => window.removeEventListener(OPEN_TASK_SESSION_EVENT, listen));
  const panel = await open(t, OthersPanel, { readOnly: true });
  await panel.press('Release notes');
  assert.deepEqual([asked, panel.closed()], [[], 0], 'nothing without the link');
  await panel.render({ readOnly: false });
  await panel.press('Release notes');
  assert.deepEqual([asked, panel.closed()], [['s2'], 1]);
});

/* ── Outputs ── */

const PNG = 'data:image/png;base64,iVBORw0KGgo=';
const output = (id, more = {}) => ({
  id,
  label: id,
  revision: 0,
  panes: [{ kind: 'html', label: id, target: `design/${id}.html`, url: `x://${id}` }],
  ...more,
});
const showOutputs = (sessionId, tabs, active = null) =>
  act(async () => applyVisualizeEvent({ sessionId, state: { sessionId, tabs, active } }));

test('outputs: newest first with version, picture and age; a deleted one says so', async (t) => {
  const at = Date.now();
  const versions = (...ages) => ages.map((age, index) => ({ n: index + 1, at: at - age }));
  await showOutputs('out-1', [
    output('mockup', { versions: versions(9 * MINUTE, 4 * MINUTE), version: null, thumbnail: PNG }),
    output('chart', { versions: versions(2 * MINUTE, 0), version: null, missing: true, thumbnail: PNG }),
  ]);
  const panel = await open(t, OutputsPanel, { sessionId: 'out-1' });
  assert.equal(panel.head(), 'Outputs2');
  assert.deepEqual(rowTexts(panel), ['chartv2Deleted', 'mockupv24m ago']);
  assert.deepEqual(
    panel.all('img').map((image) => image.closest('li').querySelector('b').textContent),
    ['mockup']
  );
  assert.equal(panel.all('.agent-pool-row')[1].title, 'mockup\ndesign/mockup.html');
  assert.equal(panel.all('[data-state="failed"]').length, 1);
  await showOutputs('out-1', []);
  assert.equal(panel.body().textContent, 'Results the agent shows will appear here.');
});

test('outputs: a press opens it in the side panel, its X closes its tab, and the one on screen is marked', async (t) => {
  const commands = [];
  const revealed = [];
  t.after(onVisualizeRevealRequested((sessionId) => revealed.push(sessionId)));
  await showOutputs('out-2', [output('a'), output('b')], 'a');
  const api = { visualizeCommand: async (command) => commands.push(command) };
  const panel = await open(t, OutputsPanel, { sessionId: 'out-2', readOnly: true }, api);
  assert.ok(panel.buttons().every((button) => button.disabled));
  await panel.render({ readOnly: false });
  await panel.press('Close tab: b');
  assert.deepEqual(commands, [{ sessionId: 'out-2', tabId: 'b', action: 'close' }]);
  assert.deepEqual([revealed, panel.closed()], [[], 0]);
  const marked = () => panel.all('[aria-current]').map((row) => row.textContent);
  assert.deepEqual(marked(), []);
  await act(async () => setVisualizePanelOnScreen('out-2', true));
  assert.deepEqual(marked(), ['a']);
  await act(async () => setVisualizePanelOnScreen('out-2', false));
  await panel.press('b');
  assert.deepEqual([revealed, panel.closed()], [['out-2'], 1]);
});

/* ── Pull request ── */

/** A folder on `topic` whose open pull requests are `prs`. */
function repository(prs) {
  const opened = [];
  return {
    opened,
    openExternal: async (url) => opened.push(url),
    gitStatus: async (cwd) => ({
      repository: true,
      root: cwd,
      branch: 'topic',
      remote: true,
      upstream: true,
      ahead: 0,
      files: [],
    }),
    ghPrList: async () => [{ key: 'all', label: '', prs: prs() }],
  };
}
const pullRequest = (more = {}) => ({
  number: 692,
  title: 'Sign in with a passkey',
  headRefName: 'topic',
  baseRefName: 'main',
  state: 'OPEN',
  isDraft: false,
  url: 'https://github.test/pull/692',
  updatedAt: new Date(Date.now() - 3 * MINUTE).toISOString(),
  reviewDecision: 'REVIEW_REQUIRED',
  checks: { total: 6, passing: 4, pending: 1, failing: 1 },
  ...more,
});
const until = async (done, what) => {
  for (let rounds = 0; !done(); rounds += 1) {
    assert.ok(rounds < 200, what);
    await act(async () => new Promise((resolve) => setImmediate(resolve)));
  }
};
const lines = (panel) =>
  panel.all('.turn-review-files-row').map((row) => row.textContent.replaceAll('\u00a0', ' ').replaceAll(/\s+/g, ' '));

test('pull: its title, branches, the checks counted and the review; a press opens GitHub', async (t) => {
  await lane('s1', {});
  const api = repository(() => [pullRequest({ number: 9, headRefName: 'other' }), pullRequest()]);
  const panel = await open(t, PullPanel, { projectPath: '/repo/pull', readOnly: true }, api);
  await until(() => lines(panel).length > 0, 'the pull request shows');
  assert.deepEqual([panel.head(), panel.meta()], ['Pull request#692', 'Open']);
  const [title, ...rest] = lines(panel);
  assert.match(title, /^Sign in with a passkey3m ago$/);
  assert.deepEqual(rest, ['topic → main', 'ChecksPassed 4 Running 1 Failed 1', 'Review statusReview required']);
  await panel.press('Checks');
  assert.deepEqual([api.opened, panel.closed()], [[], 0], 'nothing without the link');
  await panel.render({ readOnly: false });
  await panel.press('Checks');
  assert.deepEqual([api.opened, panel.closed()], [['https://github.test/pull/692'], 1]);
});

test('pull: no checks and no review are not made up, and one that is gone is said to be', async (t) => {
  let prs = [
    pullRequest({ isDraft: true, reviewDecision: '', checks: { total: 0, passing: 0, pending: 0, failing: 0 } }),
  ];
  await lane('s1', { items: [] });
  const panel = await open(
    t,
    PullPanel,
    { projectPath: '/repo/merged' },
    repository(() => prs)
  );
  await until(() => lines(panel).length > 0, 'the pull request shows');
  assert.equal(panel.meta(), 'Draft');
  assert.deepEqual(lines(panel).slice(2), ['ChecksNo checks reported']);
  prs = [];
  await lane('s1', { items: [{ id: 'e1', kind: 'turndone', elapsedMs: 1, at: Date.now() + 1_000 }] });
  await until(() => lines(panel).length === 0, 'the pull request goes');
  assert.deepEqual([panel.head(), panel.meta()], ['Pull request', '']);
  assert.equal(panel.body().textContent, 'This branch has no open pull request.');
});

/* ── Project ── */

const HERE = { projectPath: 'c:/work/mixdog', projectLabel: 'mixdog' };
/** The panel in a window whose app knows PROJECTS. */
async function openProject(t, props, api) {
  const panel = await open(
    t,
    ProjectPanel,
    { ...HERE, ...props },
    { invokeCapability: async () => ({ value: null }), ...api }
  );
  await listProjects(PROJECTS);
  return panel;
}
const choices = (panel) => panel.all('.branch-menu-item').map((row) => row.textContent);

test('project: the current one, the others and none, narrowed by the search', async (t) => {
  const panel = await openProject(t);
  assert.deepEqual([panel.head(), panel.meta()], ['Project', 'mixdog']);
  assert.deepEqual(choices(panel), ['mixdog', 'Homepage', 'notes', 'No project', 'New project…']);
  assert.equal(panel.all('.branch-menu-label')[0].textContent, 'Other projects2');
  assert.equal(panel.all('[aria-current="true"]')[0].textContent, 'mixdog');
  assert.equal(panel.all('.composer-island-foot-meta')[0].textContent, 'C:\\work\\mixdog');

  const search = async (text) => {
    const [input] = panel.all('input');
    await act(async () => {
      Object.getOwnPropertyDescriptor(window.HTMLInputElement.prototype, 'value').set.call(input, text);
      input.dispatchEvent(new window.Event('input', { bubbles: true }));
    });
  };
  await search(' HOME');
  assert.deepEqual([choices(panel), panel.all('.branch-menu-label').length], [['Homepage'], 0]);
  await search('zzz');
  assert.equal(panel.all('.branch-menu-list')[0].textContent, 'No results');
  await search('');
  assert.equal(choices(panel).length, 5);
  await panel.press('mixdog');
  assert.equal(panel.closed(), 1, 'the current one only closes the panel');
});

test('project: an idle conversation moves at once, and a refusal leaves the panel open', async (t) => {
  const moves = [];
  let refuse = false;
  const setSessionProject = async (...move) => {
    moves.push(move);
    if (refuse) throw new Error('refused');
  };
  await lane('s1', { busy: false });
  const panel = await openProject(t, { readOnly: true }, { setSessionProject });
  await panel.press('Homepage');
  assert.deepEqual([moves, panel.closed()], [[], 0], 'nothing without the link');
  await panel.render({ readOnly: false });
  refuse = true;
  await panel.press('notes');
  assert.equal(panel.closed(), 0);
  refuse = false;
  await panel.press('No project');
  assert.deepEqual(moves, [
    ['s1', 'C:\\work\\notes'],
    ['s1', ''],
  ]);
  assert.equal(panel.closed(), 1);
});

test('project: during a turn the pick waits for its end, can be called off, and says why it failed', async (t) => {
  const moves = [];
  const workspace = (more) => lane('s1', { busy: true, workspace: more });
  await workspace({});
  const panel = await openProject(
    t,
    {},
    {
      setSessionProject: async (sessionId, projectPath) => {
        moves.push([sessionId, projectPath]);
        if (projectPath !== PROJECTS[0].path) await workspace({ pendingProjectMove: { projectPath, requestedAt: 1 } });
        else await workspace({});
      },
    }
  );
  await panel.press('Homepage');
  assert.equal(panel.closed(), 0);
  assert.equal(choices(panel)[1], 'HomepageMoves after this turn');
  await panel.press('Cancel move');
  assert.deepEqual(moves.at(-1), ['s1', 'C:\\work\\mixdog']);
  assert.equal(choices(panel)[1], 'Homepage');
  assert.ok(!panel.buttons().some((button) => button.textContent === 'Cancel move'));

  // A change of the workspace alone reaches the readers with the next frame.
  const heard = new Promise((resolve) => t.after(defaultSessionLaneStore.subscribe('s1', resolve)));
  await workspace({ projectMoveFailed: { projectPath: PROJECTS[1].path, message: 'The worktree is in use.', at: 1 } });
  await act(async () => heard);
  assert.equal(panel.all('.branch-menu-notice')[0].textContent, 'The worktree is in use.');
});

test('project: a move is asked for once, however often it is pressed before its answer', async (t) => {
  const moves = [];
  const answers = [];
  const setSessionProject = (_sessionId, projectPath) => {
    moves.push(projectPath);
    return new Promise((resolve) => answers.push(resolve));
  };
  const pendingProjectMove = { projectPath: PROJECTS[1].path, requestedAt: 1 };
  await lane('s1', { busy: true, workspace: { pendingProjectMove } });
  const panel = await openProject(t, {}, { setSessionProject });
  const rowOf = (text) => panel.buttons().find((button) => button.textContent.startsWith(text));
  const locked = (text) => rowOf(text).matches(':disabled, [aria-disabled="true"]');
  const pressAtOnce = (...texts) =>
    act(async () => {
      for (const button of texts.map(rowOf)) button.click();
    });
  const answer = () => act(async () => answers.pop()());

  await pressAtOnce('notes', 'notes', 'No project', 'Cancel move');
  assert.deepEqual(moves.splice(0), ['C:\\work\\notes']);
  for (const text of ['Homepage', 'notes', 'No project', 'New project…', 'Cancel move']) assert.ok(locked(text), text);
  await answer();
  assert.ok(!locked('notes') && !locked('Cancel move'), 'the answer unlocks them');
  await pressAtOnce('Cancel move', 'Cancel move');
  assert.deepEqual(moves, ['C:\\work\\mixdog']);
  await answer();
});

test('project: a folder that is gone is said to be, from one read as the panel opens', async (t) => {
  const reads = [];
  const answer = (code) => async (path) => {
    reads.push(path);
    throw Object.assign(new Error(code), { code });
  };
  const notices = (panel) => panel.all('.branch-menu-notice').map((notice) => notice.textContent);
  const gone = await openProject(t, {}, { listProjectDir: answer('ENOENT') });
  assert.deepEqual(notices(gone), ['The project folder no longer exists.']);
  await gone.render();
  assert.deepEqual(reads, ['C:\\work\\mixdog']);
  const removed = await openProject(
    t,
    { projectPath: 'D:/old', projectLabel: 'old' },
    { listProjectDir: answer('PROJECT_UNAVAILABLE') }
  );
  assert.deepEqual(notices(removed), ['This project is no longer available.']);
  assert.deepEqual([removed.meta(), choices(removed)[0]], ['old', 'old']);
  const refused = await openProject(t, {}, { listProjectDir: answer('EACCES') });
  assert.deepEqual(notices(refused), [], 'a folder that cannot be read is not gone');
});

test('project: a new one is added in the app’s own dialog and takes the conversation', async (t) => {
  const asked = [];
  const note =
    (name) =>
    async (...args) =>
      void asked.push([name, ...args]);
  const panel = await openProject(
    t,
    {},
    {
      chooseProject: async () => 'D:\\work\\shop',
      addProject: note('add'),
      renameProject: note('rename'),
      setSessionProject: note('move'),
    }
  );
  await panel.press('New project…');
  assert.equal(panel.closed(), 1);
  const dialog = () => dialogTitled('Add project');
  await until(dialog, 'the dialog opens');
  const press = (text) =>
    act(async () => [...dialog().querySelectorAll('button')].find((button) => button.textContent === text).click());
  await press('Browse…');
  assert.equal(rowTitled('Folder', dialog()).querySelector('input').value, 'D:\\work\\shop');
  await press('Add');
  await until(() => !dialog(), 'the dialog closes');
  assert.deepEqual(asked, [
    ['add', 'D:\\work\\shop'],
    ['rename', 'D:\\work\\shop', 'shop'],
    ['move', 's1', 'D:\\work\\shop'],
  ]);
});

test('Up and Down go round the search and the rows, from the panel itself too', async (t) => {
  const panel = await openProject(t);
  const at = async (key) => {
    const focused = await panel.key(key);
    return focused.getAttribute('aria-label') ?? focused.textContent;
  };
  panel.all('input')[0].closest('section').focus();
  assert.equal(await at('ArrowDown'), 'Search projects');
  assert.equal(await at('ArrowDown'), 'mixdog');
  assert.equal(await at('ArrowUp'), 'Search projects');
  assert.equal(await at('ArrowUp'), 'New project…');
  assert.equal(await at('ArrowDown'), 'Search projects');
});
