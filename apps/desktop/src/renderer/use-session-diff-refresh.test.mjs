import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import { createRoot } from 'react-dom/client';
import { installTestDom } from './test-support/test-dom.mjs';
import { useSessionDiffRefresh } from './use-session-diff-refresh.ts';
import { createRendererClock } from '../../scripts/test-renderer-clock.mjs';

function Probe(props) {
  const state = useSessionDiffRefresh(props);
  props.onRender?.(state);
  return React.createElement('output', null, `${state.loading}|${state.result?.patch || ''}|${state.error}`);
}

function harness(t, invokeCapability, desktop = {}) {
  const clock = createRendererClock();
  const { dom, restore } = installTestDom(null, {
    html: '<!doctype html><main></main>',
    jsdom: { pretendToBeVisual: true },
  });
  let visibility = 'visible';
  Object.defineProperty(dom.window.document, 'visibilityState', { configurable: true, get: () => visibility });
  dom.window.setInterval = clock.win.setInterval;
  dom.window.clearInterval = clock.win.clearInterval;
  dom.window.setTimeout = clock.win.setTimeout;
  dom.window.clearTimeout = clock.win.clearTimeout;
  dom.window.mixdogDesktop = {
    // The test window's section store reads the agent catalog through the same call.
    invokeCapability: async (request) =>
      request.capability === 'getSessionReviewDiff' ? invokeCapability(request) : { value: null },
    ...desktop,
  };
  const root = createRoot(dom.window.document.querySelector('main'));
  t.after(async () => {
    await act(async () => root.unmount());
    restore();
  });
  const base = { sessionId: 'session', active: true, revision: 'first' };
  return {
    clock,
    win: dom.window,
    render: (props = {}) => act(async () => root.render(React.createElement(Probe, { ...base, ...props }))),
    empty: () => act(async () => root.render(null)),
    text: () => dom.window.document.querySelector('main').textContent,
    visibility: (value) =>
      act(async () => {
        visibility = value;
        dom.window.document.dispatchEvent(new dom.window.Event('visibilitychange'));
      }),
    advance: (ms) => act(async () => clock.advance(ms)),
    settle: (work) =>
      act(async () => {
        work();
        await clock.settle();
      }),
  };
}

test('session diffs do no hidden, timer or focus polling and read only on change signals', async (t) => {
  let calls = 0;
  const view = harness(t, async () => {
    calls += 1;
    return { value: { supported: true, files: [], patch: `patch-${calls}` } };
  });
  const id = 'signals';
  await view.visibility('hidden');
  await view.render({ sessionId: id });
  await view.advance(20_000);
  assert.equal(calls, 0);
  assert.equal(view.clock.timers.size, 0);
  await view.visibility('visible');
  assert.equal(calls, 1);
  assert.match(view.text(), /patch-1/);
  // Busy, idle time, focus and visibility flips start nothing without a signal.
  await view.advance(60_000);
  await view.visibility('hidden');
  await view.visibility('visible');
  await act(async () => view.win.dispatchEvent(new view.win.Event('focus')));
  await view.advance(60_000);
  assert.equal(calls, 1);
  // A signal while hidden is caught up on return.
  await view.visibility('hidden');
  await view.render({ sessionId: id, revision: 'second' });
  await view.advance(20_000);
  assert.equal(calls, 1);
  await view.visibility('visible');
  await view.advance(1_000);
  assert.equal(calls, 2);
  await view.render({ sessionId: id, revision: 'second', active: false });
  await view.advance(60_000);
  assert.equal(calls, 2);
  assert.equal(view.clock.timers.size, 0);
});

test('a read that failed without a core connection is repeated once it is back', async (t) => {
  let calls = 0;
  let online = false;
  let push;
  const view = harness(
    t,
    async () => {
      calls += 1;
      if (!online) throw new Error('offline');
      return { value: { supported: true, files: [], patch: 'answered' } };
    },
    {
      sections: {
        snapshot: async () => ({ status: 'reconnecting', entries: [] }),
        subscribe: (listener) => {
          push = listener;
          return () => {};
        },
      },
    }
  );
  await view.render({ sessionId: 'offline-start' });
  assert.match(view.text(), /offline/);
  assert.equal(calls, 1);
  online = true;
  await view.settle(() => push({ kind: 'status', status: 'ready' }));
  assert.match(view.text(), /answered/);
  await view.settle(() => push({ kind: 'status', status: 'reconnecting' }));
  await view.settle(() => push({ kind: 'status', status: 'ready' }));
  assert.equal(calls, 2, 'an answered signal is not read again');
});

test("a new session never presents the previous session's diff or an unconfirmed empty result", async (t) => {
  const requests = [];
  const view = harness(t, () => {
    const request = Promise.withResolvers();
    requests.push(request);
    return request.promise;
  });
  await view.render({ sessionId: 'first-initial-diff' });
  await view.settle(() =>
    requests[0].resolve({
      value: { supported: true, files: [], patch: 'previous-session' },
    })
  );
  const frames = [];
  await view.render({
    sessionId: 'second-initial-diff',
    onRender: ({ result, loading, error }) => frames.push({ result, loading, error }),
  });
  assert.ok(frames.length);
  for (const frame of frames) {
    assert.equal(frame.result, null);
    assert.equal(frame.loading, true);
    assert.equal(frame.error, '');
  }
  await view.settle(() =>
    requests[1].resolve({
      value: { supported: true, files: [], patch: 'next-session' },
    })
  );
  assert.match(view.text(), /next-session/);
});
