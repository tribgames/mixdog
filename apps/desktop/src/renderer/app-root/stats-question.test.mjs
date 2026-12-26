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
const { announceStarterGuideGone, setStarterGuideBlocking, STARTER_GUIDE_STORAGE_KEY } = await import(
  '../starter-guide-gate.ts'
);
const { _forgetStatsForTest, readStatsSharing, statsAsked } = await import('../shared-stats.ts');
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

test('“Later” is told to every client of the core, and it is not asked again', async (t) => {
  const { calls } = await mount(t, { offered: true, joined: false });
  await guideGoes();
  await press('Later');
  assert.deepEqual([titles(), calls, statsAsked()], [[], [['statsAsked', true], 'composer'], true]);
  await guideGoes();
  assert.deepEqual(titles(), []);
});

test('answered at another client it goes at once, and where it was answered before it does not come', async (t) => {
  const core = fakeCoreConfig({});
  const { calls } = await mount(t, { offered: true, joined: false }, { core });
  await guideGoes();
  assert.deepEqual(titles(), ['Join statistics']);
  // “Later”, “Join” and the switch in the settings alike: the core marks all three.
  await act(async () => core.tell({ statsAsked: true }));
  assert.deepEqual([titles(), calls, statsAsked()], [[], ['composer'], true]);

  await mount(t, { offered: true, joined: false, asked: true });
  await guideGoes();
  assert.deepEqual([titles(), statsAsked()], [[], true]);
});

test('a failed read asks again at the next connection', async (t) => {
  let down = true;
  const core = fakeCoreConfig({});
  const read = () => (down ? Promise.reject(new Error('gone')) : undefined);
  await mount(t, { offered: true, joined: false }, { core, read });
  await guideGoes();
  assert.deepEqual([titles(), statsAsked()], [[], false]);
  down = false;
  await act(async () => {
    core.lose();
    core.connect();
  });
  await settle();
  assert.deepEqual(titles(), ['Join statistics']);
});

test('it waits while an approval waits for the person, and while he types', async (t) => {
  const waits = document.body.appendChild(document.createElement('div'));
  waits.className = 'approval-prompt';
  const field = document.body.appendChild(document.createElement('textarea'));
  t.after(() => field.remove());
  await mount(t, { offered: true, joined: false });
  field.focus();
  await guideGoes();
  assert.deepEqual(titles(), [], 'the approval');
  field.value = 'Hello';
  field.dispatchEvent(new window.Event('input', { bubbles: true }));
  await act(async () => waits.remove());
  await settle();
  assert.deepEqual([titles(), document.activeElement], [[], field], 'the words');
  await act(async () => field.blur());
  await settle();
  assert.deepEqual(titles(), ['Join statistics']);
});

test('the window of a server does not ask: the statistics are this PC’s', async (t) => {
  const { reads } = await mount(t, { offered: true, joined: false }, { ahead: false });
  window.mixdogDesktop.connection = { kind: 'ssh' };
  await guideGoes();
  assert.deepEqual([titles(), reads], [[], []]);
});

test('a phone, which has no guide, asks once its start is over, unless the PC has answered', async (t) => {
  const phone = (value) => Object.defineProperty(window.navigator, 'userAgent', { configurable: true, value });
  phone('Mozilla/5.0 (Linux; Android 15) Mobile');
  t.after(() => phone('Electron'));
  const options = { start: 'plain', ahead: false };
  const answered = await mount(t, { offered: true, joined: false, asked: true }, options);
  await settle();
  assert.deepEqual([titles(), answered.reads.length], [[], 1]);
  const told = await mount(
    t,
    { offered: true, joined: false },
    { ...options, core: fakeCoreConfig({ statsAsked: true }) }
  );
  await settle();
  assert.deepEqual([titles(), told.reads], [[], []], 'it has said so itself');
  const news = await mount(t, { offered: true, joined: false }, { ...options, start: null });
  await settle();
  assert.deepEqual([titles(), news.reads], [[], []], 'the news of an update come first');
  await mount(t, { offered: true, joined: false }, options);
  await settle();
  assert.deepEqual(titles(), ['Join statistics']);
});

test('a start asks by itself where the guide is gone already; one it still follows does after an update that only mends', async (t) => {
  const options = { start: 'plain', ahead: false };
  await mount(t, { offered: true, joined: false }, { ...options, guide: { closed: true } });
  await settle();
  assert.deepEqual(titles(), ['Join statistics']);
  await press('Later');
  const guided = await mount(t, { offered: true, joined: false }, { ...options, guide: { welcomed: true } });
  await settle();
  assert.deepEqual([titles(), guided.reads], [[], []], 'postponed');
  await mount(t, { offered: true, joined: false }, { ...options, start: 'mended', guide: { welcomed: true } });
  await settle();
  assert.deepEqual(titles(), ['Join statistics']);
});

test('a question that waited does not come over a tour', async (t) => {
  t.after(() => setStarterGuideBlocking(false));
  const { render } = await mount(t, { offered: true, joined: false });
  await render(false);
  await guideGoes();
  await act(async () => setStarterGuideBlocking(true));
  await render(true);
  assert.deepEqual(titles(), []);
  await act(async () => setStarterGuideBlocking(false));
  assert.deepEqual(titles(), ['Join statistics']);
});
