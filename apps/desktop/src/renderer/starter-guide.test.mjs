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
const { resetMixyStatus } = await import('./mixy-identity.ts');
const { useStarterGuideBlocking } = await import('./starter-guide-gate.ts');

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

// jsdom lays nothing out: what a test puts on the screen has a size, the rest has none.
dom.window.Element.prototype.getBoundingClientRect = function () {
  return this.matches('[data-on-screen]')
    ? { top: 10, left: 10, right: 110, bottom: 30, width: 100, height: 20 }
    : { top: 0, left: 0, right: 0, bottom: 0, width: 0, height: 0 };
};
/** Puts markup on the screen; returns what takes it away again. */
function show(markup) {
  const place = document.createElement('div');
  place.innerHTML = markup;
  for (const element of place.querySelectorAll('button, .mx-dialog-card')) element.dataset.onScreen = '';
  document.body.append(place);
  return () => place.remove();
}
const VIEWS = {
  projects: '<button class="session-panel-action projects-add"></button>',
  workflows:
    '<div class="workflows-packs"></div><section class="workflows-models"><button class="schedules-row"></button></section><button data-agent-id="maintainer"></button>',
  extensions: '<div class="extensions-pane" data-surface-active="true"><button class="settings-group"></button></div>',
  connection: '<button data-connect-device></button>',
};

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
    views = {},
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
  /** The place that shows: the tour opens another over it. */
  let closePlace = () => {};
  const place = (id) => {
    closePlace();
    closePlace = views[id] ? show(views[id]) : () => {};
  };
  const props = { settingsOpen: false, replay: 0 };
  const container = document.createElement('div');
  document.body.append(container);
  const root = createRoot(container);
  const render = (change = {}) =>
    act(async () => {
      Object.assign(props, change);
      root.render(
        React.createElement(StarterGuide, {
          descriptors: new Map(),
          onboardingActive,
          ...props,
          onOpenView: (id) => {
            opened.views.push(id);
            place(id);
          },
          onOpenSettings: (section) => {
            opened.settings.push(section);
            place(section);
          },
          onCloseSettings: () => {
            opened.settingsClosed += 1;
          },
        })
      );
    });
  t.after(async () => {
    closePlace();
    await act(async () => root.unmount());
    container.remove();
  });
  await render();
  await settle();
  return { opened, render, saved, closePlace: () => closePlace() };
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

test('a stop whose control never appears leaves the tour and its count, and does not finish its section', async (t) => {
  const { saved } = await mount(t, { connected: true });
  assert.match(document.querySelector('.starter-welcome').textContent, /5 places/);
  await click(button('Later'));
  await click(pill());
  await click(steps()[1]);
  assert.equal(tourCount(), 'Agents 1/2');
  await elapse(2700);
  assert.equal(tourCount(), 'Agents 1/1');
  await elapse(2700);
  assert.equal(tourCount(), undefined);
  assert.deepEqual(saved.at(-1).visited, []);
});

test('the tour goes on after what a lit control opened, reopens a closed panel, and passes a closed Settings', async (t) => {
  const { opened, saved, render, closePlace } = await mount(t, { connected: true, views: VIEWS });
  await click(button('Start'));
  await elapse(0);
  assert.equal(tourCount(), 'Projects 1/5');

  const closeDialog = show('<div class="mx-dialog-card"></div>');
  await elapse(0);
  assert.equal(tourCount(), undefined, 'out of the way of the dialog');
  closeDialog();
  await elapse(0);
  assert.equal(tourCount(), 'Agents 2/5');
  assert.deepEqual(saved.at(-1).visited, ['project']);

  closePlace();
  await elapse(0);
  assert.deepEqual(opened.views, ['projects', 'workflows', 'workflows']);
  assert.equal(tourCount(), 'Agents 2/5');
  await click(button('Next'));
  assert.equal(tourCount(), 'Agents 3/5');
  await elapse(0);
  await click(button('Next'));
  assert.equal(tourCount(), 'Connect your phone 4/5');
  assert.deepEqual(opened.settings, ['connection']);
  await render({ settingsOpen: true });
  await elapse(0);
  await render({ settingsOpen: false });
  assert.equal(tourCount(), 'Extensions 5/5');
  await click(button('Skip'));
  assert.equal(tourCount(), undefined);
  assert.deepEqual(saved.at(-1).visited, ['project', 'workflow', 'remote']);
});

test('the card takes the focus back after what the lit control opened, also with the next stop at once', async (t) => {
  await mount(t, { connected: true, views: VIEWS });
  await click(button('Start'));
  await elapse(0);
  const card = () => document.querySelector('.starter-tour-card');
  assert.equal(document.activeElement, card());
  const behind = document.querySelector('.projects-add');
  behind.focus();
  const closeDialog = show('<div class="mx-dialog-card"></div>');
  await elapse(0);
  assert.equal(card(), null);
  assert.equal(document.activeElement, behind, 'the dialog has the focus to itself');
  closeDialog();
  await elapse(0);
  assert.equal(tourCount(), 'Agents 2/5');
  assert.equal(document.activeElement, card());
});

test('Settings asked for outside the tour, and a dismissed guide, end a stop in the Settings window', async (t) => {
  const { opened } = await mount(t, { connected: true, views: VIEWS });
  let blocking;
  const probe = createRoot(document.createElement('div'));
  const Probe = () => {
    blocking = useStarterGuideBlocking();
    return null;
  };
  await act(async () => probe.render(React.createElement(Probe)));
  t.after(() => act(async () => probe.unmount()));
  // Settings have a window of their own.
  window.mixdogDesktop.separate = { open: async () => {}, close() {}, on: () => () => {} };
  const toSettings = async () => {
    await click(pill());
    await click(steps()[2]);
  };
  await click(button('Later'));
  assert.equal(blocking, false);

  await toSettings();
  assert.equal(blocking, true);
  await act(async () => window.dispatchEvent(new CustomEvent('mixdog:settings-tour', { detail: { what: 'skip' } })));
  assert.equal(blocking, false);

  await toSettings();
  assert.equal(blocking, true);
  await click(document.querySelector('.starter-guide-close'));
  await click(button('Close'));
  assert.equal(blocking, false);
  assert.equal(opened.settingsClosed, 1);
  assert.equal(pill(), null);
});

test('the whole tour starts again after the guide was finished', async (t) => {
  const done = { closed: true, welcomed: true, visited: ['project', 'workflow', 'extensions', 'remote'] };
  const { render } = await mount(t, { disk: done, connected: true, views: VIEWS });
  assert.equal(pill(), null);
  await render({ replay: 1 });
  await settle();
  assert.equal(tourCount(), 'Projects 1/5');
});
