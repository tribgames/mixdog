// Expectations come from the spec map and the Rust schema (protocol.md section 12.4, `operations_map.json`,
// `client_methods.json`), not from the router.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';

import {
  ACTION_OVERRIDES,
  OVERRIDE_THREAD_SOURCE,
} from '../../../../../packages/protocol-client/src/actions/action-overrides.mjs';
import { isOfferedRequest } from '../../../../../packages/protocol-client/src/method-table.ts';
import { METHOD_ARGS } from '../../../../../packages/protocol-client/src/actions/method-args.generated.mjs';
import { DESKTOP_CAPABILITIES } from '../../shared/contract-capabilities.ts';
import { createDesktopConnection } from '../connections/desktop-connection.ts';
import { DesktopServiceClient } from '../desktop-service-client.ts';
import { DESKTOP_OVERRIDE_THREAD_SOURCE, createCapabilityLane, routeCapability } from './capability-route.ts';

const schemaDir = new URL('../../../../../native/core/crates/mixdog-app-protocol/schema/', import.meta.url);
const json = (name) => JSON.parse(readFileSync(new URL(name, schemaDir), 'utf8'));
const specActions = new Map(
  json('operations_map.json')
    .inventory.filter((row) => row.list === 'actions')
    .map((row) => [row.name, row.target])
);
const methodTable = new Map(json('method_table.json').clientMethods.map((row) => [row.method, row]));
const clientMethods = json('client_methods.json');
const paramsSchema = (method) => clientMethods.definitions[clientMethods.methods[method].params.$ref.split('/').pop()];

/** Capabilities with no request op (desktop-gaps-1): the spec map points them at a pushed section or deletes them. They
 *  fail before anything is sent. `noteUserInput` is a notification, sent by the lane and not routed to a request. */
const NOTIFIED = ['noteUserInput', 'noteDraftProviders'];
const HANDLER_REQUIRES_THREAD = [
  'getBranchMenu',
  'setOutputStyle',
  'setOrchestrationMode',
  'contextStatus',
  'setRoute',
  'setFast',
  'selectBranch',
  'requestWorktree',
];
const NOT_ROUTED = [
  ...NOTIFIED,
  'listPresets',
  'getWebSearchRoute',
  'listAgents',
  'listWorkflows',
  'listProviders',
  'getProviderSetup',
  'getProviderAccounts',
  'getOnboardingStatus',
];

/** A fake core. `calls` are the ops a capability sent; `all` adds the lane's own requests (`thread/start` of the control
 *  thread, `thread/read` of the state a reply carries). `states` is what `thread/read` answers per thread. */
function recordingLane(answer = async () => ({ ok: true })) {
  const calls = [];
  const all = [];
  const states = new Map();
  const world = { starts: 0, failStarts: 0, shell: [], inputs: [], draftProviders: [], responses: [] };
  const listeners = new Set();
  // The live client's pending set (the library client's: added on an ask the core offers every connection, removed on resolve,
  // dropped with the socket).
  const pending = [];
  const protocol = {
    snapshot: () => ({ status: 'ready', entries: world.shell }),
    noteUserInput: (at) => world.inputs.push(at),
    noteDraftProviders: (providers) => world.draftProviders.push([...providers]),
    respond: (id, answer) => world.responses.push({ id, answer }),
    pendingServerRequests: () => pending,
    onEvent: (listener) => {
      listeners.add(listener);
      return () => listeners.delete(listener);
    },
    call: async (method, params) => {
      // The connection's wait for its first open: the client appears, and holds what it starts from then on.
      if (method === 'thread/start' && world.firstOpen) {
        await world.firstOpen;
        if (!link.client) newClient();
      }
      all.push({ method, params });
      if (method === 'thread/start') {
        if (world.failStarts > 0) {
          world.failStarts -= 1;
          throw new Error('core busy');
        }
        world.starts += 1;
        const id = `control-${world.starts}`;
        // The library's client holds the control thread it started (`threadSubscription(id).held`).
        link.client?.held.add(id);
        return { thread: { id } };
      }
      if (method === 'thread/read') {
        const state = states.get(params.threadId) ?? {};
        return { thread: { id: params.threadId }, state, items: [], hasOlder: false };
      }
      calls.push({ method, params });
      return answer(method, params);
    },
  };
  const emit = (event) => {
    if (event.type === 'serverRequest') {
      if (isOfferedRequest(event.request.method)) pending.push(event.request);
    } else if (event.type === 'serverRequestResolved')
      pending.splice(0, pending.length, ...pending.filter((r) => r.id !== event.params.requestId));
    else if (event.type === 'status' && event.status.state !== 'ready') pending.length = 0;
    listeners.forEach((listener) => {
      listener(event);
    });
  };
  // The client the connection exposes: what it holds (`threadSubscription`) and what it was told to let go (`unsubscribeThread`).
  const link = { client: null, released: [] };
  const newClient = () =>
    (link.client = {
      held: new Set(),
      threadSubscription(id) {
        return { held: this.held.has(id) };
      },
      async unsubscribeThread(id) {
        this.held.delete(id);
        link.released.push(id);
      },
    });
  newClient();
  protocol.client = () => link.client;
  const replace = () => void newClient(); // a reopen: another client, which holds nothing of the old one's
  return { calls, all, states, world, emit, replace, link, lane: createCapabilityLane({ protocol }) };
}

