import assert from 'node:assert/strict';
import { mkdtempSync, readFileSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import test from 'node:test';

import actions from '../../../../../native/core/crates/mixdog-core-api/src/browser_actions.json' with { type: 'json' };
import { createBrowserAgentBridge } from './agent-bridge.ts';
import { createBrowserBridgeForward, forwardBrowserCommand } from './bridge-forward.ts';

function fakeCore(handlers) {
  const calls = [];
  const request = async (method, params) => {
    calls.push({ method, params });
    return handlers[method](params);
  };
  return { calls, request };
}

async function post(dataDirectory, body) {
  const discovery = JSON.parse(readFileSync(join(dataDirectory, 'browser-bridge.json'), 'utf8'));
  return fetch(`http://127.0.0.1:${discovery.port}/command`, {
    method: 'POST',
    headers: { authorization: `Bearer ${discovery.token}`, 'content-type': 'application/json' },
    body: JSON.stringify(body),
  });
}

async function withBridge(handlers, run) {
  const dataDirectory = mkdtempSync(join(tmpdir(), 'mixdog-bridge-forward-'));
  const core = fakeCore(handlers);
  const events = [];
  const { promise: ready, resolve } = Promise.withResolvers();
  const bridge = createBrowserBridgeForward({
    request: core.request,
    dataDirectory,
    redactError: String,
    lifecycle: {
      begin: () => events.push('begin'),
      ready: () => {
        events.push('ready');
        resolve();
      },
      inactive: () => events.push('inactive'),
      end: () => events.push('end'),
    },
  });
  try {
    bridge.start();
    await ready;
    await run({ core, events, dataDirectory });
  } finally {
    await bridge.stop();
    rmSync(dataDirectory, { recursive: true, force: true });
  }
}

test('a command is run by the core and its value, timing and failure reach the runtime unchanged', async () => {
  const value = { text: 'ok', outcome: 'blocked', timing: { commandMs: 3 } };
  await withBridge(
    {
      'browser/bridge/run': ({ command }) =>
        command.action === 'click'
          ? { ok: false, error: 'boom', timing: { commandMs: 9 } }
          : command.action === 'scroll'
            ? { ok: false, error: 'too many concurrent browser commands', status: 429 }
            : { ok: true, value },
    },
    async ({ core, events, dataDirectory }) => {
      const ok = await post(dataDirectory, { action: 'read', session_id: 's1', turn_id: 2 });
      assert.deepEqual(await ok.json(), { ok: true, value });
      assert.equal(core.calls[0].method, 'browser/bridge/run');
      assert.deepEqual(core.calls[0].params.command, { action: 'read', session_id: 's1', turn_id: 2 });
      assert.match(core.calls[0].params.signalId, /^browser-bridge-/);

      const failed = await post(dataDirectory, { action: 'click' });
      assert.equal(failed.status, 200);
      assert.deepEqual(await failed.json(), { ok: false, error: 'boom', timing: { commandMs: 9 } });

      const busy = await post(dataDirectory, { action: 'scroll' });
      assert.equal(busy.status, 429);
      assert.match((await busy.json()).error, /too many concurrent/);
      assert.deepEqual(events, ['begin', 'ready']);
    }
  );
});

test('begin_turn and finish_turn go to the turn method; a bad cleanup context is refused before the core', async () => {
  await withBridge(
    { 'browser/bridge/turn': () => ({ ok: true, value: { text: 'Browser turn started.' } }) },
    async ({ core, dataDirectory }) => {
      const began = await post(dataDirectory, { action: 'begin_turn', session_id: 's1', turn_id: 4 });
      assert.deepEqual(await began.json(), { ok: true, value: { text: 'Browser turn started.' } });
      await post(dataDirectory, { action: 'finish_turn', session_id: 's1', turn_id: 4, aborted: true });
      assert.deepEqual(
        core.calls.map((call) => call.params),
        [
          { phase: 'begin', sessionId: 's1', turnId: 4 },
          { phase: 'finish', sessionId: 's1', turnId: 4, aborted: true },
        ]
      );
      for (const bad of [
        { turn_id: 4 },
        { session_id: 's1', turn_id: 0 },
        { session_id: 's1', turn_id: 1.5 },
        { session_id: 's1', turn_id: 1, url: 'x' },
      ]) {
        const reply = await (await post(dataDirectory, { action: 'finish_turn', ...bad })).json();
        assert.equal(reply.error, 'Invalid browser task cleanup context.');
      }
      assert.equal(core.calls.length, 2);
    }
  );
});

test('a dropped caller aborts the core call by its signal id', async () => {
  const { calls, request } = fakeCore({
    'browser/bridge/run': () => new Promise(() => undefined),
    'browser/bridge/abort': () => ({ cancelled: 1 }),
  });
  const controller = new AbortController();
  const running = forwardBrowserCommand(request, { action: 'read' }, controller.signal);
  controller.abort(new Error('browser bridge client disconnected'));
  await assert.rejects(running, /client disconnected/);
  assert.equal(calls[1].method, 'browser/bridge/abort');
  assert.equal(calls[1].params.signalId, calls[0].params.signalId);
});

test('an unreachable core answers the runtime with its reason', async () => {
  const request = async () => {
    throw new Error('core is not connected');
  };
  await assert.rejects(
    forwardBrowserCommand(request, { action: 'read' }, new AbortController().signal),
    /core is not connected/
  );
});

/** The desktop's own bridge over parts that record which of the core's actions ran. */
function agentBridge(options, reached = []) {
  const { promise: ready, resolve } = Promise.withResolvers();
  const ran =
    (name) =>
    (...args) => {
      reached.push(name === 'page' ? args[1] : name);
      return { text: name };
    };
  const bridge = createBrowserAgentBridge({
    chains: new Map(),
    pendingReads: new Map(),
    execute: async (command) => ran(command.action)(),
    finishTurn: () => 0,
    beginTurn: () => {},
    secretFill: { precheck: ran('secret_precheck'), fill: ran('secret_fill') },
    savedLogin: {
      admit: ran('saved_login_admit'),
      release: ran('saved_login_release'),
      value: ran('saved_login_value'),
    },
    handoffPage: ran('page'),
    visibleGuests: () => [],
    lifecycle: { attachDebuggerEagerly() {}, destroyAllBackgroundPages() {} },
    onDiagnostic: (event) => {
      if (event === 'browser-bridge-ready') resolve();
    },
    ...options,
  });
  return { bridge, ready };
}

test('createBrowserAgentBridge with forward routes loopback commands to the core and never invokes local execution', async () => {
  const dataDirectory = mkdtempSync(join(tmpdir(), 'mixdog-agent-bridge-forward-'));
  const core = fakeCore({
    'browser/bridge/run': ({ command }) => ({ ok: true, value: { text: `core:${command.action}` } }),
  });
  let localExecuteCalls = 0;
  const { bridge, ready } = agentBridge({
    forward: core.request,
    dataDirectory,
    execute: async () => {
      localExecuteCalls += 1;
      throw new Error('local Electron approval path must not run when forwarded to core');
    },
  });
  try {
    bridge.start();
    await ready;
    const response = await post(dataDirectory, {
      action: 'click',
      ref: 'r1',
      session_id: 'sess_home_marketer',
      turn_id: 1,
    });
    assert.deepEqual(await response.json(), { ok: true, value: { text: 'core:click' } });
    assert.equal(localExecuteCalls, 0);
    assert.equal(core.calls.length, 1);
    assert.equal(core.calls[0].method, 'browser/bridge/run');
    assert.equal(core.calls[0].params.command.action, 'click');
  } finally {
    await bridge.stop();
    rmSync(dataDirectory, { recursive: true, force: true });
  }
});

test('the loopback bridge takes a tool action and its turn marks only, forwarded to the core or run here', async () => {
  const turns = ['begin_turn', 'finish_turn'];
  const refused = [
    ...actions.internal.filter((action) => !turns.includes(action)),
    ...actions.client,
    'saved_login_check',
    'saved_login_type',
    'secret_input',
    'teleport',
  ];
  for (const forwarded of [true, false]) {
    const dataDirectory = mkdtempSync(join(tmpdir(), 'mixdog-bridge-actions-'));
    const core = fakeCore({
      'browser/bridge/run': () => ({ ok: true, value: { text: 'ran' } }),
      'browser/bridge/turn': () => ({ ok: true, value: { text: 'ran' } }),
    });
    const reached = [];
    const { bridge, ready } = agentBridge({ dataDirectory, ...(forwarded ? { forward: core.request } : {}) }, reached);
    const ask = async (action, extra = {}) =>
      (await post(dataDirectory, { action, session_id: 's1', turn_id: 1, ...extra })).json();
    try {
      bridge.start();
      await ready;
      for (const action of refused) {
        for (const named of [action, ` ${action} `, action.toUpperCase()]) {
          const reply = await ask(named, { request_id: 'secret_0123456789abcdef', internal: true });
          assert.match(reply.error, /^unknown browser action/, `${named} forwarded=${forwarded}`);
        }
      }
      assert.deepEqual([core.calls, reached], [[], []], 'none of them ran anything');
      for (const action of turns) assert.equal((await ask(action)).ok, true, action);
      for (const action of actions.tool) {
        assert.doesNotMatch((await ask(action)).error ?? '', /unknown browser action/, action);
      }
    } finally {
      await bridge.stop();
      rmSync(dataDirectory, { recursive: true, force: true });
    }
  }
});
