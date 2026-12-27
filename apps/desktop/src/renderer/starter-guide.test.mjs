import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import { JSDOM } from 'jsdom';
import { toolModulesSource } from './test-support/test-dom.mjs';

const dom = new JSDOM('<!doctype html><html><body></body></html>', {
  url: 'https://mixdog.test/',
  pretendToBeVisual: true,
});
for (const name of ['window', 'document', 'Element', 'HTMLElement', 'Node', 'MutationObserver', 'CustomEvent']) {
  globalThis[name] = name === 'window' ? dom.window : dom.window[name];
}
globalThis.IS_REACT_ACT_ENVIRONMENT = true;
const { createRoot } = await import('react-dom/client');
const { StarterGuide } = await import('./StarterGuide.tsx');
const { resetSidebarReferenceCache } = await import('./sidebar-reference-cache.ts');
const { resetMixyStatus } = await import(
  './mixy-identity.ts'
);

test.after(() => dom.window.close());

// The tour measures how long a control has been missing on `performance.now`: a test that checks what it does when that time has
// passed moves that clock instead of waiting the time out (the frames that read it still run).
let clockSkew = 0;
const realNow = performance.now.bind(performance);
performance.now = () => realNow() + clockSkew;
test.after(() => {
  performance.now = realNow;
});
test.afterEach(() => {
  clockSkew = 0;
});
async function elapse(ms) {
  clockSkew += ms;
  await act(async () => new Promise((resolve) => setTimeout(resolve, 60)));
}

async function settle() {
  await act(async () => {
    for (let index = 0; index < 6; index += 1) await new Promise((resolve) => setTimeout(resolve, 0));
  });
}

const FRESH = { closed: false, welcomed: false, visited: [] };

/** The provider setup and the project list reach the guide as the core's pushed sections, not capability reads. */
function referenceSections(providerSetup, projects) {
  const core = toolModulesSource();
  core.publishSection('providerSetup', providerSetup);
  core.publishSection('projects', projects);
  return core.sections;
}

async function mount(
  t,
  {
    connected = false,
    projects = [],
    clearStorage = true,
    onboardingActive = false,
    disk = FRESH,
    completed = true,
    statusError = false,
    saveError = false,
    mixy = true,
  } = {}
) {
  if (clearStorage) window.localStorage.clear();
  // A guide mounted earlier in the same test hears these resets.
  await act(async () => {
    resetSidebarReferenceCache();
    resetMixyStatus();
  });
  const saved = [];
  window.mixdogDesktop = {
    invokeCapability: async ({ capability, args }) => {
      if (capability === 'saveStarterGuideState') {
        saved.push(args[0]);
        if (saveError) throw new Error('save rejected');
      }
      if (capability === 'getOnboardingStatus') {
        if (statusError) throw new Error('status rejected');
        return { value: { completed, starterGuide: disk } };
      }
      if (capability === 'getLeadStatus') return { value: { created: mixy } };
      return { value: {} };
    },
    sections: referenceSections({ api: [], oauth: [{ id: 'openai', authenticated: connected }] }, projects),
  };
  const opened = { views: [], settings: [], settingsClosed: 0, saved };
  const container = document.createElement('div');
  document.body.append(container);
  const root = createRoot(container);
  const render = () =>
    act(async () =>
      root.render(
        React.createElement(StarterGuide, {
          descriptors: new Map(),
          onboardingActive,
          onOpenView: (id) => opened.views.push(id),
          onOpenSettings: (section) => opened.settings.push(section),
          onCloseSettings: () => {
            opened.settingsClosed += 1;
          },
        })
      )
    );
  t.after(async () => {
    await act(async () => root.unmount());
    container.remove();
  });
  await render();
  await settle();
  return { opened, render, saved };
}

const pill = () => document.querySelector('.starter-guide-toggle');
const steps = () => [...document.querySelectorAll('.starter-guide-step')];
const tourCount = () => document.querySelector('.starter-tour-card .starter-tour-count')?.textContent;

function button(text) {
  const found = [...document.querySelectorAll('button')].find((entry) => entry.textContent.trim() === text);
  assert.ok(found, `Missing button: ${text}`);
  return found;
}

async function click(element) {
  await act(async () => element.click());
}

// jsdom has no ResizeObserver: this one reports a resize when the test says so.
const resizeObservers = new Set();
globalThis.ResizeObserver = class {
  constructor(callback) {
    this.callback = callback;
  }
  observe() {
    resizeObservers.add(this);
  }
  disconnect() {
    resizeObservers.delete(this);
  }
};

test('a stop whose control never appears leaves the tour and its count', async (t) => {
  await mount(t);
  await click(button('Maybe later'));
  await click(pill());
  await click(steps()[2]);
  assert.equal(tourCount(), '1/3');
  await elapse(2700);
  assert.equal(tourCount(), '1/2');
});