// The capabilities whose op takes the session as `threadId`, derived from the ops themselves: routed for a session, `threadId`
// is the session and the Rust schema declares it. An op that names its target in an argument (`deleteSession`) is not one,
// nor one that names the session only when the call has one (`session-if-named`).
const SESSION_CALLS = DESKTOP_CAPABILITIES.filter((capability) => {
  if (NOT_ROUTED.includes(capability) || DESKTOP_OVERRIDE_THREAD_SOURCE[capability] === 'session-if-named')
    return false;
  const { method, params } = routeCapability(capability, [], 'pane-1');
  return params.threadId === 'pane-1' && 'threadId' in paramsSchema(method).properties;
});

test('a call that takes a session, without one, names the control thread; a call whose op has none names no thread', async () => {
  assert.ok(SESSION_CALLS.length > 100);
  // retryFailedTurn is the one whose thread is an argument that falls back to the call's session when left out.
  for (const capability of [...SESSION_CALLS, 'retryFailedTurn']) {
    const { calls, lane } = recordingLane();
    await lane.invoke(capability, [], undefined);
    await lane.invoke(capability, [], 'pane-1');
    assert.equal(calls.length, 2, capability);
    assert.deepEqual(
      calls.map((call) => call.params.threadId),
      ['control-1', 'pane-1'],
      capability
    );
    assert.equal(calls[0].method, calls[1].method, capability);
  }
  const others = DESKTOP_CAPABILITIES.filter(
    (capability) =>
      !NOT_ROUTED.includes(capability) && !SESSION_CALLS.includes(capability) && capability !== 'retryFailedTurn'
  );
  for (const capability of others) {
    const { calls, lane } = recordingLane();
    await lane.invoke(capability, [], undefined);
    assert.ok(!('threadId' in (calls[0]?.params ?? {})), capability);
  }
});

