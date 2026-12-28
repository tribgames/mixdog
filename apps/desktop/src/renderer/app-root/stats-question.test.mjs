// The question about the shared statistics on a new install, where it follows the starter guide. In an update's place:
// release-news.test.mjs.
import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import { fakeCoreConfig } from '../test-support/fake-core-config.mjs';
import { installTestDom } from '../test-support/test-dom.mjs';

const { window, document } = installTestDom(null, {
  expose: [
    'navigator',
    'Element',
    'HTMLElement',
    'HTMLInputElement',
    'HTMLTextAreaElement',
    'Node',
    'Event',
    'KeyboardEvent',
    'MutationObserver',
  ],
  globals: { getComputedStyle: (...asked) => window.getComputedStyle(...asked) },
});
window.matchMedia ??= () => ({ matches: false, addEventListener() {}, removeEventListener() {} });
window.Element.prototype.checkVisibility ??= () => true;
Object.defineProperty(window.navigator, 'userAgent', { configurable: true, value: 'Electron' });
const { createRoot } = await import('react-dom/client');
const { announceStarterGuideGone, STARTER_GUIDE_STORAGE_KEY } = await import('../starter-guide-gate.ts');
const { _forgetStatsForTest, readStatsSharing, statsAsked } = await import('../shared-stats.ts');
const { OPEN_SHARED_STATS_EVENT, openSharedStats } = await import('../shared-stats-window.ts');
const { useStatsQuestion } = await import('./use-stats-question.tsx');

test.after(() => window.close());

const titles = () => [...document.querySelectorAll('.mx-dialog-card h2')].map((title) => title.textContent);
const press = (label) =>
  act(async () =>
    [...document.querySelectorAll('.mx-dialog-card button')].find(({ textContent }) => textContent === label).click()
  );
const settle = () =>
  act(async () => {
    for (let i = 0; i < 20; i += 1) await new Promise((resolve) => setTimeout(resolve, 5));
  });

/** The window on a core that says `sharing` of the statistics. `read` stands before its answer, `core` pushes to it. */
async function mount(t, sharing, { save, read, core = fakeCoreConfig({}), start = null, guide, ahead = true } = {}) {
  _forgetStatsForTest();
  window.localStorage.clear();
  if (guide) window.localStorage.setItem(STARTER_GUIDE_STORAGE_KEY, JSON.stringify(guide));
  const calls = [];
  const reads = [];
  window.mixdogDesktop = {
    sections: core.sections,
    readCapabilities: async (asked) => {
      reads.push(asked.length);
      await read?.();
      return asked.map(() => ({ ok: true, value: { sharing } }));
    },
    invokeCapability: async ({ capability, args }) => {
      calls.push([capability, ...args]);
      if (save) await save();
      return { value: { offered: true, joined: args[0], asked: true } };
    },
    noteShownOnce: async (...fact) => void calls.push(fact),
  };
  if (ahead) await readStatsSharing();
  function Probe({ free }) {
    return useStatsQuestion({ free, start, focusComposer: () => calls.push('composer') }).question;
  }
  const root = createRoot(document.body.appendChild(document.createElement('div')));
  t.after(() => act(async () => root.unmount()));
  const render = (free) => act(async () => root.render(React.createElement(Probe, { free })));
  await render(true);
  return { calls, reads, render };
}
const guideGoes = async () => {
  await act(async () => announceStarterGuideGone());
  await settle();
};

test('“Join and view statistics” takes part at once; a failure is told and can be tried again', async (t) => {
  let down = true;
  const { calls } = await mount(
    t,
    { offered: true, joined: false },
    { save: () => (down ? Promise.reject(new Error('The core is not reachable.')) : undefined) }
  );
  await guideGoes();
  await press('Join and view statistics');
  assert.deepEqual(titles(), ['Join statistics']);
  assert.ok(document.querySelector('.mx-dialog-notes').textContent.trim());
  assert.equal(statsAsked(), false);
  down = false;
  await press('Join and view statistics');
  assert.deepEqual(titles(), []);
  assert.deepEqual(calls, [['setStatsSharing', true], ['setStatsSharing', true], 'composer']);
  assert.equal(statsAsked(), true);
  await guideGoes();
  assert.deepEqual(titles(), [], 'it is not asked again');
});

test('who joined in another window or on another device is not asked to again', async (t) => {
  let opened = 0;
  const count = () => {
    opened += 1;
  };
  window.addEventListener(OPEN_SHARED_STATS_EVENT, count);
  t.after(() => window.removeEventListener(OPEN_SHARED_STATS_EVENT, count));
  const sharing = { offered: true, joined: false, asked: true };
  await mount(t, sharing);
  sharing.joined = true;
  await act(async () => openSharedStats());
  await settle();
  assert.deepEqual([titles(), opened], [[], 1]);
});

test('opening the statistics without taking part asks each time, and opens them only once he does', async (t) => {
  let opened = 0;
  const count = () => {
    opened += 1;
  };
  window.addEventListener(OPEN_SHARED_STATS_EVENT, count);
  t.after(() => window.removeEventListener(OPEN_SHARED_STATS_EVENT, count));
  await mount(t, { offered: true, joined: false, asked: true });
  const open = async () => {
    await act(async () => openSharedStats());
    await settle();
  };
  for (let time = 0; time < 2; time += 1) {
    await open();
    assert.deepEqual([titles(), opened], [['Join statistics'], 0]);
    await press('Later');
    assert.deepEqual([titles(), opened], [[], 0]);
  }
  await open();
  await press('Join and view statistics');
  assert.deepEqual([titles(), opened], [[], 1]);
  await open();
  assert.deepEqual([titles(), opened], [[], 2]);
});
