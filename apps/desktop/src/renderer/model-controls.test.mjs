import assert from 'node:assert/strict';
import test from 'node:test';

import React, { act, useState } from 'react';
import { createRoot } from 'react-dom/client';
import { installTestDom } from './test-support/test-dom.mjs';

const { dom } = installTestDom(null, {
  html: '<!doctype html><html><body></body></html>',
  jsdom: {
    url: 'https://mixdog.test/',
  },
  expose: ['HTMLElement', 'Node'],
  actEnvironment: false,
});
globalThis.HTMLElement.prototype.scrollIntoView = () => {};
globalThis.HTMLElement.prototype.attachEvent = () => {};
globalThis.HTMLElement.prototype.detachEvent = () => {};
Object.defineProperty(globalThis, 'navigator', {
  configurable: true,
  value: dom.window.navigator,
});
globalThis.IS_REACT_ACT_ENVIRONMENT = true;
window.matchMedia = () => ({
  matches: false,
  addEventListener() {},
  removeEventListener() {},
});
window.requestAnimationFrame = (callback) => window.setTimeout(callback, 0);
window.cancelAnimationFrame = (handle) => window.clearTimeout(handle);

const model = {
  provider: 'openai',
  model: 'gpt-fast-handoff-test',
  display: 'Fast handoff test',
  effortOptions: [
    { value: 'high', label: 'High' },
    { value: 'low', label: 'Low' },
  ],
  fastCapable: true,
  fastEfforts: ['high'],
  fastPreferred: false,
  modelParameterOptions: [],
  parameterVariants: [],
  defaultModelParameters: {},
  savedModelParameters: {},
};

function deferred() {
  let resolve;
  let reject;
  const promise = new Promise((next, fail) => {
    resolve = next;
    reject = fail;
  });
  return { promise, resolve, reject };
}

function option(label) {
  return [...document.querySelectorAll('[role="menuitemradio"]')].find((button) => button.textContent.includes(label));
}

const requests = [];
let availableModels = [model];
let providerSetup = { api: [{ id: 'openai', authenticated: true }] };
window.mixdogDesktop = {
  rendererDiagnostic() {},
  listProviderModels: async () => availableModels,
  invokeCapability: async ({ capability }) => {
    assert.equal(capability, 'getProviderSetup');
    return {
      value: providerSetup,
      snapshot: null,
    };
  },
  setFast(enabled) {
    const request = deferred();
    requests.push({ enabled, request });
    return request.promise;
  },
  // A followed session whose lane these tests never feed: an answered call's preview stays until the stream shows its state.
  sessionStreamPosition: async () => ({ epoch: 'unfed', seq: 1, order: 1 }),
};

const { ModelSelector } = await import('./model-controls.tsx');
const { _bootWarmupPendingForTest } = await import('./boot-warmup.ts');
const { invalidateSharedModelCatalogRequest } = await import('./model-catalog-cache.ts');
const { createSessionLane } = await import('../shared/core-lanes/session-lane.ts');
const { sessionReducer } = await import('../../../../packages/protocol-client/src/session-state.ts');
const { createSessionLaneStore, defaultSessionLaneStore, useSessionLane } = await import('./session-lane-store.ts');
const { desktopConversationShellSnapshotsEqual } = await import('./desktop-snapshot-store.ts');

test.beforeEach(() => {
  requests.length = 0;
  availableModels = [model];
  providerSetup = { api: [{ id: 'openai', authenticated: true }] };
  window.localStorage.clear();
  invalidateSharedModelCatalogRequest();
});

test('a mounted picker follows model and effort route feeds, not the running session model', async () => {
  const next = { ...model, model: 'gpt-next-route', display: 'Next route' };
  availableModels = [model, next];
  const id = 'picker-route-feed';
  let route = { provider: model.provider, model: model.model, effort: 'low', fast: false, effortAuto: false };
  let fold = sessionReducer.initial({ thread: { id }, state: { route }, items: [], hasOlder: false });
  const listeners = new Set();
  const client = {
    pendingServerRequests: () => [],
    store: { thread: () => ({ feed: { id, epoch: 'e1', seq: 1 }, order: 1, state: fold }), section: () => undefined },
  };
  const lane = createSessionLane({
    protocol: {
      client: () => client,
      onStoreChange: (listener) => {
        listeners.add(listener);
        return () => listeners.delete(listener);
      },
      onEvent: () => () => {},
      onReplaced: () => () => {},
      call: async () => ({ threads: [] }),
    },
  });
  const store = createSessionLaneStore();
  const stop = store.start((listener) => lane.subscribeSessionStates(listener));
  const publish = async (patch) =>
    act(async () => {
      let off;
      const published = new Promise((resolve) => {
        off = store.subscribe(id, resolve);
      });
      route = { ...route, ...patch };
      // The core publishes the route change and then the frame that carries it (the lane projects at the frame).
      for (const note of [
        { method: 'thread/route/updated', params: { threadId: id, value: route } },
        { method: 'thread/frame', params: { threadId: id, structureChanged: false } },
      ]) {
        fold = sessionReducer.apply(fold, note);
        for (const listener of listeners) listener({ type: 'thread', threadId: id });
      }
      await published;
      off();
    });
  function Harness() {
    const snapshot = useSessionLane(id, store, desktopConversationShellSnapshotsEqual);
    return React.createElement(ModelSelector, {
      ...snapshot,
      sessionId: id,
      fastCapable: true,
      modelDisabled: false,
      tuningDisabled: false,
      invokeResult: (action) => action(),
      applySnapshot() {},
      onOpenSettings() {},
    });
  }
  const host = document.createElement('main');
  document.body.append(host);
  const root = createRoot(host);
  try {
    await publish({});
    await act(async () => root.render(React.createElement(Harness)));
    assert.match(host.querySelector('.model-trigger').textContent, /Fast handoff test/);
    // Another control selects next/high while a running turn still uses the old model.
    await publish({ model: next.model, effort: 'high', sessionProvider: model.provider, sessionModel: model.model });
    assert.match(host.querySelector('.model-trigger').textContent, /Next route/);
    await act(async () => host.querySelector('.model-trigger').click());
    const effortRow = () =>
      [...document.querySelectorAll('.route-sheet-row')].find((row) => row.textContent.includes('Reasoning effort'));
    assert.match(effortRow().textContent, /High/);
    await publish({ effort: 'low' });
    assert.match(effortRow().textContent, /Low/);
    await publish({ model: model.model, effort: 'high' });
    assert.match(host.querySelector('.model-trigger').textContent, /Fast handoff test/);
    assert.match(effortRow().textContent, /High/);
  } finally {
    await act(async () => root.unmount());
    stop();
    lane.dispose();
    store.clear();
    host.remove();
  }
});

/** One followed session's ordered stream (the client library's fold, the desktop lane, the window's lane store) under the real
 *  picker. Every note the core sends moves the connection's received position; the lane publishes at the core's frames. */
async function mountedStreamPicker(id, state, body) {
  let seq = 1;
  let epoch = { epoch: 'e1', order: 1 };
  let fold = sessionReducer.initial({ thread: { id }, state, items: [], hasOlder: false });
  const listeners = new Set();
  const client = {
    pendingServerRequests: () => [],
    store: {
      thread: () => ({ feed: { id, epoch: epoch.epoch, seq }, order: epoch.order, state: fold }),
      section: () => undefined,
    },
  };
  const lane = createSessionLane({
    protocol: {
      client: () => client,
      onStoreChange: (listener) => {
        listeners.add(listener);
        return () => listeners.delete(listener);
      },
      onEvent: () => () => {},
      onReplaced: () => () => {},
      call: async () => ({ threads: [] }),
    },
  });
  const store = defaultSessionLaneStore;
  const stop = store.start((listener) => lane.subscribeSessionStates(listener));
  const oldPosition = window.mixdogDesktop.sessionStreamPosition;
  /** The position the connection has received (every note counted), as `sessionStreamPosition` answers it. */
  const received = () => ({ epoch: epoch.epoch, seq, order: epoch.order });
  const waitForPosition = (mark) => {
    if (store.streamReached(id, mark)) return Promise.resolve();
    return new Promise((resolve) => {
      const off = store.subscribeStreamPosition(id, () => {
        if (!store.streamReached(id, mark)) return;
        off();
        resolve();
      });
    });
  };
  window.mixdogDesktop.sessionStreamPosition = async (sessionId) => (sessionId === id ? received() : null);
  const settleFrames = () => new Promise((resolve) => window.requestAnimationFrame(() => setTimeout(resolve, 0)));
  const announce = () => {
    for (const listener of listeners) listener({ type: 'thread', threadId: id });
  };
  /** Notes the core sends, received and folded in order; with `frame`, the frame that closes them follows. */
  const stream = (notes, { frame = true } = {}) =>
    act(async () => {
      for (const note of [
        ...notes,
        ...(frame ? [{ method: 'thread/frame', params: { structureChanged: false } }] : []),
      ]) {
        seq += 1;
        fold = sessionReducer.apply(fold, { ...note, params: { threadId: id, ...note.params } });
        announce();
      }
      if (frame) await waitForPosition(received());
      else await settleFrames();
    });
  /** The subscription is replaced (a resume after a reconnect): a new epoch, received after every earlier one, with its snapshot. */
  const resubscribe = (next) => {
    epoch = { epoch: `e${epoch.order + 1}`, order: epoch.order + 1 };
    seq = 1;
    fold = sessionReducer.initial({ thread: { id }, state: next, items: [], hasOlder: false });
    announce();
    const mark = received();
    return waitForPosition(mark).then(() => mark);
  };
  function Harness() {
    const snapshot = useSessionLane(id, store, desktopConversationShellSnapshotsEqual);
    if (!snapshot) return null;
    return React.createElement(ModelSelector, {
      ...snapshot,
      sessionId: id,
      fastCapable: true,
      modelDisabled: false,
      tuningDisabled: false,
      invokeResult: async (action) => {
        try {
          return await action();
        } catch {
          return undefined;
        }
      },
      applySnapshot() {},
      onOpenSettings() {},
      onRoutePreferenceApplied() {},
    });
  }
  const host = document.createElement('main');
  document.body.append(host);
  const root = createRoot(host);
  try {
    await stream([]);
    await act(async () => root.render(React.createElement(Harness)));
    await act(async () => {
      await Promise.resolve();
      await Promise.resolve();
    });
    await act(async () => host.querySelector('.model-trigger').click());
    await body({ host, stream, received, resubscribe, settleFrames });
  } finally {
    await act(async () => root.unmount());
    stop();
    lane.dispose();
    store.clear();
    host.remove();
    window.mixdogDesktop.sessionStreamPosition = oldPosition;
  }
}

