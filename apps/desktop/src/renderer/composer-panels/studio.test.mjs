import assert from 'node:assert/strict';
import test from 'node:test';
import { installTestDom } from '../test-support/test-dom.mjs';

const { restore } = installTestDom(null, {
  jsdom: { pretendToBeVisual: true },
  expose: ['navigator', 'Node', 'Element', 'HTMLElement', 'Event', 'CustomEvent', 'MouseEvent', 'MutationObserver'],
});
test.after(() => restore());
globalThis.getComputedStyle = window.getComputedStyle.bind(window);

const { default: React, act } = await import('react');
const { createRoot } = await import('react-dom/client');
const { ComposerElementActionsProvider } = await import('../composer-element-actions.ts');
const { DESKTOP_TOAST_EVENT } = await import('../desktop-toasts.tsx');
const { default: StudioPanel } = await import('./studio.tsx');

const SECOND = 1_000;
const MINUTE = 60 * SECOND;
const run = (id, status, more = {}) => ({
  id,
  status,
  kind: 'image',
  lane: 'gpt',
  model: 'gpt-image-2',
  prompt: `Work ${id}`,
  options: {},
  progress: 0,
  assetId: null,
  error: null,
  startedAt: Date.now() - 38 * SECOND,
  ...more,
});

/** The panel over a core that pushes `runs`, with what was asked of the core, the Studio and the app's shell. */
async function open(t, runs, { answer = async () => null, self = null, ...props } = {}) {
  const listeners = new Set();
  let revision = 0;
  const calls = [];
  window.mixdogDesktop = {
    separate: self && { self },
    mediaUrl: (id, variant) => `mixdog-media://${variant}/${id}`,
    async invokeCapability({ capability, args }) {
      calls.push([capability, ...args]);
      return { value: await answer(capability) };
    },
    sections: {
      core: async () => false,
      snapshot: async () => ({ status: 'ready', entries: [] }),
      subscribe(listener) {
        listeners.add(listener);
        return () => listeners.delete(listener);
      },
    },
  };
  const push = (...values) =>
    act(async () => {
      const changes = values.map((value) => {
        const entry = { section: 'mediaJobs', key: value.id, revision: ++revision, value };
        return { section: 'mediaJobs', key: value.id, entry };
      });
      for (const listener of listeners) listener({ kind: 'sections', changes });
    });
  const asked = [];
  const hear = ({ detail }) => asked.push(['toast', detail.text]);
  window.addEventListener(DESKTOP_TOAST_EVENT, hear);
  const descriptors = new Map([['studio', { id: 'studio', onActivate: (active) => asked.push(['studio', active]) }]]);
  const host = document.createElement('section');
  document.body.append(host);
  const root = createRoot(host);
  t.after(async () => {
    await act(async () => root.unmount());
    window.removeEventListener(DESKTOP_TOAST_EVENT, hear);
    host.remove();
  });
  await act(async () =>
    root.render(
      React.createElement(
        ComposerElementActionsProvider,
        { value: { descriptors, views: [] } },
        React.createElement(StudioPanel, { readOnly: false, close: () => asked.push(['close']), ...props })
      )
    )
  );
  await push(...runs);
  const row = (id) =>
    [...host.querySelectorAll('[role="listitem"]')].find(
      (item) => item.querySelector('.agent-pool-name').textContent === `Work ${id}`
    );
  return {
    host,
    calls,
    asked,
    push,
    row,
    names: () => [...host.querySelectorAll('.agent-pool-name')].map(({ textContent }) => textContent),
    state: (id) => row(id).querySelector('.agent-activity-status').textContent,
    cancelOf: (id) => row(id).querySelector('.studio-run-cancel'),
    press: (button) => act(async () => button.click()),
  };
}

