import assert from 'node:assert/strict';
import test from 'node:test';

import React, { act } from 'react';
import { createRoot } from 'react-dom/client';
import { installTestDom } from '../test-support/test-dom.mjs';

const { dom } = installTestDom(null, {
  html: '<!doctype html><html><body></body></html>',
  jsdom: { url: 'https://mixdog.test/' },
  expose: ['HTMLElement', 'Event'],
  actEnvironment: false,
});
globalThis.React = React;
Object.defineProperty(globalThis, 'navigator', { configurable: true, value: dom.window.navigator });
globalThis.IS_REACT_ACT_ENVIRONMENT = true;
window.matchMedia = () => ({ matches: false, addEventListener() {}, removeEventListener() {} });
window.mixdogDesktop = { setTitleBarDimmed() {}, rendererDiagnostic() {} };

const { CategoryPanel } = await import('./capability-panels.tsx');
const { setSessionTabMode } = await import('../session-tab-mode.ts');

async function render(category, extra = {}, data = {}) {
  const host = document.createElement('main');
  document.body.append(host);
  const root = createRoot(host);
  await act(async () => {
    root.render(
      React.createElement(CategoryPanel, {
        category,
        context: {
          api: {},
          data,
          snapshot: null,
          pending: '',
          run: async () => ({}),
          updaterState: { status: 'idle' },
          checkDesktopUpdate: () => {},
          installDesktopUpdate: () => {},
          ...extra,
        },
      })
    );
  });
  return async () => {
    await act(async () => root.unmount());
    host.remove();
  };
}

const groupTitles = () => [...document.querySelectorAll('.settings-group > header h3')].map((n) => n.textContent);

test('shortcuts with multiple tabs: grouped in order, every key its own kbd joined by "or"; a single tab leaves out closing and moving one', async (t) => {
  setSessionTabMode('multiple');
  t.after(() => window.localStorage.clear());
  const cleanup = await render('shortcuts');
  try {
    assert.deepEqual(groupTitles(), [
      'Tasks and tabs',
      'Find and move',
      'Layout',
      'Composer',
      'Conversation',
      'Editor',
    ]);
    const rendered = [...document.querySelectorAll('.settings-group')].map((group) => [
      group.querySelector('header h3').textContent,
      [...group.querySelectorAll('.settings-shortcut-row')].map((row) => [
        row.querySelector(':scope > span').textContent,
        [...row.querySelectorAll('kbd')].map((k) => k.textContent),
        row.querySelectorAll('.settings-shortcut-or').length,
      ]),
    ]);
    const expected = [
      [
        'Tasks and tabs',
        [
          ['New task', ['Ctrl+N']],
          ['New task without a project', ['Ctrl+Alt+N']],
          ['Close tab', ['Ctrl+W', 'Ctrl+Q']],
          ['Switch recently used tabs', ['Ctrl+Tab', 'Ctrl+Shift+Tab']],
          ['Go to tab / last tab', ['Ctrl+1–8', 'Ctrl+9']],
          ['Next tab', ['Ctrl+Shift+]']],
          ['Previous tab', ['Ctrl+Shift+[']],
          ['Go back / forward', ['Alt+←', 'Alt+→', 'Ctrl+[', 'Ctrl+]']],
          ['Move tab', ['Ctrl+Shift+PageUp', 'Ctrl+Shift+PageDown']],
        ],
      ],
      [
        'Find and move',
        [
          ['Quick Open', ['Ctrl+P']],
          ['Command Palette', ['Ctrl+Shift+P', 'Ctrl+K', 'Ctrl+/']],
          ['Find in files', ['Ctrl+Shift+F']],
          ['Search sessions (no tab open)', ['Ctrl+F']],
          ['Switch tab / pane', ['Ctrl+PageUp', 'Ctrl+PageDown']],
          ['Focus pane above / below', ['Ctrl+↑', 'Ctrl+↓']],
          ['Move focused item in its list', ['Alt+↑', 'Alt+↓']],
        ],
      ],
      [
        'Layout',
        [
          ['Split pane', ['Ctrl+\\']],
          ['Toggle left side bar', ['Ctrl+Shift+B']],
          ['Toggle right utility panel', ['Ctrl+B']],
          ['Toggle bottom panel', ['Ctrl+J']],
          ['Open settings', ['Ctrl+,']],
          ['Zoom in', ['Ctrl+=']],
          ['Zoom out', ['Ctrl+-']],
          ['Reset zoom', ['Ctrl+0']],
          ['Close menus and popovers', ['Esc']],
        ],
      ],
      [
        'Composer',
        [
          ['Send message', ['Enter']],
          ['Insert new line', ['Shift+Enter', 'Ctrl+Enter', 'Alt+Enter']],
          ['Delete to line start', ['Ctrl+U']],
          ['Prompt history (empty draft)', ['↑', '↓']],
          ['Command palette', ['/']],
          ['File and context mentions', ['@']],
        ],
      ],
      [
        'Conversation',
        [
          ['Scroll conversation', ['PageUp', 'PageDown']],
          ['First / latest message', ['Home', 'End']],
          ['Expand or collapse all tool activity', ['Ctrl+O']],
        ],
      ],
      [
        'Editor',
        [
          ['Toggle word wrap', ['Alt+Z']],
          ['Rename symbol', ['F2']],
          ['Quick Fix', ['Ctrl+.']],
          ['Format document', ['Shift+Alt+F']],
          ['Go to definition / references', ['F12', 'Shift+F12']],
        ],
      ],
    ];
    assert.deepEqual(
      rendered.map(([title, rows]) => [title, rows.map(([action, keys]) => [action, keys])]),
      expected
    );
    for (const [, rows] of rendered) {
      for (const [, keys, ors] of rows) assert.equal(ors, keys.length - 1);
    }
    const actions = () =>
      [...document.querySelectorAll('.settings-shortcut-row > span:first-child')].map((n) => n.textContent);
    const all = actions();
    await act(async () => setSessionTabMode('single'));
    assert.deepEqual(
      actions(),
      all.filter((action) => action !== 'Close tab' && action !== 'Move tab')
    );
  } finally {
    await cleanup();
  }
});

