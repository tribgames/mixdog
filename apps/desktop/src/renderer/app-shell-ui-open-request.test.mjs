import test from 'node:test';
import assert from 'node:assert/strict';
import React, { act } from 'react';
import { createRoot } from 'react-dom/client';
import { installTestDom } from './test-support/test-dom.mjs';
import { useAppUiOpenRequest } from './app-shell-ui-open-request.ts';
import { OPEN_MODEL_PICKER_EVENT } from './model-picker-event.ts';
import { useVisibleSessions } from './use-visible-sessions.ts';

async function withOpenRequestHost(run, claimable = true) {
  const { dom, restore } = installTestDom(null, {
    html: '<!doctype html><div id="root"></div>',
    jsdom: { url: 'about:blank' },
  });
  globalThis.CustomEvent = dom.window.CustomEvent;
  let listener = null;
  const receipts = [];
  const opened = [];
  globalThis.window.mixdogDesktop = {
    subscribeSetupOpenRequests: (next) => {
      listener = next;
      return () => {
        listener = null;
      };
    },
    invokeCapability: async ({ capability, args }) => {
      if (capability === 'claimSetupRequest') return { value: claimable ? { id: args[0] } : null };
      receipts.push(args[2].result.opened);
      return { value: true };
    },
  };
  function TestHarness() {
    useVisibleSessions(['session-1']);
    useAppUiOpenRequest({
      focusSession: (sessionId) => opened.push(['focus', sessionId]),
      openConversationCommandSurface: (surface, sessionId) => opened.push([surface, sessionId]),
      openSettings: (section) => opened.push(['settings', section]),
    });
    return null;
  }
  const root = createRoot(dom.window.document.getElementById('root'));
  await act(async () => root.render(React.createElement(TestHarness)));
  const ask = async (target, sessionId = 'session-1') => {
    let declined = false;
    await act(async () => {
      listener({ id: 'r', sessionId, target, decline: () => (declined = true) });
    });
    const answer = { opened: opened.splice(0), receipts: receipts.splice(0), declined };
    return answer;
  };
  try {
    await run({ ask, window: dom.window });
  } finally {
    await act(async () => root.unmount());
    assert.equal(listener, null);
    restore();
  }
}

const PAGES = {
  settings: ['settings', null],
  providers: ['settings', 'providers'],
  websearch: ['settings', 'websearch'],
  workflow: ['settings', 'workflow'],
  agents: ['settings', 'workflow'],
  outputstyle: ['settings', 'output-style'],
  theme: ['settings', 'theme'],
  profile: ['settings', 'profile'],
  autoclear: ['settings', 'autoclear'],
  memory: ['settings', 'memory'],
  mcp: ['settings', 'mcp'],
  skills: ['settings', 'skills'],
  plugins: ['settings', 'plugins'],
  update: ['settings', 'update'],
  usage: ['stats', 'session-1'],
  doctor: ['doctor', 'session-1'],
  context: ['context', 'session-1'],
  developer: ['settings', 'developer'],
  voice: ['settings', 'voice'],
  connection: ['settings', 'connection'],
};

test('every setup target opens its page in the window that shows the conversation, and says so', () =>
  withOpenRequestHost(async ({ ask, window }) => {
    for (const [target, page] of Object.entries(PAGES))
      assert.deepEqual(await ask(target), { opened: [page], receipts: [true], declined: false }, target);
    // No conversation here has a model picker.
    assert.deepEqual(await ask('model'), { opened: [['focus', 'session-1']], receipts: [false], declined: false });
    window.addEventListener(OPEN_MODEL_PICKER_EVENT, (event) => event.preventDefault());
    assert.deepEqual(await ask('model'), { opened: [['focus', 'session-1']], receipts: [true], declined: false });
    assert.deepEqual((await ask('no-such-page')).receipts, [false]);
  }));

test('a window that does not show the conversation leaves the page to another app', () =>
  withOpenRequestHost(async ({ ask }) => {
    assert.deepEqual(await ask('providers', 'session-2'), { opened: [], receipts: [], declined: true });
  }));

test('a page another window claimed is not opened again', () =>
  withOpenRequestHost(async ({ ask }) => {
    assert.deepEqual(await ask('providers'), { opened: [], receipts: [], declined: false });
  }, false));