test('what is under way comes first with how far it is and for how long, and a share nobody gave is not shown', async (t) => {
  const panel = await open(t, [
    run('done', 'done', { assetId: 'a1', endedAt: Date.now() - 2 * MINUTE }),
    run('waits', 'queued', { startedAt: null }),
    run('older', 'running', { startedAt: Date.now() - 98 * SECOND }),
    run('newer', 'running', { progress: 62 }),
    run('gone', 'canceled'),
  ]);
  assert.deepEqual(panel.names(), ['Work newer', 'Work older', 'Work waits', 'Work done']);
  assert.match(panel.state('newer'), /^62%·0:3\d$/);
  assert.equal(panel.row('newer').querySelector('.studio-run-meter > i').style.width, '62%');
  assert.match(panel.state('older'), /^1:3\d$/);
  assert.equal(panel.row('older').querySelector('.studio-run-meter'), null);
  assert.equal(panel.state('waits'), 'Queued');
  const chip = panel.host.querySelector('.composer-island-tab');
  assert.match(chip.textContent, /^Studio.*3/, 'the count is of what is under way');
  assert.ok(chip.querySelector('.composer-island-mark-slot'));
});

test('a finished run shows its small picture and its age, and a failed one its reason', async (t) => {
  const panel = await open(t, [
    run('drawn', 'done', { assetId: 'a1', endedAt: Date.now() - 2 * MINUTE }),
    run('spoken', 'done', { kind: 'audio', assetId: 'a2', endedAt: Date.now() - 3 * MINUTE }),
    run('refused', 'failed', { error: 'content policy', endedAt: Date.now() }),
  ]);
  assert.deepEqual(panel.names(), ['Work refused', 'Work drawn', 'Work spoken'], 'the latest end first');
  assert.equal(panel.state('drawn'), '2m ago');
  assert.equal(panel.row('drawn').querySelector('img').getAttribute('src'), 'mixdog-media://thumb/a1');
  assert.equal(panel.row('spoken').querySelector('img'), null, 'a sound has no picture');
  assert.equal(panel.state('refused'), 'Failed');
  assert.equal(panel.row('refused').querySelector('.studio-run-reason').textContent, 'content policy');
  assert.equal(panel.cancelOf('drawn') ?? panel.cancelOf('refused'), null);
  assert.equal(panel.host.querySelector('.composer-island-mark-slot'), null);

  await panel.push(run('drawn', 'running'));
  assert.equal(panel.names()[0], 'Work drawn', 'the rows follow what the core pushes');
});

test('cancel asks the core once, and tells of a run it could no longer stop', async (t) => {
  let answer;
  const panel = await open(t, [run('a', 'running'), run('b', 'queued')], {
    answer: () => new Promise((resolve, reject) => (answer = { resolve, reject })),
  });
  const cancel = panel.cancelOf('a');
  await act(async () => {
    cancel.click();
    cancel.click();
  });
  assert.deepEqual(panel.calls, [['cancelMediaJob', 'a']]);
  assert.equal(panel.cancelOf('a').disabled, true);
  assert.equal(panel.cancelOf('b').disabled, false);
  await act(async () => answer.resolve({ alreadySubmitted: true }));
  assert.deepEqual(panel.asked, [
    ['toast', 'Could not cancel — this generation was already submitted and will be charged.'],
  ]);
  assert.equal(panel.cancelOf('a').disabled, false);

  await panel.press(panel.cancelOf('b'));
  await act(async () => answer.reject(new Error('gone')));
  assert.deepEqual(panel.asked.at(-1), ['toast', 'gone']);
  await panel.push(run('b', 'canceled'));
  assert.deepEqual(panel.names(), ['Work a']);
});

test('a row closes the panel and brings the Studio forward, but not from a window that has none', async (t) => {
  const panel = await open(t, [run('a', 'running')]);
  await panel.press(panel.row('a').querySelector('button'));
  assert.deepEqual(panel.asked, [['close'], ['studio', false]]);

  const apart = await open(t, [run('a', 'running')], { self: { kind: 'conversation', id: 's1' } });
  const row = apart.row('a').querySelector('button');
  assert.equal(row.disabled, true);
  await apart.press(row);
  assert.deepEqual(apart.asked, []);
});

test('while the link is down the runs can be read and none is cancelled', async (t) => {
  const panel = await open(t, [run('a', 'running', { progress: 10 })], { readOnly: true });
  assert.match(panel.state('a'), /^10%/);
  assert.equal(panel.cancelOf('a').disabled, true);
  await panel.press(panel.cancelOf('a'));
  assert.deepEqual(panel.calls, []);
});

test('no run says so', async (t) => {
  const panel = await open(t, []);
  assert.equal(panel.host.querySelector('.composer-island-pbody').textContent, 'No works yet.');
  assert.equal(panel.host.querySelector('.composer-island-tab').textContent, 'Studio');
});