// An explicit target is whatever id the caller names, a valid session id included, `control-1` the control thread's and the
// ids a routing helper might pick for itself too: it is never taken for the call's session and the request is as routed.
test('an explicit target is never rerouted, whatever valid id it holds', async () => {
  const targets = ['session-probe', 'control-1', 'pane-1', 'sess_0123456789abcdef'];
  const withTarget = {
    inheritFrom: (id) => [id, { compact: false }],
    deleteSession: (id) => [id],
    deleteSessionIfIdle: (id) => [id, 'turn-1'],
    renameSessionTitle: (id) => [id, 'title'],
    scheduleQuotaResume: (id) => [id],
    cancelQuotaResume: (id) => [id],
    continueSessionInModel: (id) => [id, { provider: 'openai', model: 'gpt-5' }],
    retryFailedTurn: (id) => [id, 'turn-1'],
  };
  const arguments_ = Object.entries(OVERRIDE_THREAD_SOURCE)
    .filter(([, source]) => source.startsWith('argument'))
    .map(([name]) => name);
  assert.deepEqual(Object.keys(withTarget).sort(), arguments_.sort());
  for (const [capability, build] of Object.entries(withTarget)) {
    for (const id of targets) {
      const { calls, lane } = recordingLane(async (method) =>
        method === 'thread/fork' ? { thread: { id: 'heir' } } : { ok: true }
      );
      await lane.invoke(capability, build(id), undefined);
      assert.deepEqual(calls, [routeCapability(capability, build(id), undefined)], `${capability}(${id})`);
    }
  }
  const { calls, lane } = recordingLane(async () => ({ thread: { id: 'heir-1' } }));
  await lane.invoke('inheritFrom', ['session-probe', { compact: false }], 'heir-1');
  assert.deepEqual(calls, [
    { method: 'thread/fork', params: { threadId: 'session-probe', intoThreadId: 'heir-1', compact: false } },
  ]);
});

// The incident: the control thread a `thread/start` subscribed lost its subscriber after the library redialled, was unloaded and
// swept, and the lane still named it. The client now holds and resumes the thread it started (packages/protocol-client
// control-thread-held.test.ts); the lane keeps its id for as long as the current client holds it.
const RESIZE = [{ data: 'AAAA', mimeType: 'image/png' }];
const resizedOn = (calls) =>
  calls.filter((call) => call.method === 'thread/resizeImage').map((call) => call.params.threadId);

test('a control thread the client no longer holds (the core lost it) is replaced by a new one', async () => {
  const { calls, lane, link, world } = recordingLane();
  await lane.invoke('resizeImage', RESIZE, undefined);
  link.client.held.delete('control-1');
  await lane.invoke('resizeImage', RESIZE, undefined);
  await lane.invoke('resizeImage', RESIZE, undefined);
  assert.equal(world.starts, 2);
  assert.deepEqual(resizedOn(calls), ['control-1', 'control-2', 'control-2']);
});

// Ownership is settled before a capability names the thread: the client's resume after a redial has ended first, and a thread the
// core refused to resume is not named; the lane starts a new one and sends once to it.
test('a capability waits for the client to settle the control thread, and a thread it lost is never named', async () => {
  const { calls, lane, link, world } = recordingLane();
  await lane.invoke('resizeImage', RESIZE, undefined);
  let settle;
  const gate = new Promise((resolve) => (settle = resolve));
  link.client.whenHeldSettled = () => gate;
  const pending = lane.invoke('resizeImage', RESIZE, undefined);
  await new Promise((resolve) => setImmediate(resolve));
  assert.equal(calls.length, 1, 'nothing is sent while the resume is unanswered');
  link.client.held.delete('control-1'); // the core refused the resume
  settle();
  await pending;
  assert.equal(world.starts, 2);
  assert.deepEqual(resizedOn(calls), ['control-1', 'control-2']);
});

