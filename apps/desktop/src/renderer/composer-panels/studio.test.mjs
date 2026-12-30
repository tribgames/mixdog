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

test('a run queued behind a refusal says why and until when, and no longer once its lane goes on', async (t) => {
  const waitUntil = new Date(2026, 11, 30, 14, 5).toISOString();
  const waitReason =
    'Dreamina refused a generation: Risk control rejected the request. Mixdog sends no more meanwhile. After the wait it sends one job to see whether that has cleared; the others follow once Dreamina takes it.';
  const panel = await open(t, [run('a', 'queued', { waitingFor: 'providerLimit', waitUntil, waitReason })]);
  const reason = () => panel.row('a').querySelector('.studio-run-reason')?.textContent;
  assert.equal(panel.state('a'), 'Paused until 14:05');
  assert.equal(reason(), 'Dreamina refused a generation: Risk control rejected the request.');
  await panel.push(run('a', 'queued'));
  assert.deepEqual([panel.state('a'), reason()], ['Queued', undefined]);
  const error =
    'Dreamina refused this generation: Risk control rejected the request. Nothing was made. Mixdog does not work around the refusal or send it again by itself: wait a while, then start it again.';
  await panel.push(run('a', 'failed', { error, errorCode: 'MEDIA_REFUSED', endedAt: Date.now() }));
  assert.equal(
    reason(),
    'Dreamina refused it: Risk control rejected the request. Nothing was made. Wait a while, then start it again.'
  );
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