const sheetRow = (label) =>
  [...document.querySelectorAll('.route-sheet-row')].find((row) => row.textContent.includes(label));

test('a saved Antigravity tier selects its base row and changing effort unpins the old tier', async (t) => {
  const provider = 'acp-antigravity';
  const id = 'neon-tier';
  availableModels = [
    { ...model, provider, model: 'gemini-4-carbon', display: 'Gemini 4 Carbon', fastCapable: false },
    {
      ...model,
      provider,
      model: 'gemini-4-neon',
      display: 'Gemini 4 Neon',
      fastCapable: false,
      contextWindow: 500_000,
      maxContextWindow: 1_048_576,
    },
  ];
  providerSetup = { oauth: [{ id: provider, authenticated: true, usable: true }] };
  const writes = [];
  const previous = window.mixdogDesktop.setModelRoute;
  window.mixdogDesktop.setModelRoute = async (selection, session) => {
    writes.push([session, selection.model, selection.effort, selection.contextTokens]);
    return null;
  };
  t.after(() => {
    window.mixdogDesktop.setModelRoute = previous;
  });
  const route = { provider, model: 'gemini-4-neon-high' };
  await mountedStreamPicker(id, { route, context: { contextTokens: 524_288 } }, async ({ host }) => {
    await act(async () => sheetRow('Model').click());
    const current = document.querySelector('.model-group--provider [aria-selected="true"]')?.textContent;
    await act(async () => host.querySelector('.model-trigger').click());
    await act(async () => host.querySelector('.model-trigger').click());
    await act(async () => sheetRow('Reasoning effort').click());
    assert.equal(option('High').getAttribute('aria-checked'), 'true');
    await act(async () => option('Low').click());
    assert.deepEqual(
      { current, writes },
      { current: 'Gemini 4 Neon', writes: [[id, 'gemini-4-neon', 'low', 524_288]] }
    );
  });
});

test('after a quota hop the composer keeps the edited conversation’s speed, effort and model when reopened', async () => {
  const primary = {
    ...model,
    provider: 'anthropic-oauth',
    model: 'fable',
    display: 'Fable',
    fastCapable: false,
    fastEfforts: [],
  };
  const fallback = {
    ...model,
    provider: 'openai-oauth',
    model: 'gpt-6.2-astra',
    display: 'Astra',
    fastEfforts: ['low', 'high'],
  };
  availableModels = [primary, fallback];
  providerSetup = { oauth: [primary, fallback].map(({ provider: id }) => ({ id, authenticated: true, usable: true })) };
  const id = 'stream-hop';
  const initial = {
    provider: primary.provider,
    model: primary.model,
    effort: 'high',
    fast: false,
    effortAuto: false,
    modelParameters: {},
  };
  const note = (value) => ({ method: 'thread/route/updated', params: { value } });
  const oldSetRoute = window.mixdogDesktop.setModelRoute;
  const oldFast = window.mixdogDesktop.setFast;
  const oldInvoke = window.mixdogDesktop.invokeCapability;
  const writes = [];
  const write = (pick, session) => {
    const answer = deferred();
    writes.push({ session, pick, answer });
    return answer.promise;
  };
  window.mixdogDesktop.setModelRoute = write;
  window.mixdogDesktop.setFast = (fast, session) => write({ fast }, session);
  window.mixdogDesktop.invokeCapability = (input) =>
    input.capability === 'setEffort'
      ? write({ effort: input.args[0], effortAuto: false }, input.sessionId)
      : oldInvoke(input);
  try {
    await mountedStreamPicker(id, { route: initial }, async ({ host, stream }) => {
      await act(async () => sheetRow('Reasoning effort').click());
      await act(async () => option('Low').click());
      const primaryWrite = writes.shift();
      assert.deepEqual(primaryWrite.pick, { effort: 'low', effortAuto: false });
      let selected = { ...initial, provider: fallback.provider, model: fallback.model };
      await stream([note(selected)]);
      await act(async () => primaryWrite.answer.resolve({}));
      assert.match(host.querySelector('.model-trigger').textContent, /Astra/);
      const pick = async (row, click, expected, shown) => {
        await act(async () => sheetRow(row).click());
        await act(async () => click());
        assert.ok(shown(), 'immediate preview');
        const write = writes.shift();
        assert.ok(write);
        assert.equal(write.session, id);
        for (const [key, value] of Object.entries(expected)) assert.equal(write.pick[key], value, key);
        selected = { ...selected, ...write.pick };
        await stream([note(selected)]);
        await act(async () => write.answer.resolve({}));
        await act(async () => host.querySelector('.model-trigger').click());
        await stream([{ method: 'thread/runtime/updated', params: { value: { busy: true } } }]);
        await act(async () => host.querySelector('.model-trigger').click());
        if (row !== 'Model') await act(async () => sheetRow(row).click());
        assert.ok(shown(), 'the reopened picker shows the published selection');
      };
      await pick(
        'Speed',
        () => option('Fast').click(),
        { fast: true },
        () => option('Fast')?.getAttribute('aria-checked') === 'true'
      );
      await pick(
        'Reasoning effort',
        () => option('Low').click(),
        { effort: 'low' },
        () => option('Low')?.getAttribute('aria-checked') === 'true'
      );
      await pick(
        'Model',
        () =>
          [...document.querySelectorAll('.model-group--provider [role="option"]')]
            .find((b) => b.textContent.includes(primary.display))
            .click(),
        { provider: primary.provider, model: primary.model },
        () => host.querySelector('.model-trigger').textContent.includes(primary.display)
      );
    });
  } finally {
    window.mixdogDesktop.setModelRoute = oldSetRoute;
    window.mixdogDesktop.setFast = oldFast;
    window.mixdogDesktop.invokeCapability = oldInvoke;
  }
});

// The review's sequence: this window picks, another device changes the same setting, both reach this window's stream before
// its own call answers, and the late answer must not put the pick back: once it answered, only the stream's value shows.
for (const setting of ['speed', 'model', 'effort', 'context']) {
  test(`a late ${setting} answer cannot mask what another device set after it on the stream`, async () => {
    const second = { ...model, model: 'gpt-stream-second', display: 'Stream second', resolvedEffort: 'high' };
    const windowed = { ...model, contextWindow: 400_000 };
    availableModels = setting === 'context' ? [windowed] : [model, second];
    const route = {
      provider: model.provider,
      model: model.model,
      effort: 'high',
      fast: false,
      autoEffort: false,
      modelParameters: {},
    };
    const routeNote = (patch) => ({ method: 'thread/route/updated', params: { value: { ...route, ...patch } } });
    const contextNote = (contextPercent) => ({
      method: 'thread/context/updated',
      params: { value: { contextPercent } },
    });
    const call = deferred();
    const oldSetRoute = window.mixdogDesktop.setModelRoute;
    const oldSetFast = window.mixdogDesktop.setFast;
    const oldInvoke = window.mixdogDesktop.invokeCapability;
    window.mixdogDesktop.setModelRoute = () => call.promise;
    window.mixdogDesktop.setFast = () => call.promise;
    window.mixdogDesktop.invokeCapability = (input) =>
      input.capability === 'setEffort' ? call.promise : oldInvoke(input);
    // What each setting's pick is, what this window's own mutation then publishes, what the other device publishes after it,
    // what the late answer would claim, and what the picker shows.
    const cases = {
      speed: {
        open: async () => sheetRow('Speed').click(),
        pick: async () => option('Fast').click(),
        own: [routeNote({ fast: true })],
        other: [routeNote({ fast: false })],
        answer: { ...route, fast: true },
        shows: (value) =>
          (value === 'pick' ? option('Fast') : option('Standard')).getAttribute('aria-checked') === 'true',
      },
      model: {
        open: async () => sheetRow('Model').click(),
        pick: async () =>
          [...document.querySelectorAll('[role="option"]')]
            .find((button) => button.textContent.includes(second.display))
            .click(),
        own: [routeNote({ model: second.model })],
        other: [routeNote({ model: model.model })],
        answer: { ...route, model: second.model },
        shows: (value, host) =>
          host.querySelector('.model-trigger').textContent.includes(value === 'pick' ? second.display : model.display),
      },
      effort: {
        open: async () => sheetRow('Reasoning effort').click(),
        pick: async () => option('Low').click(),
        own: [routeNote({ effort: 'low' })],
        other: [routeNote({ effort: 'high' })],
        answer: { value: 'low', snapshot: { ...route, effort: 'low' } },
        shows: (value) => option(value === 'pick' ? 'Low' : 'High').getAttribute('aria-checked') === 'true',
      },
      context: {
        open: async () => sheetRow('Context').click(),
        // At 50% of a 400K window the pane offers its default (100%).
        pick: async () => document.querySelector('.route-context-reset').click(),
        own: [contextNote(100)],
        other: [contextNote(30)],
        answer: { ...route, contextPercent: 100 },
        shows: (value) =>
          document.querySelector('.route-context-head strong').textContent === (value === 'pick' ? '100%' : '30%'),
      },
    };
    const step = cases[setting];
    const state = { route, context: { contextPercent: 50 } };
    try {
      await mountedStreamPicker(`stream-${setting}`, state, async ({ host, stream }) => {
        await act(step.open);
        await act(step.pick);
        assert.ok(step.shows('pick', host), 'the pick shows at once');
        if (setting === 'model') {
          assert.match(
            host.querySelector('.model-trigger').textContent,
            /High/,
            'preview includes the new model’s default'
          );
        }
        // The pick's own mutation, then the other device's change, both framed before this window's call answers.
        await stream(step.own);
        await stream(step.other);
        assert.ok(step.shows('pick', host), 'while its call runs, the pick is previewed');
        await act(async () => call.resolve(step.answer));
        await act(async () => {
          await Promise.resolve();
          await Promise.resolve();
        });
        assert.ok(step.shows('other', host), 'the answer ends the preview: the stream already carries a newer value');
        await stream([{ method: 'thread/runtime/updated', params: { value: { busy: false } } }]);
        assert.ok(step.shows('other', host), 'and it stays');
      });
    } finally {
      window.mixdogDesktop.setModelRoute = oldSetRoute;
      window.mixdogDesktop.setFast = oldSetFast;
      window.mixdogDesktop.invokeCapability = oldInvoke;
    }
  });
}