test('every routed capability sends the op the spec map names, with params the Rust schema declares', () => {
  const routed = DESKTOP_CAPABILITIES.filter((capability) => !NOT_ROUTED.includes(capability));
  assert.equal(routed.length + NOT_ROUTED.length, DESKTOP_CAPABILITIES.length);
  for (const capability of routed) {
    const target = specActions.get(capability);
    const wanted = target.kind === 'method' ? [target.target] : target.kind === 'methods' ? target.target : [];
    const { method } = routeCapability(capability, [], 'pane-1');
    assert.ok(wanted.includes(method), `${capability} -> ${method}, spec ${JSON.stringify(target)}`);
    assert.ok(methodTable.has(method), `${method} is a client method`);
    const schema = paramsSchema(method);
    const verbatim = !Object.hasOwn(ACTION_OVERRIDES, capability) && Object.hasOwn(METHOD_ARGS, method);
    // A verbatim action is given a value for every position it has; an override only its thread.
    const given = verbatim ? ['a0', 'a1', 'a2', 'a3', 'a4', 'a5'].slice(0, METHOD_ARGS[method].args.length) : [];
    const { params } = routeCapability(capability, given, 'pane-1');
    for (const name of Object.keys(params)) {
      assert.ok(name in schema.properties, `${capability}: ${name} is a param of ${method}`);
    }
    assert.equal('threadId' in params, 'threadId' in schema.properties, `${capability}: threadId follows the schema`);
    if (verbatim) {
      for (const name of (schema.required ?? []).filter((required) => required !== 'opId')) {
        assert.ok(name in params, `${capability}: ${method} requires ${name}`);
      }
    }
  }
  // The ops that cannot run without a thread are session calls, which the lane addresses to the control thread: the ones whose
  // schema requires it, and the eight whose optional `threadId` the Rust handler needs (`thread_of`, or `null` without one).
  const requiresThread = routed.filter((capability) =>
    (paramsSchema(routeCapability(capability, [], 'pane-1').method).required ?? []).includes('threadId')
  );
  for (const capability of [
    ...requiresThread,
    ...HANDLER_REQUIRES_THREAD.filter((name) => DESKTOP_CAPABILITIES.includes(name)),
  ])
    assert.ok(SESSION_CALLS.includes(capability) || capability === 'retryFailedTurn', capability);
  for (const capability of HANDLER_REQUIRES_THREAD) {
    const { method } = routeCapability(capability, [], 'pane-1');
    assert.ok(
      !(paramsSchema(method).required ?? []).includes('threadId'),
      `${capability}: the schema leaves threadId optional`
    );
  }
});

test("a connection with a core endpoint routes its client's capabilities through that core", async () => {
  const calls = [];
  const protocol = {
    call: async (method, params) => {
      calls.push({ method, params });
      return { servers: [] };
    },
    snapshot: () => ({ status: 'ready', entries: [] }),
    // As a connection whose client is not open answers (connection.ts: null while none is open).
    client: () => null,
    onEvent: () => () => {},
    onStoreChange: () => () => {},
    onReplaced: () => () => {},
    watchSection: () => () => {},
    pendingServerRequests: () => [],
    close: async () => {},
  };
  const connection = createDesktopConnection(
    { id: 'local', kind: 'local', name: 'PC' },
    {
      sessionOptions: () => ({
        userDataPath: '',
        packaged: false,
        resourcesPath: '',
        appPath: '',
        appVersion: '0.0.0',
        rendererDir: '',
      }),
      appVersion: '0.0.0',
      createProtocol: () => protocol,
    }
  );
  try {
    assert.equal(typeof connection.client.options.operationLane?.invoke, 'function');
    const result = await connection.client.invokeCapability('mcpStatus', [], 'pane-7');
    assert.deepEqual(result.value, { servers: [] });
    assert.deepEqual(calls, [
      { method: 'mcp/mcpStatus', params: { threadId: 'pane-7' } },
      { method: 'thread/read', params: { threadId: 'pane-7', window: { none: true } } },
    ]);
  } finally {
    await connection.dispose();
  }
});