test('system: one version row with state text; install row only while an update is staged', async () => {
  const data = { update: { currentVersion: '1.0.0', latestVersion: '', autoUpdate: true } };
  const cases = [
    [{ status: 'up-to-date' }, 'Up to date', false],
    [{ status: 'checking' }, 'Checking for update…', false],
    [{ status: 'error' }, 'Update unavailable', false],
    [{ status: 'ready', version: '1.1.0' }, 'Version 1.1.0 is available', true],
    [{ status: 'downloading', version: '1.1.0' }, 'Version 1.1.0 is available', true],
  ];
  for (const [updaterState, meta, install] of cases) {
    const cleanup = await render('system', { updaterState }, data);
    try {
      const text = document.body.textContent;
      assert.match(text, /Mixdog 1\.0\.0/);
      assert.ok(text.includes(meta), `${updaterState.status}: ${meta}`);
      assert.equal(text.includes('Install update'), install, updaterState.status);
      assert.equal(text.includes('Latest version'), false);
      assert.ok(groupTitles().includes('Diagnostics'));
      assert.ok(text.includes('Run diagnostics'));
    } finally {
      await cleanup();
    }
  }
});

test('system: a failed first settings read hides Power until an announcement reads the stored values', async () => {
  const previous = window.mixdogDesktop;
  let read = () => Promise.reject(new Error('core not ready'));
  const listeners = new Set();
  window.mixdogDesktop = {
    ...previous,
    readSettings: () => read(),
    updateSetting: async () => undefined,
    subscribeSettingsChanged: (listener) => {
      listeners.add(listener);
      return () => listeners.delete(listener);
    },
  };
  const data = { update: { currentVersion: '1.0.0', latestVersion: '', autoUpdate: true } };
  const cleanup = await render('system', { updaterState: { status: 'idle' } }, data);
  try {
    assert.ok(!groupTitles().includes('Power'), 'unknown is not shown as a default');
    read = async () => ({ keepAwake: false, runInBackground: true });
    await act(async () => {
      for (const listener of [...listeners]) listener({ scope: 'desktop' });
      await new Promise((done) => setTimeout(done, 0));
    });
    assert.ok(groupTitles().includes('Power'));
    const power = [...document.querySelectorAll('.settings-group')].find((group) =>
      group.textContent.includes('Keep system awake')
    );
    assert.equal(power.querySelector('input[type="checkbox"]').checked, false, 'the stored keepAwake');
  } finally {
    await cleanup();
    window.mixdogDesktop = previous;
  }
});

test('system: an authoritative up-to-date state beats a differing cached latest version', async () => {
  const data = { update: { currentVersion: '1.0.0', latestVersion: '9.9.9', autoUpdate: true } };
  const cleanup = await render('system', { updaterState: { status: 'up-to-date' } }, data);
  try {
    const text = document.body.textContent;
    assert.ok(text.includes('Up to date'));
    assert.equal(text.includes('is available'), false);
  } finally {
    await cleanup();
  }
});

test('output style: group is titled and renders each style row with a radio choice and no description meta', async () => {
  const data = {
    outputStyles: { styles: [{ id: 'simple', label: 'Simple', description: 'Concise summary' }], configured: 'simple' },
  };
  const cleanup = await render('output-style', {}, data);
  try {
    assert.equal(groupTitles()[0], 'Response style');
    assert.ok(document.body.textContent.includes('Simple'));
    assert.equal(document.querySelector('input[type="radio"]')?.checked, true);
    assert.equal(document.querySelector('.settings-resource-meta'), null);
  } finally {
    await cleanup();
  }
});