test('an answered pick stays previewed until the stream shows the state its call produced', async () => {
  const call = deferred();
  const oldFast = window.mixdogDesktop.setFast;
  window.mixdogDesktop.setFast = () => call.promise;
  availableModels = [model];
  const route = {
    provider: model.provider,
    model: model.model,
    effort: 'high',
    fast: false,
    effortAuto: false,
    modelParameters: {},
  };
  try {
    await mountedStreamPicker('stream-held', { route }, async ({ stream }) => {
      await act(async () => sheetRow('Speed').click());
      await act(async () => option('Fast').click());
      // The call's mutation reached the connection, but its frame has not: the lane still shows the old state.
      await stream([{ method: 'thread/route/updated', params: { value: { ...route, fast: true } } }], { frame: false });
      await act(async () => call.resolve({ ...route, fast: true }));
      await act(async () => {
        await Promise.resolve();
        await Promise.resolve();
      });
      assert.equal(
        option('Fast').getAttribute('aria-checked'),
        'true',
        'no flash of the old value between answer and frame'
      );
      await stream([]);
      assert.equal(option('Fast').getAttribute('aria-checked'), 'true', 'the stream shows it');
      await stream([{ method: 'thread/route/updated', params: { value: { ...route, fast: false } } }]);
      assert.equal(
        option('Standard').getAttribute('aria-checked'),
        'true',
        'the preview has ended: the stream owns the value'
      );
    });
  } finally {
    window.mixdogDesktop.setFast = oldFast;
  }
});

// The core frames none of stage, model-request or tool-batch notes (phone_frame.rs): the position the call reads can sit on one.
test('an answer read at a trailing note that schedules no frame still ends its preview', async () => {
  const call = deferred();
  const oldFast = window.mixdogDesktop.setFast;
  window.mixdogDesktop.setFast = () => call.promise;
  availableModels = [model];
  const route = {
    provider: model.provider,
    model: model.model,
    effort: 'high',
    fast: false,
    effortAuto: false,
    modelParameters: {},
  };
  try {
    await mountedStreamPicker('stream-trailing', { route }, async ({ stream, received, settleFrames }) => {
      await act(async () => sheetRow('Speed').click());
      await act(async () => option('Fast').click());
      // The pick's own mutation, another device turning it off, then telemetry: the call answers with the feed quiet after it.
      await stream([{ method: 'thread/route/updated', params: { value: { ...route, fast: true } } }]);
      await stream([{ method: 'thread/route/updated', params: { value: { ...route, fast: false } } }]);
      await stream([{ method: 'thread/stage/updated', params: { value: { stage: 'requesting' } } }], { frame: false });
      const markAt = received().seq;
      await act(async () => call.resolve({ ...route, fast: true }));
      await act(async () => {
        await settleFrames();
        await Promise.resolve();
      });
      assert.equal(received().seq, markAt, 'nothing arrived after the note');
      assert.equal(
        option('Standard').getAttribute('aria-checked'),
        'true',
        'the preview ended at the note, not stranded past it'
      );
    });
  } finally {
    window.mixdogDesktop.setFast = oldFast;
  }
});

test('an answer whose position read races a replaced subscription still ends its preview', async () => {
  const call = deferred();
  const oldFast = window.mixdogDesktop.setFast;
  window.mixdogDesktop.setFast = () => call.promise;
  availableModels = [model];
  const route = {
    provider: model.provider,
    model: model.model,
    effort: 'high',
    fast: false,
    effortAuto: false,
    modelParameters: {},
  };
  try {
    await mountedStreamPicker('stream-epoch', { route }, async ({ stream, resubscribe }) => {
      await act(async () => sheetRow('Speed').click());
      await act(async () => option('Fast').click());
      // While the answered call reads its position, the subscription is replaced (epoch B, whose snapshot already carries
      // another device turning it off) and the lane publishes B; the read then names B.
      const positionRead = deferred();
      window.mixdogDesktop.sessionStreamPosition = () => {
        const mark = resubscribe({ route: { ...route, fast: false } });
        positionRead.resolve(mark);
        return mark;
      };
      await act(async () => {
        call.resolve({ ...route, fast: true });
        await positionRead.promise;
      });
      assert.equal(
        option('Standard').getAttribute('aria-checked'),
        'true',
        "B's snapshot reached the mark: the stream's value shows"
      );
      await stream([{ method: 'thread/runtime/updated', params: { value: { busy: false } } }]);
      assert.equal(option('Standard').getAttribute('aria-checked'), 'true', 'and a later frame of B keeps it');
    });
  } finally {
    window.mixdogDesktop.setFast = oldFast;
  }
});

test('a cold selected route never flashes its raw id or Select model while the full catalog is outstanding', async () => {
  const host = document.createElement('main');
  document.body.append(host);
  const root = createRoot(host);
  const oldList = window.mixdogDesktop.listProviderModels;
  const full = deferred();
  window.mixdogDesktop.listProviderModels = () => full.promise;
  try {
    await act(async () =>
      root.render(
        React.createElement(ModelSelector, {
          provider: model.provider,
          model: model.model,
          effort: 'high',
          fast: false,
          fastCapable: true,
          modelDisabled: false,
          tuningDisabled: false,
          invokeResult: (work) => work(),
          applySnapshot() {},
          onOpenSettings() {},
        })
      )
    );
    assert.ok(host.querySelector('[role="status"][aria-busy="true"]'));
    assert.doesNotMatch(host.textContent, /gpt-fast-handoff-test|Select model/);
    await act(async () => full.resolve([model]));
    assert.match(host.querySelector('.model-trigger').textContent, /Fast handoff test/);
    assert.equal(host.querySelector('[aria-busy="true"]'), null);
  } finally {
    await act(async () => root.unmount());
    host.remove();
    window.mixdogDesktop.listProviderModels = oldList;
  }
});

test('a mounted composer keeps its model list through an empty catalog answer until a real one replaces it (#205)', async () => {
  const host = document.createElement('main');
  document.body.append(host);
  const root = createRoot(host);
  const oldList = window.mixdogDesktop.listProviderModels;
  let answer = [model];
  window.mixdogDesktop.listProviderModels = async () => answer;
  const trigger = () => host.querySelector('.model-trigger').textContent;
  try {
    await act(async () =>
      root.render(
        React.createElement(ModelSelector, {
          provider: model.provider,
          model: model.model,
          effort: 'high',
          fast: false,
          fastCapable: true,
          modelDisabled: false,
          tuningDisabled: false,
          invokeResult: (work) => work(),
          applySnapshot() {},
          onOpenSettings() {},
        })
      )
    );
    assert.match(trigger(), /Fast handoff test/);

    // The daemon's boot-time miss: nothing listed. The composer keeps what it shows.
    answer = [];
    await act(async () => invalidateSharedModelCatalogRequest());
    await act(async () => new Promise((resolve) => setTimeout(resolve, 20)));
    assert.match(trigger(), /Fast handoff test/);
    assert.equal(host.querySelector('[role="status"][aria-busy="true"]'), null);

    // The retry brings the real catalog, which replaces the shown list.
    answer = [{ ...model, display: 'Refilled catalog entry' }];
    await act(async () => invalidateSharedModelCatalogRequest());
    await act(async () => new Promise((resolve) => setTimeout(resolve, 20)));
    assert.match(trigger(), /Refilled catalog entry/);
  } finally {
    await act(async () => root.unmount());
    host.remove();
    window.mixdogDesktop.listProviderModels = oldList;
    invalidateSharedModelCatalogRequest();
  }
});

for (const [id, levels] of [
  ['command-code/deepseek/deepseek-v4.1-flash', ['low', 'medium', 'high', 'xhigh', 'max']],
  ['google-antigravity/gemini-3.8-flash', ['low', 'medium', 'high']],
]) {
  test(`full catalog controls survive reopening and remounting ${id}`, async () => {
    const provider = 'custom-catalog-authority';
    const fullModel = {
      ...model,
      provider,
      model: id,
      display: id,
      fastCapable: false,
      effortOptions: levels.map((value) => ({ value, label: value })),
      contextWindow: 450000,
    };
    const quickModel = { ...fullModel, effortOptions: [], contextWindow: 0 };
    const full = deferred();
    const oldList = window.mixdogDesktop.listProviderModels;
    window.mixdogDesktop.listProviderModels = ({ quick }) => (quick ? Promise.resolve([quickModel]) : full.promise);
    providerSetup = { api: [{ id: provider, authenticated: true, custom: true }] };
    const host = document.createElement('main');
    document.body.append(host);
    let root = createRoot(host);
    const selector = () =>
      React.createElement(ModelSelector, {
        provider,
        model: id,
        effort: 'medium',
        fast: false,
        fastCapable: false,
        modelDisabled: false,
        tuningDisabled: false,
        invokeResult: (work) => work(),
        applySnapshot() {},
        onOpenSettings() {},
      });
    const row = (label) =>
      [...document.querySelectorAll('.route-sheet-row')].find((button) => button.textContent.includes(label));
    try {
      await act(async () => root.render(selector()));
      await act(async () => host.querySelector('.model-trigger').click());
      assert.equal(row('Reasoning effort'), undefined, 'quick rows may initially lack tuning metadata');
      await act(async () => full.resolve([fullModel]));
      assert.ok(row('Reasoning effort'));
      assert.ok(row('Context'));

      await act(async () => row('Model').click());
      assert.ok(row('Reasoning effort'), 'reopening Model must not restore the thin quick answer');
      assert.ok(row('Context'));
      await act(async () => row('Reasoning effort').click());
      assert.deepEqual(
        [...document.querySelectorAll('[role="menuitemradio"]')].map((button) => button.textContent),
        levels
      );

      await act(async () => root.unmount());
      root = createRoot(host);
      await act(async () => root.render(selector()));
      await act(async () => host.querySelector('.model-trigger').click());
      assert.ok(row('Reasoning effort'), 'a remount must retain the resolved full catalog');
      assert.ok(row('Context'));
    } finally {
      await act(async () => root.unmount());
      host.remove();
      window.mixdogDesktop.listProviderModels = oldList;
    }
  });
}

