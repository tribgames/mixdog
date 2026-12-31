import assert from 'node:assert/strict';
import test from 'node:test';
import { installTestDom } from './test-support/test-dom.mjs';

let mounts = 0;

async function mountComposer() {
  // An unmounted composer parks its draft under its scope for the next mount of that scope.
  const scope = `slash-test-${++mounts}`;
  const { restore } = installTestDom(null, {
    html: '<!doctype html><body><main></main></body>',
    jsdom: { pretendToBeVisual: true },
    expose: ['navigator', 'Node', 'Element', 'HTMLElement', 'MutationObserver'],
    globals: {
      ResizeObserver: class {
        observe() {}
        unobserve() {}
        disconnect() {}
      },
    },
  });
  window.matchMedia = () => ({
    matches: false,
    addEventListener() {},
    removeEventListener() {},
  });
  window.HTMLElement.prototype.scrollIntoView = () => {};
  const { default: React, act } = await import('react');
  const { createRoot } = await import('react-dom/client');
  const { Composer } = await import('./Composer.tsx');
  const { desktopComposerSlashCommands, resolveDesktopSlashCommand } = await import('./slash-commands.ts');
  const calls = [];
  const toasts = [];
  window.addEventListener('mixdog:desktop-toast', (event) => toasts.push(event.detail.text));
  const toastText = () => toasts.join('\n');
  window.mixdogDesktop = {
    invokeCapability: async (request) => {
      if (request.capability === 'getVoiceStatus') return { value: { installed: false } };
      // The composer reads its session's skills on its own; not a command.
      if (request.capability === 'skillsStatus') return { value: { skills: [] } };
      // The agent catalog is the core's `agents` section; the test host serves its first read through this capability.
      if (request.capability === 'listAgents') return { value: [] };
      // The composer holds the core's model lists for its sends.
      if (request.capability === 'listProviderModels') return { value: [] };
      calls.push([request.capability, request.args]);
      return { value: {} };
    },
    setFast: async (enabled, sessionId) => {
      calls.push(['fast', enabled, sessionId]);
      return { sessionId, fast: enabled };
    },
  };
  const props = {
    turnBusy: false,
    commandBusy: false,
    transitioning: false,
    focusRequest: 0,
    historyScope: scope,
    identityScope: scope,
    recoveryScope: scope,
    projectScope: '',
    sessionId: 'slash-test',
    hasConversation: true,
    provider: 'openai-oauth',
    model: 'test-model',
    effort: 'medium',
    fast: false,
    fastCapable: true,
    paneActive: true,
    submit: async (...args) => {
      calls.push(['submit', ...args]);
      return true;
    },
    abort: async () => {
      calls.push(['abort']);
    },
    invokeResult: (action) => action(),
    applySnapshot(snapshot) {
      assert.notEqual(snapshot?.sessionId, 'slash-test', 'a slash answer must not repaint the held conversation');
    },
    onNewTask: () => calls.push(['new']),
    onClearToNewTask: () => calls.push(['new']),
    onResumeSession: (id) => calls.push(['resume', id]),
    onOpenSessions: () => calls.push(['sessions']),
    onOpenProjects() {},
    onOpenSettings: (section) => calls.push(['settings', section]),
    onOpenCommandSurface: (surface) => calls.push(['surface', surface]),
    dropTargetRef: { current: null },
  };
  const root = createRoot(document.querySelector('main'));
  const render = (extra = {}) => act(async () => root.render(React.createElement(Composer, { ...props, ...extra })));
  await render();
  const input = document.querySelector('textarea');
  const palette = () => document.getElementById('composer-slash-palette');
  const usages = () => Array.from(palette()?.querySelectorAll('code') || [], (node) => node.textContent);
  const selected = () => palette().querySelector('[aria-selected="true"] code').textContent;
  const type = async (value) => {
    await act(async () => {
      input.focus();
      Object.getOwnPropertyDescriptor(window.HTMLTextAreaElement.prototype, 'value').set.call(input, value);
      input.setSelectionRange(value.length, value.length);
      input.dispatchEvent(new window.Event('input', { bubbles: true }));
    });
  };
  const key = async (name, options = {}) => {
    await act(async () => {
      input.dispatchEvent(
        new window.KeyboardEvent('keydown', {
          key: name,
          bubbles: true,
          cancelable: true,
          ...options,
        })
      );
      input.dispatchEvent(
        new window.KeyboardEvent('keyup', {
          key: name,
          bubbles: true,
          ...options,
        })
      );
      await new Promise((resolve) => window.setTimeout(resolve, 0));
    });
  };
  return {
    act,
    calls,
    desktopComposerSlashCommands,
    input,
    key,
    palette,
    render,
    resolveDesktopSlashCommand,
    restore,
    root,
    selected,
    toastText,
    type,
    usages,
  };
}

function composerTest(name, body) {
  test(name, async () => {
    const ui = await mountComposer();
    try {
      await body(ui);
    } finally {
      await ui.act(async () => ui.root.unmount());
      ui.restore();
    }
  });
}

composerTest('the palette filters case-insensitively and Enter runs the selected command', async (ui) => {
  const { calls, input, key, palette, selected, type, usages } = ui;
  await type('/CO');
  assert.deepEqual(usages(), ['/compact', '/context']);
  assert.equal(selected(), '/compact');
  await key('ArrowDown');
  await key('Enter');
  assert.deepEqual(calls.pop(), ['surface', 'context']);
  assert.equal(input.value, '');
  assert.equal(palette(), null);
});

composerTest('text that is not a command is sent as typed', async ({ calls, input, key, toastText, type }) => {
  for (const literal of ['/', '/m', '/not-a-command', '/tmp/file', '/Users/name/file', '/model/file', '/plain text']) {
    await type(literal);
    await key('Enter');
    const submitted = calls.pop();
    assert.equal(submitted[0], 'submit', literal);
    assert.equal(submitted[1], literal, 'send the original text, not a suggested command');
    assert.equal(input.value, '');
    assert.deepEqual(calls, []);
  }
  assert.doesNotMatch(toastText(), /Unknown command/);
});
