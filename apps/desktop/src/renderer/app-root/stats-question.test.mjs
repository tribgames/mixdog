// The question about the shared statistics on a new install, where it follows the starter guide. In an update's place:
// release-news.test.mjs.
import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import { installTestDom } from '../test-support/test-dom.mjs';

const { window, document } = installTestDom(null, {
  expose: ['navigator', 'Element', 'HTMLElement', 'Node', 'Event', 'KeyboardEvent', 'MutationObserver'],
  globals: { getComputedStyle: (...asked) => window.getComputedStyle(...asked) },
});
window.matchMedia ??= () => ({ matches: false, addEventListener() {}, removeEventListener() {} });
const { createRoot } = await import('react-dom/client');
const { announceStarterGuideGone, setStarterGuideBlocking } = await import('../starter-guide-gate.ts');
const { readStatsSharing, statsAsked } = await import('../shared-stats.ts');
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

/** The window on a core that says `sharing` of the statistics. */
async function mount(t, sharing, { save } = {}) {
  const calls = [];
  window.mixdogDesktop = {
    readCapabilities: async (asked) => asked.map(() => ({ ok: true, value: { sharing } })),
    invokeCapability: async ({ capability, args }) => {
      calls.push([capability, ...args]);
      if (save) await save();
      return { value: { offered: true, joined: args[0] } };
    },
  };
  await readStatsSharing();
  function Probe({ free }) {
    return useStatsQuestion({ free, focusComposer: () => calls.push('composer') }).question;
  }
  const root = createRoot(document.body.appendChild(document.createElement('div')));
  t.after(() => act(async () => root.unmount()));
  const render = (free) => act(async () => root.render(React.createElement(Probe, { free })));
  await render(true);
  return { calls, render };
}
const guideGoes = async () => {
  await act(async () => announceStarterGuideGone());
  await settle();
};

test('without a server for the statistics nothing is asked, and nothing is noted either', async (t) => {
  await mount(t, { offered: false, joined: false });
  await guideGoes();
  assert.deepEqual([titles(), statsAsked()], [[], false]);
});

test('it comes as the guide goes away, once nothing covers the window', async (t) => {
  const { render } = await mount(t, { offered: true, joined: false });
  await act(async () => setStarterGuideBlocking(true));
  await settle();
  assert.deepEqual(titles(), []);
  await render(false);
  await act(async () => setStarterGuideBlocking(false));
  await guideGoes();
  assert.deepEqual(titles(), [], 'Settings, or a popup, stands over the window');
  await render(true);
  assert.deepEqual(titles(), ['Join statistics']);
  assert.equal(statsAsked(), false, 'quitting now leaves it unanswered');
});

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
