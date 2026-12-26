import assert from 'node:assert/strict';
import test from 'node:test';
import { registerHooks } from 'node:module';
import React, { act, useState } from 'react';
import { installTestDom } from './test-support/test-dom.mjs';
import { SurfaceActiveContext, useSurfaceNavigationReset } from './surface-activity.ts';

// React DOM looks for the input event as it loads: a DOM stands first.
const loading = installTestDom();
const { createRoot } = await import('react-dom/client');
loading.restore();

registerHooks({
  resolve(specifier, context, next) {
    if (specifier.endsWith('.css')) return { url: 'data:text/javascript,', shortCircuit: true };
    return next(specifier, context);
  },
});

async function mount(t) {
  const { restore } = installTestDom(null, {
    html: '<!doctype html><body><main></main></body>',
    jsdom: { pretendToBeVisual: true },
    expose: ['navigator', 'HTMLElement', 'Node', 'Event', 'CustomEvent'],
    globals: {
      ResizeObserver: class {
        observe() {}
        disconnect() {}
      },
    },
  });
  window.matchMedia = () => ({ matches: false, addEventListener() {}, removeEventListener() {} });
  window.mixdogDesktop = {
    rendererDiagnostic() {},
    setTitleBarDimmed() {},
    invokeCapability: async () => ({ value: {} }),
    github: async () => ({ ok: true, data: [] }),
  };
  const host = document.querySelector('main');
  const root = createRoot(host);
  t.after(async () => {
    await act(async () => root.unmount());
    restore();
  });
  return {
    host,
    render: (element) => act(async () => root.render(element)),
    click: (element) => act(async () => element.click()),
  };
}

test('closing one retained side tab resets only its navigation, not drafts or cold deep links', async (t) => {
  const ui = await mount(t);
  function Pane({ id, active }) {
    const [menu, setMenu] = useState('detail');
    const [draft, setDraft] = useState('unsaved text');
    useSurfaceNavigationReset(active, () => setMenu('home'));
    return React.createElement(
      'section',
      { 'data-pane': id },
      React.createElement('output', null, menu),
      React.createElement('textarea', { value: draft, onChange: (event) => setDraft(event.target.value) })
    );
  }
  const view = (first, second) =>
    React.createElement(
      React.Fragment,
      null,
      React.createElement(Pane, { id: 'first', active: first }),
      React.createElement(Pane, { id: 'second', active: second })
    );
  await ui.render(view(false, true));
  assert.equal(ui.host.querySelector('[data-pane="first"] output').textContent, 'detail');
  await ui.render(view(true, true));
  await ui.render(view(false, true));
  await ui.render(view(true, true));
  assert.equal(ui.host.querySelector('[data-pane="first"] output').textContent, 'home');
  assert.equal(ui.host.querySelector('[data-pane="second"] output').textContent, 'detail');
  for (const field of ui.host.querySelectorAll('textarea')) assert.equal(field.value, 'unsaved text');
});

for (const kind of ['extensions']) {
  test(`${kind} reopens at its own first menu without resetting another mounted tab`, async (t) => {
    const ui = await mount(t);
    const Component = (await import('./ExtensionsView.tsx')).ExtensionsPane;
    const initial = 'plugins';
    // ExtensionsView SECTIONS: the tabs are now Extensions (first) and Connectors
    // (the former Plugin / Skill tabs; extension-sections.ts 'connectors').
    const detail = 'Connectors';
    const home = 'Extensions';
    function Panel({ active, id }) {
      const [section, onSectionChange] = useState(initial);
      return React.createElement(
        'section',
        { 'data-pane': id },
        React.createElement(Component, {
          active,
          section,
          onSectionChange,
          projects: [],
          selectedProjectPath: '',
          onChooseFolder: async () => null,
          onCreateProject: async () => {},
          onRename() {},
          onRemove() {},
        })
      );
    }
    const view = (active) =>
      React.createElement(
        React.Fragment,
        null,
        React.createElement(Panel, { active, id: 'first' }),
        React.createElement(Panel, { active: true, id: 'second' })
      );
    const menu = (id, label) =>
      [...ui.host.querySelectorAll(`[data-pane="${id}"] .sidebar-section-toolbar button`)].find(
        (button) => button.textContent === label
      );
    await ui.render(view(true));
    await ui.click(menu('first', detail));
    await ui.click(menu('second', detail));
    await ui.render(view(false));
    await ui.render(view(true));
    assert.equal(menu('first', home).getAttribute('aria-pressed'), 'true');
    assert.equal(menu('second', detail).getAttribute('aria-pressed'), 'true');
  });
}

