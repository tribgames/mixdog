import assert from 'node:assert/strict';
import test from 'node:test';
import { installTestDom } from './test-support/test-dom.mjs';

const { dom } = installTestDom(null, {
  html: '<html><body></body></html>',
  jsdom: { url: 'https://mixdog.test/' },
  expose: ['Node', 'navigator', 'MutationObserver'],
  actEnvironment: false,
});
globalThis.ResizeObserver = class {
  observe() {}
  unobserve() {}
  disconnect() {}
};
globalThis.IS_REACT_ACT_ENVIRONMENT = true;
dom.window.HTMLElement.prototype.getBoundingClientRect = () => ({
  x: 10,
  y: 500,
  top: 500,
  left: 10,
  right: 610,
  bottom: 600,
  width: 600,
  height: 100,
});
const { default: React, act, useRef } = await import('react');
const { createRoot } = await import('react-dom/client');
const { ComposerAddMenu } = await import('./ComposerAddMenu.tsx');

async function mountSkillMenu() {
  const selected = [];
  const goals = [];
  const attached = { count: 0 };
  window.mixdogDesktop = {
    invokeCapability: async (request) => {
      assert.deepEqual(request, { capability: 'skillsStatus', sessionId: 'menu-session', args: [{ scoped: true }] });
      return {
        value: {
          skills: [
            { name: 'pdf', state: 'inUse' },
            { name: 'off', state: 'off' },
            { name: 'elsewhere', state: 'inUse', scope: ['C:/other'], activeHere: false },
            { name: 'plugin-elsewhere', state: 'inUse', inheritedScope: ['C:/other'], activeHere: false },
          ],
        },
      };
    },
  };
  function Harness() {
    const anchor = useRef(null);
    return React.createElement(
      'form',
      { ref: anchor },
      React.createElement(ComposerAddMenu, {
        anchor,
        disabled: false,
        goalDisabled: false,
        sessionId: 'menu-session',
        projectPath: 'C:/project',
        onAttach: () => {
          attached.count += 1;
        },
        onSkill: (name) => selected.push(name),
        onGoal: async (command) => {
          goals.push(command);
          return false;
        },
        onMore() {},
      })
    );
  }
  const host = document.createElement('main');
  document.body.append(host);
  const root = createRoot(host);
  const click = async (node) => act(async () => node.click());
  await act(async () => root.render(React.createElement(Harness)));
  const trigger = host.querySelector('button');
  const items = () => [...document.querySelectorAll('[role="menuitem"]')];
  const close = async () => {
    await act(async () => root.unmount());
    host.remove();
  };
  return { selected, goals, attached, click, trigger, items, close };
}

test('add menu attaches files from its first item', async () => {
  const { attached, click, trigger, items, close } = await mountSkillMenu();
  try {
    await click(trigger);
    await click(items()[0]);
    assert.equal(attached.count, 1);
  } finally {
    await close();
  }
});