test('the queue, review and model actions send the exact op and params of desktop-gaps-1', () => {
  const at = (capability, args, session = 's1') => routeCapability(capability, args, session);
  assert.deepEqual(at('restoreQueued', ['typed', 'q1']), {
    method: 'thread/queue/delete',
    params: { threadId: 's1', queuedId: 'q1', currentText: 'typed', restore: true },
  });
  assert.deepEqual(at('prioritizeQueued', ['q1', 'turn-a']), {
    method: 'turn/steer',
    params: { threadId: 's1', queuedId: 'q1', expectedTurnId: 'turn-a' },
  });
  assert.deepEqual(at('getSessionReviewDiff', []), {
    method: 'review/diff/get',
    params: { threadId: 's1', scope: 'session' },
  });
  assert.deepEqual(at('getSessionReviewFilePatch', ['a.ts', 'b.ts']), {
    method: 'review/diff/get',
    params: { threadId: 's1', scope: 'session', path: 'a.ts', oldPath: 'b.ts' },
  });
  assert.deepEqual(at('getSessionReviewFilePatch', ['a.ts']).params, {
    threadId: 's1',
    scope: 'session',
    path: 'a.ts',
  });
  assert.deepEqual(at('getTurnReviewDiff', [{ summary: true, known: 'k', refresh: true, poll: true }]), {
    method: 'review/diff/get',
    params: { threadId: 's1', scope: 'turn', summary: true, known: 'k' },
  });
  assert.deepEqual(at('getTurnReviewDiff', [{ summary: false }]).params, { threadId: 's1', scope: 'turn' });
  assert.deepEqual(at('getTurnReviewDiff', []).params, { threadId: 's1', scope: 'turn' });
  assert.deepEqual(at('getTurnReviewFilePatch', ['a.ts']), {
    method: 'review/diff/get',
    params: { threadId: 's1', scope: 'turn', path: 'a.ts' },
  });
  assert.deepEqual(at('getTurnChanges', [{ checkpointId: 'c1', patch: true, file: 'a.ts' }]), {
    method: 'review/diff/get',
    params: { threadId: 's1', scope: 'turn', checkpointId: 'c1', patch: true, path: 'a.ts' },
  });
  assert.deepEqual(at('setModel', ['gpt']), {
    method: 'route/set',
    params: { threadId: 's1', route: { model: 'gpt' } },
  });
});

const notAvailable = Object.assign(new Error('rpc'), {
  detail: { kind: 'rpc', data: { reason: 'domainError', domain: 'thread', message: 'Session is not available.' } },
});

function renameClient(returned) {
  const { all, lane } = recordingLane(async () => {
    if (returned === false) throw notAvailable;
    return { ok: true };
  });
  const client = new DesktopServiceClient({
    connect() {
      throw new Error('a local service must not be reached');
    },
    sessionOptions: () => ({}),
    capabilityLane: lane,
  });
  return { all, client };
}

test('renameSession validates before sending and gives the window the core refusal for valid titles', async () => {
  const titles = [
    ['', null],
    [' \n\t ', null],
    ['<file>attached text</file>', null],
    ['[Pasted text #1]', null],
    ['Roadmap', 'Roadmap'],
    ['  A\tnew\n title  ', 'A new title'],
    ['작업 계획', '작업 계획'],
    ['Issue #42!', 'Issue #42!'],
    ['a'.repeat(100), 'a'.repeat(100)],
    ['b'.repeat(101), `${'b'.repeat(99)}…`],
  ];
  for (const [title, normalized] of titles) {
    for (const accepted of [true, false]) {
      const { all, client } = renameClient(accepted);
      const rename = client.renameSession('sess-1', title);
      if (normalized === null) {
        await assert.rejects(rename, { name: 'TypeError', message: 'Session title is invalid.' });
        assert.deepEqual(all, []);
      } else {
        if (accepted) await rename;
        else await assert.rejects(rename, { name: 'Error', message: 'Session is not available.' });
        assert.deepEqual(
          all.filter((call) => call.method === 'thread/name/set'),
          [{ method: 'thread/name/set', params: { threadId: 'sess-1', title: normalized } }]
        );
      }
    }
  }
});

const wireRefusal = (reason, data) =>
  Object.assign(new Error(`-32600 ${reason} ${reason}`), {
    detail: { kind: 'rpc', code: -32600, reason, message: reason, data: { reason, ...data } },
  });

