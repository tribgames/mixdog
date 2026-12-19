import assert from 'node:assert/strict';
import test from 'node:test';
import React, { useLayoutEffect, useRef } from 'react';
import { harness, pushedSections } from './initial-surfaces-fixtures.mjs';

test('cold lists expose a neutral pending state on their very first render', async (t) => {
  const view = harness(t);
  const [
    { ProjectsPane },
    { SchedulesPane },
    { WebhooksPane },
    { WorkflowsPane },
    { AgentActivityPane },
    { SessionDiffPane },
    { SessionSidebar },
    { SourceControlDock },
    { resetSidebarReferenceCache },
  ] = await Promise.all([
    import('./ProjectsView.tsx'),
    import('./SchedulesView.tsx'),
    import('./WebhooksView.tsx'),
    import('./WorkflowsView.tsx'),
    import('./AgentActivityPane.tsx'),
    import('./SessionDiffPane.tsx'),
    import('./session-sidebar.tsx'),
    import('./SourceControlDock.tsx'),
    import('./sidebar-reference-cache.ts'),
  ]);
  const cases = [
    [ProjectsPane, { projects: [], projectsReady: false, selectedProjectPath: '' }, /No projects\./],
    [SchedulesPane, {}, /No schedules\./],
    [WebhooksPane, {}, /No webhooks/],
    [WorkflowsPane, {}, /No workflows/],
    [AgentActivityPane, { sessions: [], sessionsReady: false }, /Loading activity|No bots\./],
    [SessionDiffPane, { sessionId: 'cold-diff' }, /No changes from this session|0 files changed|Loading session diff/],
    [
      SessionSidebar,
      {
        open: true,
        sessions: [],
        sessionsReady: false,
        selection: { kind: 'new' },
        onNewTask() {},
        onResumeSession() {},
      },
      /Loading sessions|No sessions\./,
    ],
    [
      SourceControlDock,
      {
        projectPath: 'C:/project',
        status: null,
        statusReady: false,
        onRefreshStatus() {},
        onReadyChange() {},
        readinessKey: 'cold-git',
      },
      /No changes in this project|Loading…/,
    ],
  ];
  function FirstPaint({ children, onPaint }) {
    useLayoutEffect(onPaint);
    return children;
  }
  for (const [Component, props, incorrect] of cases) {
    resetSidebarReferenceCache();
    let element;
    // Observe the committed DOM before passive effects. These are client
    // surfaces; requiring an SSR snapshot would test a different contract.
    await view.render(
      React.createElement(
        FirstPaint,
        {
          onPaint: () => {
            element ||= view.host.cloneNode(true);
          },
        },
        React.createElement(Component, { active: false, ...props })
      )
    );
    const pending = element.querySelector('[role="status"][aria-busy="true"]');
    assert.ok(pending, `${Component.name} has no first-read placeholder`);
    assert.equal(pending.textContent, '', 'loading is accessible without flashing visible copy');
    assert.doesNotMatch(element.textContent, incorrect);
    await view.render(null);
  }
});