test('fast mode stays optimistic until the authoritative snapshot paints', async () => {
  const host = document.createElement('main');
  document.body.append(host);
  const root = createRoot(host);
  let applyAuthoritativeFast;

  function Harness() {
    const [fast, setFast] = useState(false);
    // The session's stream shows the switch.
    applyAuthoritativeFast = () => setFast(true);
    return React.createElement(ModelSelector, {
      provider: model.provider,
      model: model.model,
      effort: 'high',
      fast,
      fastCapable: true,
      modelParameters: {},
      contextPercent: 100,
      modelDisabled: false,
      tuningDisabled: false,
      sessionId: 'session-fast-handoff',
      invokeResult: async (action) => {
        try {
          return await action();
        } catch {
          return undefined;
        }
      },
      applySnapshot() {},
      onOpenSettings() {},
      onRoutePreferenceApplied() {},
    });
  }

  try {
    await act(async () => root.render(React.createElement(Harness)));
    await act(async () => {
      await Promise.resolve();
      await Promise.resolve();
    });

    await act(async () => document.querySelector('.model-trigger').click());
    const speedRow = [...document.querySelectorAll('.route-sheet-row')].find((button) =>
      button.textContent.includes('Speed')
    );
    assert.ok(speedRow);
    await act(async () => speedRow.click());

    await act(async () => option('Fast').click());
    assert.equal(requests[0].enabled, true);
    assert.equal(option('Fast').getAttribute('aria-checked'), 'true');

    await act(async () =>
      requests[0].request.resolve({
        provider: model.provider,
        model: model.model,
        effort: 'high',
        fast: true,
      })
    );
    assert.equal(
      option('Fast').getAttribute('aria-checked'),
      'true',
      'IPC completion must not expose the stale false prop before snapshot paint'
    );

    await act(async () => applyAuthoritativeFast());
    assert.equal(option('Fast').getAttribute('aria-checked'), 'true');

    await act(async () => option('Standard').click());
    assert.equal(requests[1].enabled, false);
    assert.equal(option('Standard').getAttribute('aria-checked'), 'true');

    await act(async () => requests[1].request.reject(new Error('setFast failed')));
    assert.equal(
      option('Fast').getAttribute('aria-checked'),
      'true',
      'a failed request must roll back to the authoritative value'
    );
  } finally {
    await act(async () => root.unmount());
    host.remove();
  }
});

for (const recovery of ['local-install', 'desktop-reconnect', 'proxy-poll']) {
  test(`a mounted picker refreshes its provider setup and models after ${recovery}`, async (t) => {
    const host = document.createElement('main');
    document.body.append(host);
    const root = createRoot(host);
    const localModel = {
      provider: 'mixdog-local',
      model: 'qwen3.8-27b-q4-k-m',
      display: 'Qwen3.8 27B Q4_K_M',
      effortOptions: [],
      fastCapable: false,
      modelParameterOptions: [],
      parameterVariants: [],
      defaultModelParameters: {},
      savedModelParameters: {},
    };

    let retry;
    if (recovery !== 'local-install') {
      providerSetup = { managedByClient: true, unavailable: true, api: [], local: [] };
    }
    if (recovery === 'proxy-poll') {
      const schedule = window.setInterval.bind(window);
      t.mock.method(window, 'setInterval', (callback, ms, ...args) => {
        if (ms === 7_000) {
          retry = callback;
          return 700007;
        }
        return schedule(callback, ms, ...args);
      });
    }
    try {
      await act(async () =>
        root.render(
          React.createElement(ModelSelector, {
            provider: model.provider,
            model: model.model,
            effort: 'high',
            fast: false,
            fastCapable: true,
            modelParameters: {},
            contextPercent: 100,
            modelDisabled: false,
            tuningDisabled: false,
            sessionId: 'session-local-provider-refresh',
            invokeResult: async (action) => await action(),
            applySnapshot() {},
            onOpenSettings() {},
            onRoutePreferenceApplied() {},
          })
        )
      );
      await act(async () => {
        await Promise.resolve();
        await Promise.resolve();
      });

      availableModels = [model, localModel];
      providerSetup = {
        managedByClient: recovery !== 'local-install',
        api: [{ id: 'openai', authenticated: true, usable: true }],
        local: [{ id: 'mixdog-local', detected: true, enabled: true, usable: true }],
      };
      await act(async () => {
        if (recovery === 'local-install') invalidateSharedModelCatalogRequest();
        else if (recovery === 'desktop-reconnect') window.dispatchEvent(new window.Event('mixdog:remote-reconnected'));
        else {
          assert.ok(retry, 'failed proxy setup schedules a retry');
          retry();
        }
        await new Promise((resolve) => setTimeout(resolve, 0));
      });

      await act(async () => document.querySelector('.model-trigger').click());
      const modelRow = [...document.querySelectorAll('.route-sheet-row')].find((button) =>
        button.textContent.includes('Model')
      );
      assert.ok(modelRow);
      await act(async () => modelRow.click());
      const localOption = [...document.querySelectorAll('[role="option"]')].find((button) =>
        button.textContent.includes('Qwen3.8 27B')
      );
      assert.ok(localOption);
    } finally {
      await act(async () => root.unmount());
      host.remove();
    }
  });
}

for (const outcome of ['success', 'failure']) {
  test(`model selection closes immediately and a late ${outcome} cannot disturb a newer menu or preference`, async () => {
    const second = { ...model, model: 'gpt-second-menu-test', display: 'Second menu test' };
    const third = { ...model, model: 'gpt-third-menu-test', display: 'Third menu test' };
    availableModels = [model, second, third];
    const oldSetRoute = window.mixdogDesktop.setModelRoute;
    const writes = [];
    const remembered = [];
    window.mixdogDesktop.setModelRoute = (selection) => {
      const request = deferred();
      writes.push({ selection, request });
      return request.promise;
    };
    const initial = {
      provider: model.provider,
      model: model.model,
      effort: 'high',
      fast: false,
      modelParameters: {},
    };
    let paint;
    function Harness() {
      const [snapshot, setSnapshot] = useState(initial);
      paint = setSnapshot;
      return React.createElement(ModelSelector, {
        ...snapshot,
        sessionId: 'session-model-menu',
        fastCapable: true,
        modelDisabled: false,
        tuningDisabled: false,
        invokeResult: async (action) => {
          try {
            return await action();
          } catch {
            return undefined;
          }
        },
        applySnapshot: setSnapshot,
        onOpenSettings() {},
        onRoutePreferenceApplied: (selection) => remembered.push(selection.model),
      });
    }
    const host = document.createElement('main');
    document.body.append(host);
    const root = createRoot(host);
    const row = (label) =>
      [...document.querySelectorAll('.route-sheet-row')].find((button) => button.textContent.includes(label));
    const choose = async (entry) => {
      await act(async () => row('Model').click());
      const button = [...document.querySelectorAll('.model-group--provider [role="option"]')].find((candidate) =>
        candidate.textContent.includes(entry.display)
      );
      assert.ok(button);
      await act(async () => button.click());
      assert.equal(
        document.querySelector('.route-sheet-flyout--model').hidden,
        true,
        'catalog closes on selection, not on acknowledgement'
      );
      assert.ok(document.querySelector('.model-trigger').textContent.includes(entry.display));
    };
    try {
      await act(async () => root.render(React.createElement(Harness)));
      await act(async () => document.querySelector('.model-trigger').click());
      const sheet = document.querySelector('.route-sheet');
      await choose(second);
      await choose(third);
      await act(async () => paint({ ...initial, busy: true, commandBusy: true }));
      assert.ok(document.querySelector('.model-trigger').textContent.includes(third.display));
      await act(async () => writes[1].request.resolve({ ...initial, ...writes[1].selection }));
      await act(async () => row('Reasoning effort').click());
      const effort = option('High');
      assert.ok(effort);
      await act(async () => {
        if (outcome === 'success') {
          writes[0].request.resolve({ ...initial, ...writes[0].selection });
        } else {
          writes[0].request.reject(new Error('old selection failed'));
        }
      });
      assert.equal(document.querySelector('.route-sheet'), sheet);
      assert.equal(option('High'), effort, 'late replies must leave the newly opened menu intact');
      assert.ok(document.querySelector('.model-trigger').textContent.includes(third.display));
      assert.deepEqual(remembered, [third.model]);
      assert.deepEqual(JSON.parse(window.localStorage.getItem('mixdog.desktop-recent-models')), [
        `model:${third.provider}:${third.model}`,
      ]);
    } finally {
      await act(async () => root.unmount());
      host.remove();
      window.mixdogDesktop.setModelRoute = oldSetRoute;
    }
  });
}

