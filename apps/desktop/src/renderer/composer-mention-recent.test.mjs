import assert from 'node:assert/strict';
import test from 'node:test';
import { installTestDom } from './test-support/test-dom.mjs';
import { waitFor } from './test-support/wait-for.mjs';

const { restore } = installTestDom(null, {
  html: '<!doctype html><body><main></main></body>',
  jsdom: { pretendToBeVisual: true },
  expose: ['navigator', 'Node', 'Element', 'HTMLElement', 'MutationObserver', 'sessionStorage'],
  globals: {
    ResizeObserver: class {
      observe() {}
      unobserve() {}
      disconnect() {}
    },
  },
});
test.after(() => restore());
window.matchMedia = () => ({ matches: false, addEventListener() {}, removeEventListener() {} });
window.HTMLElement.prototype.scrollIntoView = () => {};

const { default: React, act } = await import('react');
const { createRoot } = await import('react-dom/client');
const { changedFilePaths } = await import('./composer-mention-rows.ts');
const { Composer } = await import('./Composer.tsx');

const PROJECT = 'C:/project/app';
const OTHER = 'C:/other';

test('changed files: git paths are root-relative, made project-relative; outside and deleted ones are dropped', () => {
  const status = {
    repository: true,
    root: 'C:\\project',
    files: [
      { path: 'app/src/changed.ts', index: ' ', worktree: 'M' },
      { path: 'app/new.txt', index: '?', worktree: '?', untracked: true },
      { path: 'app/gone.ts', index: ' ', worktree: 'D' },
      { path: 'app/staged-gone.ts', index: 'D', worktree: ' ' },
      { path: 'outside/skip.ts', index: ' ', worktree: 'M' },
      { path: 'application/skip.ts', index: ' ', worktree: 'M' },
    ],
  };
  assert.deepEqual(changedFilePaths(status, PROJECT), ['src/changed.ts', 'new.txt']);
  assert.deepEqual(changedFilePaths({ ...status, repository: false }, PROJECT), []);
  assert.deepEqual(changedFilePaths(null, PROJECT), []);
});

let scopeCounter = 0;
/** A mounted Composer whose palette searches, git reads and stats are all
 *  driven by the test. */
async function mountComposer(t, { projectScope = PROJECT, userMessages = [], api = {} } = {}) {
  const pending = new Map();
  const gitResolvers = new Map();
  window.mixdogDesktop = {
    invokeCapability: async (request) =>
      request.capability === 'getVoiceStatus' ? { value: { installed: false } } : { value: { skills: [] } },
    readCapabilities: async () => [{ ok: true, value: { skills: [] } }],
    searchProjectFiles: (project, query) => new Promise((resolve) => pending.set(`${project}|${query}`, resolve)),
    rendererDiagnostic() {},
    ...api,
  };
  const host = document.createElement('div');
  document.body.append(host);
  const root = createRoot(host);
  t.after(async () => {
    await act(async () => root.unmount());
    host.remove();
  });
  const scope = `recent-test-${scopeCounter++}`;
  const render = (overrides = {}) =>
    act(async () =>
      root.render(
        React.createElement(Composer, {
          turnBusy: false,
          commandBusy: false,
          transitioning: false,
          focusRequest: 0,
          historyScope: scope,
          identityScope: scope,
          recoveryScope: scope,
          projectScope,
          sessionId: scope,
          hasConversation: true,
          provider: 'openai-oauth',
          model: 'test-model',
          effort: 'medium',
          fast: false,
          fastCapable: false,
          paneActive: true,
          userMessages,
          submit: async () => true,
          abort: async () => {},
          invokeResult: (action) => action(),
          applySnapshot() {},
          onNewTask() {},
          onResumeSession() {},
          onOpenSessions() {},
          onOpenProjects() {},
          onOpenSettings() {},
          onOpenCommandSurface() {},
          dropTargetRef: { current: null },
          ...overrides,
        })
      )
    );
  await render();
  const input = host.querySelector('textarea');
  const palette = () => document.getElementById('composer-mention-palette');
  const all = (selector) => Array.from(palette()?.querySelectorAll(selector) || []);
  return {
    input,
    render,
    pending,
    gitResolvers,
    palette,
    rows: () => all('[role="option"]').map((node) => node.title),
    headers: () => all('header').map((node) => node.textContent),
    chips: () => all('.mention-chip').map((node) => node.textContent),
    hits: (selector) => all(`${selector} b`).map((node) => node.textContent),
    selected: () => all('[aria-selected="true"]').map((node) => node.title),
    active: () => input.getAttribute('aria-activedescendant'),
    searched: (project, query) => waitFor(() => pending.has(`${project}|${query}`)),
    gitAsked: (cwd) => waitFor(() => gitResolvers.has(cwd)),
    answer: (project, query, paths) => act(async () => pending.get(`${project}|${query}`)(paths)),
    git: (cwd, status) => act(async () => gitResolvers.get(cwd)(status)),
    type: async (value) => {
      await act(async () => {
        input.focus();
        Object.getOwnPropertyDescriptor(window.HTMLTextAreaElement.prototype, 'value').set.call(input, value);
        input.setSelectionRange(value.length, value.length);
        input.dispatchEvent(new window.Event('input', { bubbles: true }));
      });
    },
    key: (name) =>
      act(async () =>
        input.dispatchEvent(new window.KeyboardEvent('keydown', { key: name, bubbles: true, cancelable: true }))
      ),
  };
}