for (const navigation of ['close', 'tab', 'project', 'remount']) {
  test(`Source Control paints cached rows at once and replaces them with fresh status after ${navigation}`, async (t) => {
    const view = harness(t, { globalTimers: true });
    const { UtilityDock, prewarmUtilityDockGitState } = await import('./UtilityDock.tsx');
    const { purgeDockGitState } = await import('./utility-dock-git-state.ts');
    const requests = [];
    window.mixdogDesktop.gitStatus = (projectPath) => {
      const request = Promise.withResolvers();
      requests.push({ ...request, projectPath });
      return request.promise;
    };
    const status = (path) => ({
      repository: true,
      branch: 'main',
      files: [
        {
          path,
          indexStatus: ' ',
          worktreeStatus: 'M',
          staged: false,
          conflicted: false,
        },
      ],
    });
    const projectPath = `C:/entry-${navigation}`;
    const warm = prewarmUtilityDockGitState(projectPath);
    requests[0].resolve(status('cached-old.ts'));
    await warm;
    const props = { open: true, tab: 'source-control', snapshot: {}, projectPath };
    let firstPaint;
    function FirstPaint({ children }) {
      useLayoutEffect(() => {
        // The row window measures its viewport in a layout effect and
        // re-renders synchronously, still before paint: snapshot after that
        // flush, which is what the browser's first painted frame shows.
        queueMicrotask(() => {
          firstPaint ||= view.host.cloneNode(true);
        });
      });
      return children;
    }
    const render = async (next = props) => {
      firstPaint = null;
      await view.render(React.createElement(FirstPaint, null, React.createElement(UtilityDock, next)));
    };
    // The last known status paints in the very first commit, with no loading
    // cover, while the entry revalidation runs in the background.
    const assertCached = (name) => {
      for (const element of [firstPaint, view.host]) {
        assert.equal(element.querySelector('.utility-dock-pane[data-tab="source-control"] [aria-busy="true"]'), null);
        assert.match(element.querySelector('.utility-dock-pane[data-tab="source-control"]').textContent, name);
      }
    };
    await render();
    assertCached(/cached-old\.ts/);
    assert.equal(requests.length, 2);
    await view.settle(() => requests[1].resolve(status('current.ts')));
    assert.match(view.host.textContent, /current\.ts/);
    assert.doesNotMatch(view.host.textContent, /cached-old\.ts/);

    // Live refresh keeps the established list rather than replaying entry loading. Git evidence drives it (window
    // focus is none).
    await view.advance(3_000);
    await view.settle(() => window.dispatchEvent(new window.Event('focus')));
    assert.equal(requests.length, 2, 'focus is no Git evidence');
    await view.settle(() => window.dispatchEvent(new window.Event('mixdog:git-changed')));
    assert.equal(requests.length, 3);
    assert.match(view.host.textContent, /current\.ts/);
    assert.equal(view.host.querySelector('[aria-busy="true"]'), null);
    await view.settle(() => requests[2].resolve(status('current.ts')));

    let next = props;
    if (navigation === 'close') await render({ ...props, open: false });
    if (navigation === 'tab') await render({ ...props, tab: 'agents' });
    if (navigation === 'remount') await view.render(null);
    if (navigation === 'project') {
      next = { ...props, projectPath: `${projectPath}-other` };
      const preload = prewarmUtilityDockGitState(next.projectPath);
      requests.at(-1).resolve(status('cached-old.ts'));
      await preload;
    }
    const before = requests.length;
    await render(next);
    assertCached(navigation === 'project' ? /cached-old\.ts/ : /current\.ts/);
    assert.equal(requests.length, before + 1);
    await view.settle(() => requests.at(-1).resolve(status('latest.ts')));
    assert.match(view.host.textContent, /latest\.ts/);
    assert.doesNotMatch(view.host.textContent, /cached-old\.ts|current\.ts/);

    if (navigation === 'remount') {
      // Explicit purge clears the bounded LRU entry, so the next mount starts busy without stale rows.
      await view.render(null);
      purgeDockGitState(projectPath);
      const afterPurge = requests.length;
      await render(next);
      const pane = firstPaint.querySelector('.utility-dock-pane[data-tab="source-control"]');
      assert.ok(pane.querySelector('[aria-busy="true"]'));
      assert.doesNotMatch(pane.textContent, /latest\.ts/);
      assert.equal(requests.length, afterPurge + 1);
      await view.settle(() => requests.at(-1).resolve(status('after-purge.ts')));
      assert.match(view.host.textContent, /after-purge\.ts/);
    }

    if (navigation === 'close') {
      await render({ ...props, open: false });
      await render();
      await view.settle(() => requests.at(-1).reject(new Error('Host unavailable')));
      assert.equal(view.host.querySelector('[aria-busy="true"]'), null);
      assert.match(view.host.textContent, /Source Control is temporarily unavailable/);
      assert.doesNotMatch(view.host.textContent, /latest\.ts|Host unavailable/);
      await view.advance(3_000);
      const failed = requests.length;
      await view.settle(() => window.dispatchEvent(new window.Event('focus')));
      assert.equal(requests.length, failed, 'focus is no Git evidence');
      // The next Git evidence retries the failed read.
      await view.settle(() => window.dispatchEvent(new window.Event('mixdog:git-changed')));
      assert.equal(requests.length, failed + 1);
      await view.settle(() => requests.at(-1).resolve(status('recovered.ts')));
      assert.match(view.host.textContent, /recovered\.ts/);
    }
  });
}

test('Projects distinguishes an unknown catalog from a confirmed empty result and retains cached rows', async (t) => {
  const view = harness(t);
  const { ProjectsPane } = await import('./ProjectsView.tsx');
  const props = { active: false, projects: [], selectedProjectPath: '', projectsReady: false };
  await view.render(React.createElement(ProjectsPane, props));
  assert.ok(view.host.querySelector('[aria-busy="true"]'));
  await view.render(React.createElement(ProjectsPane, { ...props, projectsReady: true }));
  assert.match(view.host.textContent, /No projects\./);
  await view.render(
    React.createElement(ProjectsPane, {
      ...props,
      projects: [{ path: 'C:/project', name: 'Retained project' }],
    })
  );
  assert.match(view.host.textContent, /Retained project/);
  assert.equal(view.host.querySelector('[aria-busy="true"]'), null);
});