test('a typed catalog filter does not survive the picker closing', async () => {
  const second = { ...model, model: 'gpt-typed-filter-test', display: 'Typed filter test' };
  availableModels = [model, second];
  const oldSetRoute = window.mixdogDesktop.setModelRoute;
  window.mixdogDesktop.setModelRoute = async (selection) => ({
    provider: selection.provider,
    model: selection.model,
    ...(selection.effort ? { effort: selection.effort } : {}),
    fast: selection.fast === true,
    modelParameters: {},
  });
  const host = document.createElement('main');
  document.body.append(host);
  const root = createRoot(host);
  const searchInput = () => document.querySelector('.route-sheet-flyout--model .model-search input');
  const catalogRows = () =>
    [...document.querySelectorAll('.route-sheet-flyout--model [role="option"]')].map((button) => button.textContent);
  const openModelPane = async () => {
    if (document.querySelector('.model-trigger').getAttribute('aria-expanded') !== 'true') {
      await act(async () => document.querySelector('.model-trigger').click());
    }
    const modelRow = [...document.querySelectorAll('.route-sheet-row')].find((button) =>
      button.textContent.includes('Model')
    );
    assert.ok(modelRow);
    await act(async () => modelRow.click());
  };
  try {
    await act(async () =>
      root.render(
        React.createElement(ModelSelector, {
          provider: model.provider,
          model: model.model,
          effort: 'high',
          fast: false,
          fastCapable: true,
          modelParameters: {},
          contextPercent: 100,
          modelDisabled: false,
          tuningDisabled: false,
          sessionId: 'session-typed-filter',
          invokeResult: async (action) => {
            try {
              return await action();
            } catch {
              return undefined;
            }
          },
          applySnapshot() {},
          onOpenSettings() {},
          onRoutePreferenceApplied() {},
        })
      )
    );
    await act(async () => {
      await Promise.resolve();
      await Promise.resolve();
    });

    assert.ok(document.querySelector('.model-trigger').textContent.includes(model.display));
    assert.equal(searchInput(), null, 'the current model is shown without mounting the list');
    assert.deepEqual(_bootWarmupPendingForTest(), [], 'an unused model selector schedules no hidden mount');
    await openModelPane();
    // The native setter keeps React's value tracker honest, so the dispatched
    // input event reaches the picker's onInput instead of being deduped.
    await act(async () => {
      const input = searchInput();
      Object.getOwnPropertyDescriptor(window.HTMLInputElement.prototype, 'value').set.call(input, 'Typed filter');
      input.dispatchEvent(new window.Event('input', { bubbles: true }));
    });
    assert.deepEqual(
      catalogRows().map((text) => text.includes('Typed filter test')),
      [true],
      'the typed filter trims the catalog to its match'
    );

    await act(async () => document.querySelector('.route-sheet-flyout--model [role="option"]').click());
    assert.equal(document.querySelector('.route-sheet-flyout--model').hidden, true, 'selection closes the catalog');

    await openModelPane();
    assert.equal(searchInput().value, '', 'a closed picker must not keep its typed filter');
    assert.ok(
      catalogRows().some((text) => text.includes('Fast handoff test')),
      'the reopened catalog lists every model again'
    );
  } finally {
    await act(async () => root.unmount());
    host.remove();
    window.mixdogDesktop.setModelRoute = oldSetRoute;
  }
});

for (const field of ['model', 'effort']) {
  test(`${field} selection survives busy snapshots and delayed acknowledgement, but rolls back on failure`, async () => {
    const secondModel = { ...model, model: 'gpt-second-handoff-test', display: 'Second handoff test' };
    availableModels = [model, secondModel];
    const host = document.createElement('main');
    document.body.append(host);
    const root = createRoot(host);
    const oldInvoke = window.mixdogDesktop.invokeCapability;
    const oldSetRoute = window.mixdogDesktop.setModelRoute;
    let request;
    let requestedSelection;
    let paint;
    const initial = {
      provider: model.provider,
      model: model.model,
      effort: 'high',
      fast: false,
      modelParameters: {},
      contextPercent: 100,
    };
    window.mixdogDesktop.setModelRoute = (selection) => {
      requestedSelection = selection;
      request = deferred();
      return request.promise;
    };
    window.mixdogDesktop.invokeCapability = (input) => {
      if (input.capability !== 'setEffort') return oldInvoke(input);
      requestedSelection = { effort: input.args[0] };
      request = deferred();
      return request.promise;
    };
    function Harness() {
      const [snapshot, setSnapshot] = useState(initial);
      paint = setSnapshot;
      return React.createElement(ModelSelector, {
        ...snapshot,
        fastCapable: true,
        sessionId: 'session-busy-selection',
        modelDisabled: false,
        tuningDisabled: false,
        invokeResult: async (action) => {
          try {
            return await action();
          } catch {
            return undefined;
          }
        },
        applySnapshot() {},
        onOpenSettings() {},
        onRoutePreferenceApplied() {},
      });
    }
    const openModelPane = async () => {
      if (document.querySelector('.model-trigger').getAttribute('aria-expanded') !== 'true') {
        await act(async () => document.querySelector('.model-trigger').click());
      }
      const row = [...document.querySelectorAll('.route-sheet-row')].find((button) =>
        button.textContent.includes('Model')
      );
      await act(async () => row.click());
    };
    const choose = async (next) => {
      if (field === 'model') {
        await openModelPane();
        const label = next ? secondModel.display : model.display;
        const entry = [...document.querySelectorAll('[role="option"]')].find((button) =>
          button.textContent.includes(label)
        );
        assert.ok(entry);
        await act(async () => entry.click());
      } else {
        await act(async () => option(next ? 'Low' : 'High').click());
      }
    };
    const assertChosen = () => {
      if (field === 'model') {
        assert.ok(document.querySelector('.model-trigger').textContent.includes(secondModel.display));
      } else {
        assert.equal(option('Low').getAttribute('aria-checked'), 'true');
      }
    };
    try {
      await act(async () => root.render(React.createElement(Harness)));
      await act(async () => {
        await Promise.resolve();
        await Promise.resolve();
      });
      if (field === 'effort') {
        await act(async () => document.querySelector('.model-trigger').click());
        const row = [...document.querySelectorAll('.route-sheet-row')].find((button) =>
          button.textContent.includes('Reasoning effort')
        );
        await act(async () => row.click());
      }
      await choose(true);
      assertChosen();
      await act(async () => paint({ ...initial, busy: true }));
      assertChosen();
      const resolved = { ...initial, ...requestedSelection };
      await act(async () => request.resolve(field === 'effort' ? { value: 'low', snapshot: resolved } : resolved));
      assertChosen();
      await act(async () => paint({ ...initial, busy: true, spinner: { text: 'working' } }));
      assertChosen();
      const completedRequest = request;
      await choose(false);
      assert.notEqual(
        request,
        completedRequest,
        'a completed mutation must allow another selection even before its snapshot paints'
      );
      // The session's stream shows the first pick; the second one fails and the stream's value shows again.
      await act(async () => paint(resolved));
      await act(async () => request.reject(new Error('route update failed')));
      assertChosen();
    } finally {
      await act(async () => root.unmount());
      host.remove();
      window.mixdogDesktop.invokeCapability = oldInvoke;
      window.mixdogDesktop.setModelRoute = oldSetRoute;
    }
  });
}

test('an explicit effort pick on an Auto route turns its Auto effort off, in a session and in a draft', async () => {
  const { publishAutoEffort } = await import('./auto-effort-store.ts');
  const autoModel = {
    ...model,
    model: 'gpt-auto-effort-pick-test',
    display: 'Pick test model',
    fastCapable: false,
    autoEffortCapable: true,
  };
  availableModels = [autoModel];
  window.mixdogDesktop.routeAutoEffort = true;
  const master = { installed: true, enabled: true, supported: true };
  publishAutoEffort({ autoEffort: master });
  const oldInvoke = window.mixdogDesktop.invokeCapability;
  let request;
  const effortCalls = [];
  window.mixdogDesktop.invokeCapability = (input) => {
    if (input.capability === 'getToolModuleSettings') return Promise.resolve({ value: { autoEffort: master } });
    if (input.capability !== 'setEffort') return oldInvoke(input);
    effortCalls.push(input.args);
    request = deferred();
    return request.promise;
  };
  const applied = [];
  const drafts = [];
  const host = document.createElement('main');
  document.body.append(host);
  let root = createRoot(host);
  const selector = (extra) =>
    React.createElement(ModelSelector, {
      provider: autoModel.provider,
      model: autoModel.model,
      effort: 'high',
      fast: false,
      fastCapable: false,
      effortAuto: true,
      modelParameters: {},
      modelDisabled: false,
      tuningDisabled: false,
      invokeResult: (work) => work(),
      applySnapshot() {},
      onOpenSettings() {},
      ...extra,
    });
  const pickLow = async () => {
    await act(async () => {
      await Promise.resolve();
      await Promise.resolve();
    });
    assert.match(host.querySelector('.model-trigger').textContent, /Auto/);
    await act(async () => host.querySelector('.model-trigger').click());
    const row = [...document.querySelectorAll('.route-sheet-row')].find((button) =>
      button.textContent.includes('Reasoning effort')
    );
    await act(async () => row.click());
    await act(async () => option('Low').click());
  };
  try {
    await act(async () =>
      root.render(selector({ sessionId: 'session-auto-pick', onRoutePreferenceApplied: (s) => applied.push(s) }))
    );
    await pickLow();
    assert.deepEqual(effortCalls, [['low']]);
    assert.doesNotMatch(host.querySelector('.model-trigger').textContent, /Auto/, 'the picked level previews at once');
    await act(async () =>
      request.resolve({
        value: 'low',
        snapshot: {
          provider: autoModel.provider,
          model: autoModel.model,
          effort: 'low',
          fast: false,
          effortAuto: false,
        },
      })
    );
    assert.equal(applied.at(-1).effort, 'low');
    assert.equal(applied.at(-1).effortAuto, false, 'the remembered route keeps Auto off');

    await act(async () => root.unmount());
    root = createRoot(host);
    await act(async () => root.render(selector({ onDraftModelSelection: (s) => drafts.push(s) })));
    await pickLow();
    assert.equal(drafts.at(-1).effort, 'low');
    assert.equal(drafts.at(-1).effortAuto, false, 'a new task started from the draft keeps the picked level');
  } finally {
    await act(async () => root.unmount());
    host.remove();
    window.mixdogDesktop.invokeCapability = oldInvoke;
    delete window.mixdogDesktop.routeAutoEffort;
    publishAutoEffort({ autoEffort: { installed: false, enabled: false, supported: true } });
  }
});

test('a live session whose route records no effort shows the level its requests resolve to, not the saved one', async () => {
  const astra = {
    ...model,
    model: 'gpt-unset-effort-test',
    display: 'Unset effort test',
    effortOptions: [
      { value: 'low', label: 'Low' },
      { value: 'high', label: 'High' },
      { value: 'xhigh', label: 'Extra high' },
    ],
    fastCapable: false,
    fastEfforts: [],
    savedEffort: 'xhigh',
  };
  availableModels = [astra];
  const host = document.createElement('main');
  document.body.append(host);
  const root = createRoot(host);
  try {
    await act(async () =>
      root.render(
        React.createElement(ModelSelector, {
          provider: astra.provider,
          model: astra.model,
          effort: '',
          fast: false,
          fastCapable: false,
          effortAuto: false,
          modelDisabled: false,
          tuningDisabled: false,
          invokeResult: (work) => work(),
          applySnapshot() {},
          onOpenSettings() {},
        })
      )
    );
    await act(async () => host.querySelector('.model-trigger').click());
    const effort = [...document.querySelectorAll('.route-sheet-row')].find((row) =>
      row.textContent.includes('Reasoning effort')
    );
    assert.match(effort.textContent, /High/);
    assert.doesNotMatch(effort.textContent, /Extra high/);
  } finally {
    await act(async () => root.unmount());
    host.remove();
  }
});