test('previewUndo and undoToPoint route to thread/undo methods and propagate typed RPC errors instead of null', async () => {
  assert.deepEqual(routeCapability('previewUndo', ['pos-1'], 't1'), {
    method: 'thread/undo/preview',
    params: { threadId: 't1', position: 'pos-1' },
  });
  assert.deepEqual(routeCapability('undoToPoint', ['pos-1', 'tok-1', 'conversationAndFiles'], 't1'), {
    method: 'thread/undo',
    params: { threadId: 't1', position: 'pos-1', previewToken: 'tok-1', mode: 'conversationAndFiles' },
  });
  assert.deepEqual(routeCapability('undoToPoint', ['pos-1', 'tok-1', 'conversationOnly', 'op-1'], 't1'), {
    method: 'thread/undo',
    params: { threadId: 't1', position: 'pos-1', previewToken: 'tok-1', mode: 'conversationOnly', opId: 'op-1' },
  });
  // A retry names only its operation (`ThreadUndoParams`: position, previewToken and mode are optional).
  assert.deepEqual(routeCapability('undoToPoint', [null, null, null, 'op-1'], 't1'), {
    method: 'thread/undo',
    params: { threadId: 't1', opId: 'op-1' },
  });
  assert.deepEqual(routeCapability('abandonUndo', ['op-1'], 't1'), {
    method: 'thread/undo/abandon',
    params: { threadId: 't1', opId: 'op-1' },
  });
  for (const refusal of [
    wireRefusal('itemNotFound', { threadId: 't1', itemId: 'pos-1' }),
    wireRefusal('preconditionFailed', { expected: 'idle', actual: 'running' }),
    wireRefusal('capabilityUnavailable', { capability: 'thread/undo/preview', detail: 'notImplemented' }),
  ]) {
    await assert.rejects(
      recordingLane(async () => {
        throw refusal;
      }).lane.invoke('previewUndo', ['pos-1'], 't1'),
      refusal
    );
    await assert.rejects(
      recordingLane(async () => {
        throw refusal;
      }).lane.invoke('undoToPoint', ['pos-1', 'tok-1', 'conversationOnly'], 't1'),
      refusal
    );
  }
});

test("resolveToolApproval answers the server request the card shows with the core's acceptance, and false for an id the core no longer asks", async () => {
  const { emit, lane, calls } = recordingLane(async (_method, params) => ({ accepted: params.approvalId === '7' }));
  const ask = (id, thread, surface) => ({
    type: 'serverRequest',
    request: {
      id,
      method: 'item/tool/requestApproval',
      params: {
        threadId: thread,
        ...(surface ? { surfaceThreadId: surface } : {}),
        turnId: 't',
        itemId: `i${id}`,
        order: 1,
        request: { name: 'shell' },
      },
    },
  });
  emit(ask(7, 'pane-1'));
  emit(ask('req-8', 'sub-1', 'pane-1'));
  assert.equal(
    await lane.resolveToolApproval('pane-1', '7', { approved: true, device: 'PC', response: 'approve' }),
    true
  );
  assert.equal(
    await lane.resolveToolApproval('pane-1', 'req-8', { approved: false, reason: 'no' }),
    false,
    'another decision got in first'
  );
  assert.deepEqual(calls, [
    {
      method: 'thread/approval/answer',
      params: { threadId: 'pane-1', approvalId: '7', result: { approved: true, response: 'approve' } },
    },
    {
      method: 'thread/approval/answer',
      params: { threadId: 'sub-1', approvalId: 'req-8', result: { approved: false, reason: 'no' } },
    },
  ]);
  // Another session's card, an unknown id and a settled one: the core asks none of them of the session named, and says so.
  assert.equal(await lane.resolveToolApproval('pane-2', '8', { approved: true }), false);
  assert.equal(await lane.resolveToolApproval('pane-1', 'nope', { approved: true }), false);
  emit({ type: 'serverRequestResolved', params: { requestId: 'req-8' } });
  assert.equal(await lane.resolveToolApproval('pane-1', 'req-8', { approved: true }), false);
  assert.deepEqual(
    calls.slice(2).map(({ params }) => [params.threadId, params.approvalId]),
    [
      ['pane-2', '8'],
      ['pane-1', 'nope'],
      ['pane-1', 'req-8'],
    ]
  );
});