test('Workflow stays out of the row for a single pack, without reserving a slot, and returns when a choice exists', async (t) => {
  const view = harness(t);
  // Workflows are the core's pushed `workflows` section (desktop-services.md §15 P13).
  const sections = pushedSections();
  Object.defineProperty(window.mixdogDesktop, 'sections', { value: sections.source, configurable: true });
  const { WorkflowSelect } = await import('./model-controls.tsx');
  const props = { disabled: false, invokeResult: (work) => work(), applySnapshot() {} };
  await view.render(React.createElement(WorkflowSelect, props));
  // No reserved slot: a placeholder that resolves to a single pack would shift
  // the whole context row, which is what removing the control avoids.
  assert.equal(view.host.querySelector('[aria-busy="true"]'), null);
  await view.settle(() => sections.load([sections.entry('workflows', [{ id: 'solo', name: 'Solo', active: true }])]));
  assert.equal(view.host.querySelector('button'), null);
  // A pack edit is pushed as a new `workflows` value (the picker reads through the host-scoped sidebar reference
  // loader, which follows the section); a second pack makes it a real choice.
  await view.settle(() =>
    sections.push('workflows', [
      { id: 'solo', name: 'Solo', active: true },
      { id: 'default', name: 'Default' },
    ])
  );
  assert.match(view.host.textContent, /Solo/);
  assert.equal(view.host.querySelector('button').disabled, false);
});

test('agent data arriving before the session catalog cannot announce no running agents', async (t) => {
  const view = harness(t);
  // The pool is the core's pushed `agentPool` section (desktop-services.md §15 P6): the app snapshot carries it.
  const sections = pushedSections();
  Object.defineProperty(window.mixdogDesktop, 'sections', { value: sections.source, configurable: true });
  const { AgentActivityPane } = await import('./AgentActivityPane.tsx');
  const { resetMixyStatus } = await import('./mixy-identity.ts');
  // A profile with Mixy (the host's answer): she is listed once ready.
  resetMixyStatus({ created: true });
  t.after(() => resetMixyStatus());
  const props = { active: false, sessions: [], sessionsReady: false };
  await view.render(React.createElement(AgentActivityPane, props));
  await view.settle(() => sections.load([sections.entry('agentPool', [])]));
  assert.ok(view.host.querySelector('[aria-busy="true"]'));
  assert.doesNotMatch(view.host.textContent, /No agents/);
  await view.render(React.createElement(AgentActivityPane, { ...props, sessionsReady: true }));
  // Ready and idle: Mixy is listed and the work section shows nothing.
  assert.equal(view.host.querySelector('[aria-busy="true"]'), null);
  assert.match(view.host.textContent, /Mixy/);
  assert.doesNotMatch(view.host.textContent, /No agents/);
});

test('usage pin paints cached rows in its first render, before the settings read lands', async (t) => {
  const view = harness(t);
  window.mixdogDesktop.readSettings = () => new Promise(() => {});
  const { useUsageRailPin } = await import('./use-usage-rail-pin.ts');
  Object.defineProperty(window.HTMLElement.prototype, 'clientHeight', {
    configurable: true,
    get: () => 800,
  });
  function Probe({ snapshot }) {
    const rail = useRef(null);
    const nav = useRef(null);
    const button = useRef(null);
    const state = useUsageRailPin(snapshot, { rail, nav, settings: button }, true);
    return React.createElement(
      'aside',
      { ref: rail },
      React.createElement('nav', { ref: nav }),
      // biome-ignore lint/a11y/useButtonType: DOM fixture element, never submitted.
      React.createElement('button', { ref: button }),
      React.createElement('output', null, `${state.loading ? 'pending' : 'ready'}:${state.usagePinRows.length}`)
    );
  }
  const snapshot = {
    status: 'idle',
    loading: false,
    refreshedAt: 0,
    dashboard: { rows: [{ id: 'openai', group: 'oauth', windows: [{ label: 'W', usedPct: 25 }] }] },
  };
  await view.render(React.createElement(Probe, { snapshot }));
  assert.equal(view.host.querySelector('output').textContent, 'ready:1');
});