test('a route picker that opts out of Auto shows only the effort levels', async () => {
  const { ModelRouteEditor } = await import('./ModelRouteEditor.tsx');
  const { publishAutoEffort } = await import('./auto-effort-store.ts');
  const oldFlag = window.mixdogDesktop.routeAutoEffort;
  window.mixdogDesktop.routeAutoEffort = true;
  publishAutoEffort({ autoEffort: { installed: true, enabled: true, supported: true } });
  const host = document.createElement('main');
  document.body.append(host);
  const root = createRoot(host);
  try {
    await act(async () =>
      root.render(
        React.createElement(ModelRouteEditor, {
          models: [model],
          value: { provider: model.provider, model: model.model, effort: 'high' },
          onChange() {},
        })
      )
    );
    await act(async () => host.querySelector('.model-trigger').click());
    const effort = [...document.querySelectorAll('.route-sheet-row')].find((row) =>
      row.textContent.includes('Reasoning effort')
    );
    await act(async () => effort.click());
    assert.ok(option('High'));
    assert.equal(document.querySelector('[data-effort-option^="auto"]'), null);
  } finally {
    await act(async () => root.unmount());
    host.remove();
    window.mixdogDesktop.routeAutoEffort = oldFlag;
    publishAutoEffort({ autoEffort: { installed: false, enabled: false, supported: true } });
  }
});

test('ModelRouteEditor resolves a grouped native Antigravity tier, preserves exact pins until explicit change, and unpins on effort or model pick', async (t) => {
  const { ModelRouteEditor } = await import('./ModelRouteEditor.tsx');
  window.localStorage.clear();
  const provider = 'acp-antigravity';
  const carbon = {
    ...model,
    provider,
    model: 'gemini-4-carbon',
    display: 'Gemini 4 Carbon',
    fastCapable: false,
  };
  const neon = {
    ...model,
    provider,
    model: 'gemini-4-neon',
    display: 'Gemini 4 Neon',
    fastCapable: false,
    contextWindow: 500_000,
    maxContextWindow: 1_048_576,
  };
  const changes = [];
  const host = document.createElement('main');
  document.body.append(host);
  const root = createRoot(host);
  t.after(async () => {
    await act(async () => root.unmount());
    host.remove();
  });

  const renderEditor = async (value, models = [carbon, neon]) => {
    await act(async () =>
      root.render(
        React.createElement(ModelRouteEditor, {
          models,
          value,
          composerParity: true,
          onChange: (next) => changes.push(next),
        })
      )
    );
  };

  const savedTier = { provider, model: 'gemini-4-neon-high', contextTokens: 524_288 };
  await renderEditor(savedTier);
  assert.match(host.querySelector('.model-trigger').textContent, /Gemini 4 Neon/);
  assert.match(host.querySelector('.model-trigger').textContent, /High/);
  assert.deepEqual(changes, [], 'displaying a saved tier never mutates the pin');

  // Opening the model pane selects the grouped base model row.
  await act(async () => host.querySelector('.model-trigger').click());
  await act(async () => sheetRow('Model').click());
  assert.equal(document.querySelector('.model-group--provider [aria-selected="true"]')?.textContent, 'Gemini 4 Neon');

  // Reopening the sheet shows the pinned tier checked; clicking it again keeps the exact pin.
  await act(async () => host.querySelector('.model-trigger').click());
  await act(async () => host.querySelector('.model-trigger').click());
  await act(async () => sheetRow('Reasoning effort').click());
  assert.equal(option('High')?.getAttribute('aria-checked'), 'true');
  assert.ok(option('Low'));
  await act(async () => option('High').click());
  assert.deepEqual(changes, [], 'clicking the already-pinned tier does not rewrite the route');

  // Non-effort tuning preserves the exact suffixed pin without inventing an effort field.
  await act(async () => host.querySelector('.model-trigger').click());
  await act(async () => host.querySelector('.model-trigger').click());
  await act(async () => sheetRow('Context').click());
  const resetDefault = [...document.querySelectorAll('button')].find((button) =>
    button.textContent.includes('Default')
  );
  assert.ok(resetDefault);
  await act(async () => resetDefault.click());
  assert.equal(changes.length, 1);
  assert.equal(changes[0].model, 'gemini-4-neon-high');
  assert.equal('effort' in changes[0], false);

  // Explicit effort change unpins to the base model while keeping unrelated route fields.
  await act(async () => host.querySelector('.model-trigger').click());
  await act(async () => host.querySelector('.model-trigger').click());
  await act(async () => sheetRow('Reasoning effort').click());
  await act(async () => option('Low').click());
  assert.equal(changes.length, 2);
  assert.equal(changes[1].model, 'gemini-4-neon');
  assert.equal(changes[1].effort, 'low');
  assert.equal(changes[1].contextTokens, 524_288);

  // Explicit model pick of the grouped base row unpins while preserving the tier effort and context.
  await act(async () => host.querySelector('.model-trigger').click());
  await act(async () => host.querySelector('.model-trigger').click());
  await act(async () => sheetRow('Model').click());
  const neonOption = [...document.querySelectorAll('.model-group--provider [role="option"]')].find(
    (row) => row.textContent === 'Gemini 4 Neon'
  );
  assert.ok(neonOption);
  await act(async () => neonOption.click());
  assert.equal(changes.length, 3);
  assert.equal(changes[2].model, 'gemini-4-neon');
  assert.equal(changes[2].effort, 'high');
  assert.equal(changes[2].contextTokens, 524_288);

  // Conflicting effort metadata on a native Antigravity pin defers to the pinned tier until explicit change.
  const conflictingPin = { provider, model: 'gemini-4-neon-high', effort: 'low', contextTokens: 524_288 };
  await renderEditor(conflictingPin);
  assert.match(host.querySelector('.model-trigger').textContent, /Gemini 4 Neon/);
  assert.match(host.querySelector('.model-trigger').textContent, /High/);
  assert.equal(changes.length, 3, 'displaying a conflicting tier pin never mutates it');

  await act(async () => host.querySelector('.model-trigger').click());
  await act(async () => sheetRow('Reasoning effort').click());
  assert.equal(option('High')?.getAttribute('aria-checked'), 'true');
  assert.equal(option('Low')?.getAttribute('aria-checked'), 'false');
  await act(async () => option('High').click());
  assert.equal(changes.length, 3, 'clicking the already-pinned tier preserves the exact pin');

  await act(async () => host.querySelector('.model-trigger').click());
  await act(async () => host.querySelector('.model-trigger').click());
  await act(async () => sheetRow('Context').click());
  const resetConflicting = [...document.querySelectorAll('button')].find((button) =>
    button.textContent.includes('Default')
  );
  assert.ok(resetConflicting);
  await act(async () => resetConflicting.click());
  assert.equal(changes.length, 4);
  assert.equal(changes[3].model, 'gemini-4-neon-high');
  assert.equal(changes[3].effort, 'low');

  await act(async () => host.querySelector('.model-trigger').click());
  await act(async () => host.querySelector('.model-trigger').click());
  await act(async () => sheetRow('Reasoning effort').click());
  await act(async () => option('Low').click());
  assert.equal(changes.length, 5);
  assert.equal(changes[4].model, 'gemini-4-neon');
  assert.equal(changes[4].effort, 'low');
  assert.equal(changes[4].contextTokens, 524_288);

  await act(async () => host.querySelector('.model-trigger').click());
  await act(async () => host.querySelector('.model-trigger').click());
  await act(async () => sheetRow('Model').click());
  const neonOptionAgain = [...document.querySelectorAll('.model-group--provider [role="option"]')].find(
    (row) => row.textContent === 'Gemini 4 Neon'
  );
  assert.ok(neonOptionAgain);
  await act(async () => neonOptionAgain.click());
  assert.equal(changes.length, 6);
  assert.equal(changes[5].model, 'gemini-4-neon');
  assert.equal(changes[5].effort, 'high');
  assert.equal(changes[5].contextTokens, 524_288);

  await renderEditor({ provider, model: 'gemini-4-neon-high', effectiveEffort: 'low' });
  assert.match(host.querySelector('.model-trigger').textContent, /High/);
  await renderEditor({ provider, model: 'gemini-4-neon-high', modelParameters: { thinkingLevel: 'low' } });
  assert.match(host.querySelector('.model-trigger').textContent, /High/);
});

test('ModelRouteEditor prefers exact listed rows and leaves undeclared tiers and other providers unchanged', async (t) => {
  const { ModelRouteEditor } = await import('./ModelRouteEditor.tsx');
  window.localStorage.clear();
  const provider = 'acp-antigravity';
  const neon = {
    ...model,
    provider,
    model: 'gemini-4-neon',
    display: 'Gemini 4 Neon',
    fastCapable: false,
  };
  const exactLow = {
    ...model,
    provider,
    model: 'gemini-4-neon-low',
    display: 'Gemini 4 Neon Exact Low',
    effortOptions: [],
    fastCapable: false,
  };
  const otherProvider = { ...neon, provider: 'antigravity-oauth' };
  const host = document.createElement('main');
  document.body.append(host);
  const root = createRoot(host);
  t.after(async () => {
    await act(async () => root.unmount());
    host.remove();
  });

  const renderTrigger = async (value, models) => {
    await act(async () => root.render(React.createElement(ModelRouteEditor, { models, value, onChange() {} })));
    return host.querySelector('.model-trigger').textContent;
  };

  assert.match(
    await renderTrigger({ provider, model: 'gemini-4-neon-low' }, [neon, exactLow]),
    /Gemini 4 Neon Exact Low/,
    'exact listed row wins over grouped tier'
  );
  assert.equal(
    await renderTrigger({ provider, model: 'gemini-4-neon-xhigh' }, [neon]),
    'Select model',
    'undeclared suffix never resolves'
  );
  assert.equal(
    await renderTrigger({ provider: 'antigravity-oauth', model: 'gemini-4-neon-high' }, [otherProvider]),
    'Select model',
    'other providers stay exact-only'
  );
});

const ultraModel = {
  ...model,
  model: 'gpt-ultra-test',
  display: 'Ultra test',
  fastEfforts: ['high', 'low'],
  modelParameterOptions: [
    {
      id: 'serviceTier',
      label: 'Speed',
      kind: 'enum',
      options: [
        { value: 'priority', label: 'Fast' },
        { value: 'ultrafast', label: 'Ultrafast' },
      ],
    },
  ],
};