// A question of a session this chat handed work to is shown in the chat as a copy the core holds; the request itself is another
// thread's, so the answer names the chat and the copy, whether or not this connection holds that request (a redial, a feed that
// does not follow the asking thread).
test("resolveToolApproval answers a handed-off question's copy in the chat that shows it", async () => {
  const { emit, lane, calls } = recordingLane(async () => ({ accepted: true }));
  const answers = [{ selected: ['Yes'] }];
  const answered = async () => {
    assert.equal(await lane.resolveToolApproval('sess_home_lead', 'itm_copy', { approved: true, answers }), true);
    assert.deepEqual(calls.at(-1)?.params, {
      threadId: 'sess_home_lead',
      approvalId: 'itm_copy',
      result: { approved: true, answers },
    });
  };
  await answered();
  emit({
    type: 'serverRequest',
    request: {
      id: 9,
      method: 'item/tool/requestUserInput',
      params: { threadId: 'task-1', turnId: 't', itemId: 'i9', order: 1, card: { id: 'itm_copy', kind: 'question' } },
    },
  });
  await answered();
});

// The core's card shows its own id (`params.card.id`, room_approval.rs `card_id`), not the request's: an answer naming the card's id
// reaches the request, which `thread/approval/answer` names by its own id.
test('resolveToolApproval finds the request by the id its card shows', async () => {
  const { emit, lane, calls } = recordingLane(async () => ({ accepted: true }));
  emit({
    type: 'serverRequest',
    request: {
      id: 12,
      method: 'item/tool/requestApproval',
      params: {
        threadId: 'bot-1',
        turnId: 't',
        itemId: 'i12',
        order: 1,
        request: { name: 'mcp__gmail__send' },
        card: { id: 'itm_abc', kind: 'outbound' },
      },
    },
  });
  assert.equal(
    await lane.resolveToolApproval('bot-1', 'itm_abc', {
      approved: true,
      response: 'edit-and-approve',
      editedArgs: { body: 'x' },
    }),
    true
  );
  assert.deepEqual(calls, [
    {
      method: 'thread/approval/answer',
      params: {
        threadId: 'bot-1',
        approvalId: '12',
        result: { approved: true, response: 'edit-and-approve', editedArgs: { body: 'x' } },
      },
    },
  ]);
});

const askWithCard = (id, thread, cardId, surface) => ({
  type: 'serverRequest',
  request: {
    id,
    method: 'item/tool/requestApproval',
    params: {
      threadId: thread,
      ...(surface ? { surfaceThreadId: surface } : {}),
      turnId: 't',
      itemId: `i${id}`,
      order: Number(id),
      request: { name: 'shell' },
      card: { id: cardId },
    },
  },
});

test('with two derived-id approvals pending on one surface, answering the second answers the second', async () => {
  const { emit, lane, calls } = recordingLane(async () => ({ accepted: true }));
  emit(askWithCard(1, 'pane-1', 'itm_a'));
  emit(askWithCard(2, 'pane-1', 'itm_b'));
  assert.equal(await lane.resolveToolApproval('pane-1', 'itm_b', { approved: true }), true);
  assert.deepEqual(calls, [
    { method: 'thread/approval/answer', params: { threadId: 'pane-1', approvalId: '2', result: { approved: true } } },
  ]);
});

// The core asks each thread its own approvals and refuses any other (approval_notification.rs `answer_approval`): `asks` is what
// it waits on, by thread and id.
const coreAsking = (asks) =>
  recordingLane(async (_method, { threadId, approvalId }) => ({ accepted: asks[approvalId] === threadId }));

test('an answer from the wrong surface is refused', async () => {
  const { emit, lane, calls } = coreAsking({ 1: 'pane-1', 2: 'pane-2' });
  emit(askWithCard(1, 'pane-1', 'itm_a'));
  emit(askWithCard(2, 'pane-2', 'itm_b'));
  assert.equal(await lane.resolveToolApproval('pane-2', 'itm_a', { approved: true }), false);
  assert.equal(await lane.resolveToolApproval('pane-1', 'itm_b', { approved: true }), false);
  assert.deepEqual(
    calls.map(({ params }) => [params.threadId, params.approvalId]),
    [
      ['pane-2', 'itm_a'],
      ['pane-1', 'itm_b'],
    ],
    'each names the session it was given in, never the one that asks'
  );
});