const gitStatusOf = (root, ...paths) => ({
  repository: true,
  root,
  files: paths.map((path) => ({ path, index: ' ', worktree: 'M' })),
});

test('@ palette: search rows from another project never show or click while the new project searches', async (t) => {
  const view = await mountComposer(t);
  await view.type('@a');
  await view.searched(PROJECT, 'a');
  await view.answer(PROJECT, 'a', ['apps/', 'a.ts']);
  assert.deepEqual(view.rows(), ['apps/', 'a.ts']);

  const submitted = [];
  await view.render({ projectScope: OTHER, submit: async (content) => submitted.push(content) });
  await view.searched(OTHER, 'a');
  assert.deepEqual(view.rows(), [], 'the first project rows are gone');
  assert.equal(view.palette().querySelector('p[role="status"]').textContent, 'Searching project files…');
  assert.equal(view.palette().querySelector('[role="option"]'), null, 'nothing left to click');
  // Enter while the new project searches neither inserts nor sends the half-typed mention.
  await view.key('Enter');
  await act(async () => new Promise((resolve) => window.setTimeout(resolve, 0)));
  assert.deepEqual(submitted, []);
  assert.equal(view.input.value, '@a');

  // Within one project the previous query's rows still stay while the next one searches.
  await view.answer(OTHER, 'a', ['b-app/']);
  assert.deepEqual(view.rows(), ['b-app/']);
  await view.type('@ap');
  await view.searched(OTHER, 'ap');
  assert.deepEqual(view.rows(), ['b-app/']);
});

test('@ palette: Changed rows read for another project never show while the new project is read', async (t) => {
  const view = await mountComposer(t, {
    api: { gitStatus: (cwd) => new Promise((resolve) => view.gitResolvers.set(cwd, resolve)) },
  });
  await view.type('@');
  await view.searched(PROJECT, '');
  await view.gitAsked(PROJECT);
  await view.answer(PROJECT, '', ['apps/']);
  await view.git(PROJECT, gitStatusOf('C:/project', 'app/c1.ts', 'app/c2.ts'));
  assert.deepEqual(view.rows(), ['c1.ts', 'c2.ts', 'apps/']);

  await view.render({ projectScope: OTHER });
  await view.searched(OTHER, '');
  await view.answer(OTHER, '', ['apps/']);
  assert.deepEqual(view.rows(), ['apps/'], 'the first project Changed rows are gone while the other one is read');
  assert.deepEqual(view.chips(), []);
  await view.key('Enter');
  assert.equal(view.input.value, '@apps/ ', 'only the other project rows can be picked');

  view.pending.delete(`${OTHER}|`);
  await view.type('@');
  await view.searched(OTHER, '');
  await view.gitAsked(OTHER);
  await view.answer(OTHER, '', ['apps/']);
  await view.git(OTHER, gitStatusOf('C:/other', 'b1.ts'));
  assert.deepEqual(view.rows(), ['b1.ts', 'apps/']);
  assert.deepEqual(view.chips(), ['Changed']);
});