async function openSpeedPane(selectorProps) {
  const host = document.createElement('main');
  document.body.append(host);
  const root = createRoot(host);
  availableModels = [model, ultraModel];
  await act(async () =>
    root.render(
      React.createElement(ModelSelector, {
        effort: 'high',
        fastCapable: true,
        contextPercent: 100,
        modelDisabled: false,
        tuningDisabled: false,
        invokeResult: (work) => work(),
        applySnapshot() {},
        onOpenSettings() {},
        ...selectorProps,
      })
    )
  );
  await act(async () => {
    await Promise.resolve();
    await Promise.resolve();
  });
  await act(async () => document.querySelector('.model-trigger').click());
  const speedRow = [...document.querySelectorAll('.route-sheet-row')].find((button) =>
    button.textContent.includes('Speed')
  );
  await act(async () => speedRow.click());
  return {
    cleanup: async () => {
      await act(async () => root.unmount());
      host.remove();
    },
  };
}

test('the speed pane offers Ultrafast only for models with the serviceTier option and routes it', async () => {
  const drafts = [];
  const plain = await openSpeedPane({
    provider: model.provider,
    model: model.model,
    fast: false,
    modelParameters: {},
    onDraftModelSelection: (selection) => drafts.push(selection),
  });
  assert.equal(option('Ultrafast'), undefined);
  assert.ok(option('Standard') && option('Fast'));
  await plain.cleanup();

  const ultra = await openSpeedPane({
    provider: ultraModel.provider,
    model: ultraModel.model,
    fast: true,
    modelParameters: { serviceTier: 'priority' },
    onDraftModelSelection: (selection) => drafts.push(selection),
  });
  assert.equal(option('Fast').getAttribute('aria-checked'), 'true');
  assert.equal(option('Ultrafast').getAttribute('aria-checked'), 'false');
  assert.match(option('Ultrafast').textContent, /Fastest speed, highest usage/);
  assert.equal(document.body.textContent.includes('Speed'), true);
  await act(async () => option('Ultrafast').click());
  assert.equal(drafts.at(-1).fast, true);
  assert.equal(drafts.at(-1).modelParameters.serviceTier, 'ultrafast');
  await act(async () => option('Standard').click());
  assert.equal(drafts.at(-1).fast, false);
  await ultra.cleanup();

  const selected = await openSpeedPane({
    provider: ultraModel.provider,
    model: ultraModel.model,
    fast: true,
    modelParameters: { serviceTier: 'ultrafast' },
    onDraftModelSelection: (selection) => drafts.push(selection),
  });
  assert.equal(option('Ultrafast').getAttribute('aria-checked'), 'true');
  assert.equal(option('Fast').getAttribute('aria-checked'), 'false');
  await act(async () => option('Fast').click());
  assert.equal(drafts.at(-1).modelParameters.serviceTier, 'priority');
  assert.equal(drafts.at(-1).fast, true);
  await selected.cleanup();
});

test('a model without a Speed row gets a generic Service tier row; the Ultrafast Speed row does not', async () => {
  const tierModel = {
    ...model,
    model: 'vertex-tier-test',
    display: 'Tier test',
    fastCapable: false,
    fastEfforts: [],
    modelParameterOptions: [
      {
        id: 'serviceTier',
        label: 'Service tier',
        kind: 'enum',
        options: [
          { value: 'standard', label: 'Standard' },
          { value: 'flex', label: 'Flex' },
          { value: 'priority', label: 'Priority' },
        ],
      },
    ],
  };
  const drafts = [];
  const openSheet = async (target, fastCapable) => {
    const host = document.createElement('main');
    document.body.append(host);
    const root = createRoot(host);
    availableModels = [target];
    await act(async () =>
      root.render(
        React.createElement(ModelSelector, {
          effort: 'high',
          fastCapable,
          contextPercent: 100,
          modelDisabled: false,
          tuningDisabled: false,
          invokeResult: (work) => work(),
          applySnapshot() {},
          onOpenSettings() {},
          provider: target.provider,
          model: target.model,
          fast: false,
          modelParameters: {},
          onDraftModelSelection: (selection) => drafts.push(selection),
        })
      )
    );
    await act(async () => {
      await Promise.resolve();
      await Promise.resolve();
    });
    await act(async () => document.querySelector('.model-trigger').click());
    return async () => {
      await act(async () => root.unmount());
      host.remove();
    };
  };
  const tierRow = () =>
    [...document.querySelectorAll('.route-sheet-row')].find((button) => button.textContent.includes('Service tier'));

  const closeTier = await openSheet(tierModel, false);
  assert.ok(tierRow());
  await act(async () => tierRow().click());
  assert.ok(option('Standard') && option('Flex') && option('Priority'));
  await act(async () => option('Priority').click());
  assert.equal(drafts.at(-1).modelParameters.serviceTier, 'priority');
  await closeTier();

  const closeUltra = await openSheet(ultraModel, true);
  assert.equal(tierRow(), undefined);
  await closeUltra();
});

test('/fast parsing accepts ultra and executes Ultrafast only when the model offers it', async () => {
  const { parseFastArgument, createSlashExecutor } = await import('./composer-slash-executor.ts');
  assert.equal(parseFastArgument('ultra', false), 'ultrafast');
  assert.equal(parseFastArgument('ON', false), 'fast');
  assert.equal(parseFastArgument('off', true), 'standard');
  assert.equal(parseFastArgument('', true), 'standard');
  assert.equal(parseFastArgument('bogus', false), null);

  const run = async (capable, argument) => {
    const out = { errors: [], notices: [], drafts: [] };
    const ok = await createSlashExecutor({
      draftMode: true,
      turnBusy: false,
      provider: 'openai',
      model: 'm',
      effort: 'high',
      fast: false,
      fastCapable: true,
      modelParameters: {},
      ultrafastCapable: () => capable,
      onDraftModelSelection: (selection) => out.drafts.push(selection),
      setAttachmentError: (message) => out.errors.push(message),
      showNotice: (message) => out.notices.push(message),
      clearNotice() {},
    })(`/fast ${argument}`);
    return { ok, ...out };
  };
  const refused = await run(false, 'ultra');
  assert.equal(refused.ok, false);
  assert.match(refused.errors.at(-1), /Ultrafast is not available/);
  const accepted = await run(true, 'ultra');
  assert.equal(accepted.drafts[0].fast, true);
  assert.equal(accepted.drafts[0].modelParameters.serviceTier, 'ultrafast');
  const on = await run(true, 'on');
  assert.equal(on.drafts[0].modelParameters.serviceTier, 'priority');
  const bad = await run(true, 'nope');
  assert.equal(bad.errors.at(-1), 'Usage: /fast [on|off|ultra]');
});

test('exact context tokens: input parsing, clamping, and the default/stop collapse', async () => {
  const {
    parseContextTokensInput,
    clampContextTokens,
    contextTokensChange,
    routedExactContextTokens,
    exactContextPercent,
  } = await import('./route-editor-context.ts');
  assert.equal(parseContextTokensInput('500'), 500000);
  assert.equal(parseContextTokensInput('500k'), 500000);
  assert.equal(parseContextTokensInput('0.5m'), 500000);
  assert.equal(parseContextTokensInput('abc'), null);
  assert.equal(parseContextTokensInput('1,000'), 1000000);
  for (const malformed of ['500garbage', '1.2.3', '5m0', 'k', '', '-5', '500 kb']) {
    assert.equal(parseContextTokensInput(malformed), null, malformed);
  }
  const max = 872000;
  assert.equal(clampContextTokens(1000, max), 88000);
  assert.equal(clampContextTokens(5_000_000, max), max);
  assert.equal(clampContextTokens(640400, max), 640000);
  const window = { defaultPercent: 60, defaultTokens: 500000, maxTokens: max };
  assert.deepEqual(contextTokensChange(500000, window), { percent: 60 });
  assert.deepEqual(contextTokensChange(max, window), { percent: 100 });
  assert.deepEqual(contextTokensChange(640000, window), { percent: 70, tokens: 640000 });
  assert.equal(exactContextPercent(640000, max), 73.4);
  assert.equal(routedExactContextTokens(500000, 500000, max), 0);
  assert.equal(routedExactContextTokens(640000, 500000, max), 640000);
  assert.equal(routedExactContextTokens(undefined, 500000, max), 0);
});