test('Projects remains a separate destination without a Workflow sub-tab', async (t) => {
  const ui = await mount(t);
  const { ProjectsPane } = await import('./ProjectsView.tsx');
  const props = {
    projects: [{ path: 'project-a', name: 'Project A' }],
    selectedProjectPath: 'project-a',
    onChooseFolder: async () => null,
    onCreateProject: async () => {},
    onRename() {},
    onRemove() {},
  };
  await ui.render(React.createElement(ProjectsPane, { ...props, active: true }));
  assert.match(ui.host.textContent, /Project A/);
  assert.equal(ui.host.querySelector('.sidebar-section-toolbar'), null);
  await ui.render(React.createElement(ProjectsPane, { ...props, active: false }));
  await ui.render(React.createElement(ProjectsPane, { ...props, active: true }));
  assert.match(ui.host.textContent, /Project A/);
  assert.equal(ui.host.querySelector('.workflows-packs'), null);
});

test('Source Control returns to Changes while retaining the commit message', async (t) => {
  const ui = await mount(t);
  const { SourceControlDock } = await import('./SourceControlDock.tsx');
  const props = {
    projectPath: 'C:/project',
    status: { repository: true, branch: 'main', files: [], operation: '' },
    statusReady: true,
    statusError: '',
    readinessKey: 'navigation',
    onReadyChange() {},
    onRefreshStatus() {},
  };
  const view = (active) => React.createElement(SourceControlDock, { ...props, active });
  await ui.render(view(true));
  const summary = () => ui.host.querySelector('.dock-scm-commit input');
  const tab = (name) =>
    [...ui.host.querySelectorAll('.dock-scm-view-controls [role="radio"]')].find((radio) => radio.textContent === name);
  assert.ok(summary());
  await act(async () => {
    Object.getOwnPropertyDescriptor(window.HTMLInputElement.prototype, 'value').set.call(
      summary(),
      'Keep this unfinished commit'
    );
    summary().dispatchEvent(new window.Event('input', { bubbles: true }));
  });
  await ui.click(tab('History'));
  await ui.render(view(false));
  await ui.render(view(true));
  assert.equal(tab('Changes').getAttribute('aria-checked'), 'true');
  assert.equal(summary().value, 'Keep this unfinished commit');
});

for (const repositoryUrl of ['', 'https://github.com/example/project']) {
  test(`GitHub reopens its own default menu with repository=${Boolean(repositoryUrl)}`, async (t) => {
    const ui = await mount(t);
    const { GithubDock } = await import('./github/GithubDock.tsx');
    const view = (active) =>
      React.createElement(
        SurfaceActiveContext.Provider,
        { value: active },
        React.createElement(GithubDock, {
          projectPath: '',
          repositoryUrl,
          prUrl: '',
          currentBranch: '',
          createHint: '',
        })
      );
    const picker = () => ui.host.querySelector('[aria-label="GitHub view"]');
    await ui.render(view(true));
    await ui.click(picker());
    await ui.click(
      [...document.querySelectorAll('[role="option"]')].find((option) => option.textContent === 'Notifications')
    );
    assert.equal(picker().textContent, 'Notifications');
    await ui.render(view(false));
    await ui.render(view(true));
    assert.equal(picker().textContent, repositoryUrl ? 'Pull requests' : 'Repositories');
  });
}