test('usage pin reserves neutral rows from the connected accounts before any quota arrives', async (t) => {
  const view = harness(t);
  window.localStorage.clear();
  window.mixdogDesktop.readSettings = () => new Promise(() => {});
  window.mixdogDesktop.readCapabilities = async () => [
    {
      ok: true,
      value: {
        oauth: [
          { id: 'openai-oauth', authenticated: true },
          { id: 'anthropic-oauth', authenticated: true },
          { id: 'grok-oauth', authenticated: false },
          { id: 'opencode-go-oauth', authenticated: true },
        ],
        api: [],
      },
    },
  ];
  const { useUsageRailPin } = await import('./use-usage-rail-pin.ts');
  Object.defineProperty(window.HTMLElement.prototype, 'clientHeight', {
    configurable: true,
    get: () => 800,
  });
  function Probe({ snapshot }) {
    const rail = useRef(null);
    const nav = useRef(null);
    const button = useRef(null);
    const state = useUsageRailPin(snapshot, { rail, nav, settings: button }, true);
    const rows = state.usagePinRows.map((row) => `${row.key}${row.pending ? '~' : ''}:${row.bars.length}`).join();
    return React.createElement(
      'aside',
      { ref: rail },
      React.createElement('nav', { ref: nav }),
      // biome-ignore lint/a11y/useButtonType: DOM fixture element, never submitted.
      React.createElement('button', { ref: button }),
      React.createElement('output', null, `${state.loading ? 'pending' : 'ready'} ${rows}`)
    );
  }
  const snapshot = { status: 'loading', loading: true, refreshedAt: 0, dashboard: {} };
  await view.render(React.createElement(Probe, { snapshot }));
  await view.settle(() => {});
  // The rail draws one highest-window bar per provider (bde517a82), so a
  // connected provider whose quota has not arrived reserves exactly one.
  assert.equal(view.host.querySelector('output').textContent, 'ready codex~:1,claude~:1,opencode-go-oauth~:1');
  await view.render(
    React.createElement(Probe, {
      snapshot: {
        status: 'ready',
        loading: false,
        refreshedAt: 1,
        dashboard: {
          rows: [{ id: 'openai-oauth', group: 'oauth', windows: [{ label: 'W', usedPct: 25 }] }],
        },
      },
    })
  );
  // The live result is authoritative: providers without quota drop their rows.
  assert.equal(view.host.querySelector('output').textContent, 'ready codex:1');
});

test('usage pin waits for its initial setting and data, without letting a late read undo a user toggle', async (t) => {
  const view = harness(t);
  const settings = Promise.withResolvers();
  window.mixdogDesktop.readSettings = () => settings.promise;
  const { useUsageRailPin } = await import('./use-usage-rail-pin.ts');
  Object.defineProperty(window.HTMLElement.prototype, 'clientHeight', {
    configurable: true,
    get: () => 800,
  });
  let toggle;
  function Probe({ snapshot }) {
    const rail = useRef(null);
    const nav = useRef(null);
    const button = useRef(null);
    const state = useUsageRailPin(snapshot, { rail, nav, settings: button }, true);
    toggle = state.toggleUsagePin;
    let usageText = 'icon';
    if (state.loading) usageText = 'pending';
    else if (state.usagePinned) usageText = state.usagePinRows.map((row) => `${row.label} ${row.percent}%`).join();
    return React.createElement(
      'aside',
      { ref: rail },
      React.createElement('nav', { ref: nav }),
      // biome-ignore lint/a11y/useButtonType: DOM fixture element, never submitted.
      React.createElement('button', { ref: button }),
      React.createElement('output', null, usageText)
    );
  }
  const snapshot = { dashboard: {}, status: 'loading', loading: true, refreshedAt: 0 };
  await view.render(React.createElement(Probe, { snapshot }));
  assert.equal(view.host.querySelector('output').textContent, 'pending');
  // The code default is pinned: unpin, then pin again.
  await view.settle(() => toggle());
  await view.settle(() => toggle());
  await view.settle(() => settings.resolve({ usagePinned: false }));
  assert.equal(view.host.querySelector('output').textContent, 'pending');
  await view.render(
    React.createElement(Probe, {
      snapshot: {
        ...snapshot,
        status: 'ready',
        loading: false,
        dashboard: {
          rows: [
            {
              id: 'openai',
              group: 'oauth',
              windows: [{ label: 'W', usedPct: 25 }],
            },
          ],
        },
      },
    })
  );
  assert.equal(view.host.querySelector('output').textContent, 'Codex 25%');
});