test('Context shows the window a session runs at and only a moved Context control writes one (#562)', async () => {
  const { routePreferenceStore } = await import('./app-route-preference.ts');
  const { modelChoiceSelection } = await import('./model-controls.tsx');
  // A non-Lead model whose saved Context (100%) differs from its default window (272k of 872k: 30%).
  const windowModel = {
    ...model,
    model: 'gpt-context-window-test',
    display: 'Window test',
    fastCapable: false,
    contextWindow: 272000,
    maxContextWindow: 872000,
    savedContextPercent: 100,
    modelParameterOptions: [
      {
        id: 'verbosity',
        label: 'Verbosity',
        kind: 'enum',
        options: [
          { value: 'terse', label: 'Terse' },
          { value: 'verbose', label: 'Verbose' },
        ],
      },
    ],
  };
  availableModels = [model, windowModel];
  const routes = [];
  const drafts = [];
  window.mixdogDesktop.setModelRoute = async (selection, sessionId) => {
    routes.push({ selection, sessionId });
    return { ok: true };
  };
  const host = document.createElement('main');
  document.body.append(host);
  let root = null;
  const mount = async (extra) => {
    if (root) await act(async () => root.unmount());
    root = createRoot(host);
    await act(async () =>
      root.render(
        React.createElement(ModelSelector, {
          provider: windowModel.provider,
          model: windowModel.model,
          effort: 'high',
          fast: false,
          fastCapable: false,
          modelParameters: {},
          modelDisabled: false,
          tuningDisabled: false,
          invokeResult: (work) => work(),
          applySnapshot() {},
          onOpenSettings() {},
          // What the app does with a session's applied tuning: it seeds the next draft of that model.
          onRoutePreferenceApplied: (selection) => routePreferenceStore.remember(selection),
          ...extra,
        })
      )
    );
    await act(async () => {
      await Promise.resolve();
      await Promise.resolve();
    });
    await act(async () => host.querySelector('.model-trigger').click());
  };
  const openRow = async (pattern) => {
    const row = [...document.querySelectorAll('.route-sheet-row')].find((button) => pattern.test(button.textContent));
    await act(async () => row.click());
  };
  const contextSlider = async () => {
    await openRow(/^Context/);
    return document.querySelector('input[type="range"][aria-label="Context"]');
  };
  const pickVerbose = async () => {
    await openRow(/^Verbosity/);
    await act(async () => option('Verbose').click());
  };
  const slide = async (slider, percent) => {
    // React's input polyfill in this DOM reads the change off the focused element at a key event.
    await act(async () => slider.focus());
    Object.getOwnPropertyDescriptor(dom.window.HTMLInputElement.prototype, 'value').set.call(slider, String(percent));
    for (const type of ['keydown', 'keyup']) {
      await act(async () =>
        slider.dispatchEvent(new dom.window.KeyboardEvent(type, { key: 'ArrowRight', bubbles: true }))
      );
    }
  };
  try {
    // An older session with no Context of its own: only a model parameter changes.
    await mount({ sessionId: 'session-context-unset-tuning' });
    await pickVerbose();
    assert.equal(routes.length, 1);
    assert.equal(routes[0].selection.modelParameters.verbosity, 'verbose');
    assert.equal('contextPercent' in routes[0].selection, false, 'the shown default window is not sent');
    assert.equal('contextTokens' in routes[0].selection, false);
    const remembered = routePreferenceStore.get(windowModel.provider, windowModel.model);
    assert.equal(remembered.modelParameters.verbosity, 'verbose', 'the tuning reached the next-draft preference');
    assert.equal('contextPercent' in remembered, false, 'the next-draft preference keeps no Context');

    // The next draft that picks this model starts on its saved setting.
    const nextDraft = modelChoiceSelection(windowModel, {
      provider: model.provider,
      model: model.model,
      effort: 'high',
      fast: false,
      modelParameters: {},
      contextPercent: 100,
      exactContextField: {},
    });
    assert.equal(nextDraft.contextPercent, 100);
    await mount({ onDraftModelSelection: (selection) => drafts.push(selection) });
    assert.equal((await contextSlider()).value, '100', 'a new-session draft shows the saved per-model value');
    await mount({ onDraftModelSelection: (selection) => drafts.push(selection) });
    await pickVerbose();
    assert.equal(
      'contextPercent' in drafts.at(-1),
      false,
      'a draft tuning leaves the saved Context to session creation'
    );

    // The same session shows the window it runs at, and choosing 100% is applied.
    await mount({ sessionId: 'session-context-unset' });
    const slider = await contextSlider();
    assert.equal(slider.value, '30', 'a session with no Context of its own shows the default window it runs at');
    await slide(slider, 100);
    assert.equal(routes.length, 2, 'choosing 100% is a change from the default window');
    assert.equal(routes[1].sessionId, 'session-context-unset');
    assert.equal(routes[1].selection.contextPercent, 100);

    // An exact-token route travels as its own tokens, with no percent beside them.
    await mount({ sessionId: 'session-context-exact', contextTokens: 640000 });
    assert.equal((await contextSlider()).value, '73.4');
    await mount({ sessionId: 'session-context-exact', contextTokens: 640000 });
    await pickVerbose();
    assert.equal(routes.length, 3);
    assert.equal(routes[2].selection.contextTokens, 640000);
    assert.equal('contextPercent' in routes[2].selection, false);
  } finally {
    if (root) await act(async () => root.unmount());
    host.remove();
    delete window.mixdogDesktop.setModelRoute;
  }
});

test('an exact Context window survives switching a model away and back, remembered or saved', async () => {
  const { useDraftPanePreferences } = await import('./use-draft-pane-preferences.ts');
  const tokenModel = {
    ...model,
    model: 'gpt-saved-tokens-test',
    display: 'Saved tokens test',
    fastCapable: false,
    contextWindow: 272000,
    maxContextWindow: 872000,
    savedContextTokens: 640000,
  };
  availableModels = [model, tokenModel];
  const routes = [];
  window.mixdogDesktop.setModelRoute = async (selection, sessionId) => {
    routes.push({ selection, sessionId });
    return { ok: true };
  };
  const selectorProps = {
    effort: 'high',
    fast: false,
    fastCapable: false,
    modelParameters: {},
    modelDisabled: false,
    tuningDisabled: false,
    invokeResult: (work) => work(),
    applySnapshot() {},
    onOpenSettings() {},
  };
  // A conversation's picker with the app's own next-task preference callback.
  function SessionPicker() {
    const selection = { kind: 'session', id: 'session-saved-tokens' };
    const selectionRef = React.useRef(selection);
    selectionRef.current = selection;
    const drafts = useDraftPanePreferences({
      selection,
      selectionRef,
      snapshot: {},
      projectCatalogValidated: true,
      preferredDraftProjectPath: '',
      effectiveDraftProjectPath: (candidate) => String(candidate || ''),
    });
    return React.createElement(ModelSelector, {
      ...selectorProps,
      provider: model.provider,
      model: model.model,
      sessionId: 'session-saved-tokens',
      onRoutePreferenceApplied: drafts.rememberSessionRouteForNextTask,
    });
  }
  const host = document.createElement('main');
  document.body.append(host);
  let root = null;
  const mount = async (element) => {
    if (root) await act(async () => root.unmount());
    root = createRoot(host);
    await act(async () => root.render(element));
    await act(async () => {
      await Promise.resolve();
      await Promise.resolve();
    });
  };
  const openRow = async (pattern) => {
    const row = [...document.querySelectorAll('.route-sheet-row')].find((button) => pattern.test(button.textContent));
    await act(async () => row.click());
  };
  const pick = async (display) => {
    await act(async () => host.querySelector('.model-trigger').click());
    await openRow(/^Model/);
    const row = [...document.querySelectorAll('[role="option"]')].find((button) =>
      button.textContent.includes(display)
    );
    await act(async () => row.click());
  };
  const contextSlider = async () => {
    if (!document.querySelector('.route-sheet-row')) {
      await act(async () => host.querySelector('.model-trigger').click());
    }
    await openRow(/^Context/);
    return document.querySelector('input[type="range"][aria-label="Context"]');
  };
  try {
    await mount(React.createElement(SessionPicker));
    await pick('Saved tokens test');
    assert.equal(routes.at(-1).selection.model, tokenModel.model);
    assert.equal(routes.at(-1).selection.contextTokens, 640000, 'the saved exact window is sent');
    assert.equal(routes.at(-1).selection.contextPercent, 70);
    for (let round = 0; round < 2; round += 1) {
      await pick('Fast handoff test');
      assert.equal(routes.at(-1).selection.model, model.model);
      await pick('Saved tokens test');
      assert.equal(routes.at(-1).selection.contextTokens, 640000, `the exact window survives return ${round + 1}`);
      assert.equal(routes.at(-1).selection.contextPercent, 70);
    }
    assert.equal((await contextSlider()).value, '73.4', 'the exact window is shown');

    // A percentage chosen later replaces the exact window the preference held.
    const slider = document.querySelector('input[type="range"][aria-label="Context"]');
    await act(async () => slider.focus());
    Object.getOwnPropertyDescriptor(dom.window.HTMLInputElement.prototype, 'value').set.call(slider, '50');
    for (const type of ['keydown', 'keyup']) {
      await act(async () =>
        slider.dispatchEvent(new dom.window.KeyboardEvent(type, { key: 'ArrowRight', bubbles: true }))
      );
    }
    assert.equal(routes.at(-1).selection.contextPercent, 50);
    assert.equal('contextTokens' in routes.at(-1).selection, false);
    await mount(React.createElement(SessionPicker));
    await pick('Saved tokens test');
    assert.equal(routes.at(-1).selection.contextPercent, 50);
    assert.equal('contextTokens' in routes.at(-1).selection, false, 'the replaced exact window does not come back');

    // A draft that never switched models shows the saved exact window.
    await mount(
      React.createElement(ModelSelector, {
        ...selectorProps,
        provider: tokenModel.provider,
        model: tokenModel.model,
        onDraftModelSelection() {},
      })
    );
    assert.equal((await contextSlider()).value, '73.4');
  } finally {
    if (root) await act(async () => root.unmount());
    host.remove();
    delete window.mixdogDesktop.setModelRoute;
  }
});

test('modelChoiceSelection preserves all three autoEffort states even while judge is uninstalled', async () => {
  const { modelChoiceSelection } = await import('./model-controls.tsx');
  const { publishAutoEffort } = await import('./auto-effort-store.ts');
  const oldFlag = window.mixdogDesktop.routeAutoEffort;
  window.mixdogDesktop.routeAutoEffort = true;
  publishAutoEffort({ autoEffort: { installed: false, enabled: true, supported: true } });
  const baseOption = (id, extra = {}) => ({
    ...model,
    model: id,
    autoEffortCapable: true,
    ...extra,
  });
  const current = {
    provider: model.provider,
    model: 'current-model',
    effort: 'high',
    fast: false,
    effortAuto: undefined,
    modelParameters: {},
    contextPercent: 100,
    exactContextField: {},
  };
  try {
    const plain = modelChoiceSelection(baseOption('unpicked-model'), current);
    assert.equal(Object.hasOwn(plain, 'effortAuto'), false, 'unpicked model omits effortAuto instead of writing false');
    assert.equal(modelChoiceSelection(baseOption('saved-on', { savedEffortAuto: true }), current).effortAuto, true);
    assert.equal(modelChoiceSelection(baseOption('saved-off', { savedEffortAuto: false }), current).effortAuto, false);
    assert.equal(
      Object.hasOwn(modelChoiceSelection(baseOption('current-model'), current), 'effortAuto'),
      false,
      'same model with absent effortAuto keeps it absent'
    );
    assert.equal(modelChoiceSelection(baseOption('current-model'), { ...current, effortAuto: true }).effortAuto, true);
    assert.equal(
      modelChoiceSelection(baseOption('current-model'), { ...current, effortAuto: false }).effortAuto,
      false
    );
  } finally {
    window.mixdogDesktop.routeAutoEffort = oldFlag;
    publishAutoEffort({ autoEffort: { installed: false, enabled: false, supported: true } });
  }
});