test('a request of a child thread is answered from its surface or from the thread that asked, and settles that request alone', async () => {
  for (const from of ['sub-1', 'pane-1']) {
    for (const decision of [
      { approved: true, response: 'done' },
      { approved: false },
      { approved: false, reason: 'expired' },
    ]) {
      const { emit, lane, calls } = coreAsking({ 3: 'sub-1', 4: 'sub-2' });
      emit(askWithCard(3, 'sub-1', 'itm_c', 'pane-1'));
      emit(askWithCard(4, 'sub-2', 'itm_d', 'pane-1'));
      assert.equal(await lane.resolveToolApproval('sub-2', 'itm_c', decision), false);
      calls.length = 0;
      assert.equal(await lane.resolveToolApproval(from, 'itm_c', decision), true);
      assert.deepEqual(calls, [
        { method: 'thread/approval/answer', params: { threadId: 'sub-1', approvalId: '3', result: decision } },
      ]);
    }
  }
});

test('the raw request id still resolves a request that carries a card id, and is refused once it settled', async () => {
  const asks = { 4: 'pane-1' };
  const { emit, lane, calls } = coreAsking(asks);
  emit(askWithCard(4, 'pane-1', 'itm_d'));
  assert.equal(await lane.resolveToolApproval('pane-1', '4', { approved: true }), true);
  assert.equal(calls[0].params.approvalId, '4');
  delete asks[4];
  emit({ type: 'serverRequestResolved', params: { requestId: 4 } });
  assert.equal(await lane.resolveToolApproval('pane-1', '4', { approved: true }), false);
  assert.equal(await lane.resolveToolApproval('pane-1', 'itm_d', { approved: true }), false);
});

test('every decision kind is delivered unchanged when the answer names the derived card id', async () => {
  const decisions = [
    { approved: true, remember: 'once' },
    { approved: true, remember: 'session' },
    { approved: true, remember: 'always' },
    { approved: false, reason: 'no' },
  ];
  for (const [index, decision] of decisions.entries()) {
    const { emit, lane, calls } = recordingLane(async () => ({ accepted: true }));
    emit(askWithCard(10 + index, 'pane-1', `itm_${index}`));
    assert.equal(await lane.resolveToolApproval('pane-1', `itm_${index}`, { ...decision, device: 'PC' }), true);
    assert.deepEqual(calls, [
      {
        method: 'thread/approval/answer',
        params: { threadId: 'pane-1', approvalId: String(10 + index), result: decision },
      },
    ]);
  }
});

// A request this connection holds is answered by the thread that asked or the chat that shows it. Any other answer names the
// session it was given in, which the core refuses unless it asks that session.
test('an approval of another session, or not asked at all, is refused', async () => {
  const { emit, lane, calls } = coreAsking({ 'req-8': 'sub-1' });
  emit({
    type: 'serverRequest',
    request: {
      id: 'req-8',
      method: 'item/tool/requestApproval',
      params: {
        threadId: 'sub-1',
        surfaceThreadId: 'pane-1',
        turnId: 't',
        itemId: 'i8',
        order: 1,
        request: { name: 'shell' },
      },
    },
  });
  assert.equal(await lane.resolveToolApproval('pane-2', 'req-8', { approved: true }), false);
  assert.equal(await lane.resolveToolApproval('sub-2', 'req-8', { approved: true }), false);
  assert.equal(await lane.resolveToolApproval('pane-1', 'req-9', { approved: true }), false);
  assert.ok(calls.every(({ params }) => params.threadId !== 'sub-1'));
  assert.equal(await lane.resolveToolApproval('sub-1', 'req-8', { approved: true }), true);
  assert.equal(calls.at(-1).params.threadId, 'sub-1');
});
