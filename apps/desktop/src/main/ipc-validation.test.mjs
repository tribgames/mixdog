import assert from 'node:assert/strict';
import test from 'node:test';

import {
  requiredGitBranchName,
  requiredModelSelection,
  requiredNewTaskDraft,
  requiredSubmitOptions,
  requiredTextFileEncoding,
  requiredVisualizeTabCommand,
  requiredConversationNotificationSetting,
  requiredDesktopSettingKey,
  requiredNotificationDeviceId,
  requiredNotificationPreferencesPatch,
  requiredNotificationTarget,
  requiredPromptContent,
  requiredTranscriptHistoryRequest,
  requiredTranscriptItemLimit,
} from './ipc-validation.ts';
import { requiredDesktopCapabilityReadRequests, requiredDesktopCapabilityRequest } from './ipc-capability-request.ts';

test('a shared transcript window retains at most 8,192 rows; deeper history is read by position', () => {
  assert.equal(requiredTranscriptItemLimit(null), undefined);
  for (const limit of [1, 512, 8_192]) assert.equal(requiredTranscriptItemLimit(limit), limit);
  for (const limit of [8_193, 20_064, 10_000_000]) assert.equal(requiredTranscriptItemLimit(limit), 8_192);
  for (const bad of [0, -1, 1.5, Number.MAX_SAFE_INTEGER + 1, '64', Number.POSITIVE_INFINITY]) {
    assert.throws(() => requiredTranscriptItemLimit(bad), TypeError, String(bad));
  }
});

test('a historical-position read names one row and returns at most 512 rows, at any depth', () => {
  assert.deepEqual(requiredTranscriptHistoryRequest({ before: 'hist_s_0_0', limit: 512, byteBudget: 1_000 }), {
    before: 'hist_s_0_0',
    limit: 512,
    byteBudget: 1_000,
  });
  assert.deepEqual(requiredTranscriptHistoryRequest({ after: 'arch1_9', limit: 1 }), { after: 'arch1_9', limit: 1 });
  for (const bad of [
    null,
    { limit: 5 },
    { before: 'a', after: 'b', limit: 5 },
    { before: 'a', limit: 513 },
    { before: 'a', limit: 0 },
    { before: '', limit: 5 },
    { before: 7, limit: 5 },
    { before: 'x'.repeat(513), limit: 5 },
    { before: 'a', limit: 5, byteBudget: -1 },
  ]) {
    assert.throws(() => requiredTranscriptHistoryRequest(bad), TypeError, JSON.stringify(bad));
  }
});

test('a notification preferences patch keeps only known fields with valid values', () => {
  const patch = {
    scope: 'bots',
    events: { error: true },
    automaticRuns: false,
    quietHours: { enabled: true, start: '23:30', end: '07:00', days: 'weekdays', allowWaiting: true },
    holdWhileDesktopActive: true,
    taskbarFlash: false,
  };
  assert.deepEqual(requiredNotificationPreferencesPatch(patch), patch);
  assert.deepEqual(requiredNotificationPreferencesPatch({}), {});
  for (const bad of [
    null,
    [],
    { scope: 'some' },
    { events: { mentions: true } },
    { events: { error: 'yes' } },
    { quietHours: { start: '24:00' } },
    { quietHours: { end: '7:00' } },
    { quietHours: { days: 'sundays' } },
    { quietHours: { snooze: true } },
    { automaticRuns: 1 },
    { volume: 3 },
  ]) {
    assert.throws(() => requiredNotificationPreferencesPatch(bad), TypeError, JSON.stringify(bad));
  }
});

test('a conversation override names a session, bot or room and a mute end in epoch ms or none', () => {
  assert.deepEqual(requiredNotificationTarget({ kind: 'room', id: 'r1' }), { kind: 'room', id: 'r1' });
  for (const bad of [{ kind: 'bot', id: 'x' }, { kind: 'agent', id: '' }, { kind: 'agent', id: 'a/b' }, null]) {
    assert.throws(() => requiredNotificationTarget(bad), TypeError);
  }
  assert.deepEqual(requiredConversationNotificationSetting({ mode: 'always' }), { mode: 'always' });
  assert.deepEqual(requiredConversationNotificationSetting({ mode: 'inherit' }), { mode: 'inherit' });
  assert.deepEqual(requiredConversationNotificationSetting({ mode: 'muted', until: null }), {
    mode: 'muted',
    until: null,
  });
  assert.deepEqual(requiredConversationNotificationSetting({ mode: 'muted', until: 1_800_000_000_000 }), {
    mode: 'muted',
    until: 1_800_000_000_000,
  });
  for (const bad of [
    { mode: 'muted' },
    { mode: 'muted', until: -1 },
    { mode: 'muted', until: 1.5 },
    { mode: 'always', until: null },
    { mode: 'loud' },
  ]) {
    assert.throws(() => requiredConversationNotificationSetting(bad), TypeError, JSON.stringify(bad));
  }
  assert.equal(requiredNotificationDeviceId('pc'), 'pc');
  assert.throws(() => requiredNotificationDeviceId(''), TypeError);
});

test('the removed turnNotifications desktop setting is refused', () => {
  assert.throws(() => requiredDesktopSettingKey('turnNotifications'), /setting key/);
});

test('immediate resume validates its addressed session and turn at the desktop boundary', () => {
  const request = { capability: 'retryFailedTurn', sessionId: 'sess_retry', args: ['sess_retry', 'turn:u1'] };
  assert.deepEqual(requiredDesktopCapabilityRequest(request), request);
  assert.throws(() => requiredDesktopCapabilityRequest({ ...request, args: [] }), TypeError);
  assert.throws(() => requiredDesktopCapabilityRequest({ ...request, args: ['sess_retry', ''] }), TypeError);
  assert.throws(() => requiredDesktopCapabilityRequest({ ...request, sessionId: 'sess_other' }), TypeError);
  assert.throws(
    () => requiredDesktopCapabilityRequest({ capability: 'retryFailedTurn', args: request.args }),
    TypeError
  );
});

test('composer predictions address a session and a completed turn without accepting a prompt payload', () => {
  const predict = {
    capability: 'predictNextMessage',
    sessionId: 'sess_predict',
    args: ['turn:u1', 'prediction_1'],
  };
  assert.deepEqual(requiredDesktopCapabilityRequest(predict), predict);
  const localized = { ...predict, args: [...predict.args, 'ko'] };
  assert.deepEqual(requiredDesktopCapabilityRequest(localized), localized);
  const cancel = {
    capability: 'cancelNextMessagePrediction',
    sessionId: 'sess_predict',
    args: ['prediction_1'],
  };
  assert.deepEqual(requiredDesktopCapabilityRequest(cancel), cancel);
  for (const request of [predict, cancel]) {
    const { sessionId, ...unaddressed } = request;
    assert.throws(() => requiredDesktopCapabilityRequest(unaddressed), TypeError);
    assert.throws(() => requiredDesktopCapabilityRequest({ ...request, sessionId: '' }), TypeError);
    assert.throws(() => requiredDesktopCapabilityRequest({ ...request, args: [] }), TypeError);
  }
  for (const args of [
    ['turn:u1'],
    ['', 'prediction_1'],
    ['turn:u1', ''],
    ['turn:u1', 'prediction_1', 7],
    ['turn:u1', 'prediction_1', 'ko', 'client-supplied conversation'],
  ]) {
    assert.throws(() => requiredDesktopCapabilityRequest({ ...predict, args }), TypeError);
  }
  assert.throws(() => requiredDesktopCapabilityRequest({ ...cancel, args: ['prediction_1', 'other'] }), TypeError);
});

test('a custom provider key save needs the exact custom provider id and a bounded key', () => {
  const id = 'custom-0d6f3d4e-8c55-4a43-9b3e-6a8f6c3f1b10';
  const request = { capability: 'saveCustomProviderKey', args: [id, 'sk-live-0123'] };
  assert.deepEqual(requiredDesktopCapabilityRequest(request), request);
  for (const bad of [
    'openai',
    '',
    'custom-',
    'custom-nope',
    id.toUpperCase(),
    `${id}x`,
    ` ${id}`,
    `${id}\n`,
    id.replace('custom-', 'custom_'),
    'custom-0d6f3d4e-8c55-4a43-9b3e-6a8f6c3f1b1',
    5,
    null,
    { id },
  ]) {
    assert.throws(
      () => requiredDesktopCapabilityRequest({ ...request, args: [bad, 'sk-live-0123'] }),
      /custom provider id is invalid/,
      JSON.stringify(bad)
    );
  }
  assert.throws(() => requiredDesktopCapabilityRequest({ ...request, args: [id] }), TypeError);
  assert.throws(() => requiredDesktopCapabilityRequest({ ...request, args: [id, ''] }), TypeError);
  assert.throws(() => requiredDesktopCapabilityRequest({ ...request, args: [id, 'k'.repeat(70_000)] }), TypeError);
});

test('an editor save without an encoding change passes the IPC and remote boundaries', () => {
  // IPC keeps `undefined`; the remote lane is JSON and sends `null`.
  assert.equal(requiredTextFileEncoding(undefined), undefined);
  assert.equal(requiredTextFileEncoding(null), undefined);
  for (const encoding of ['utf8', 'utf8bom', 'utf16le', 'utf16be']) {
    assert.equal(requiredTextFileEncoding(encoding), encoding);
  }
  for (const encoding of ['', 'latin1', 0, {}]) {
    assert.throws(() => requiredTextFileEncoding(encoding), TypeError);
  }
});

test('a model route selection carries the per-route effortAuto boolean like fast', () => {
  const base = { provider: 'openai', model: 'gpt-test', effort: 'high', fast: true };
  assert.deepEqual(requiredModelSelection({ ...base, effortAuto: false }), { ...base, effortAuto: false });
  assert.deepEqual(requiredModelSelection({ ...base, effortAuto: true }), { ...base, effortAuto: true });
  assert.deepEqual(requiredModelSelection({ ...base, autoEffort: false }), { ...base, autoEffort: false });
  assert.deepEqual(requiredModelSelection(base), base);
  assert.throws(() => requiredModelSelection({ ...base, effortAuto: 'off' }), /effortAuto must be a boolean/);
  assert.throws(() => requiredModelSelection({ ...base, autoEffort: 'off' }), /autoEffort must be a boolean/);
});

test('a selection carries the Lead fallback chain: leaf selections only', () => {
  const base = { provider: 'openai', model: 'gpt-test', effort: 'high' };
  const chain = { ...base, fallbacks: [{ provider: 'anthropic', model: 'claude-test' }] };
  assert.deepEqual(requiredModelSelection(chain), chain);
  assert.deepEqual(requiredModelSelection({ ...base, fallbacks: [] }), { ...base, fallbacks: [] });
  assert.throws(() => requiredModelSelection({ ...base, fallbacks: 'x' }), /fallbacks must be an array/);
  assert.throws(
    () => requiredModelSelection({ ...base, fallbacks: [{ provider: 'a', model: 'b', fallbacks: [] }] }),
    /leaf selections/
  );
});

test('saveStarterGuideState passes only a well-formed guide state', () => {
  const save = (state) => requiredDesktopCapabilityRequest({ capability: 'saveStarterGuideState', args: [state] });
  assert.deepEqual(save({ closed: true, welcomed: true, visited: ['provider', 'remote'] }).args, [
    { closed: true, welcomed: true, visited: ['provider', 'remote'] },
  ]);
  for (const bad of [
    'junk',
    null,
    [],
    {},
    { closed: 1, welcomed: true, visited: [] },
    { closed: false, welcomed: false },
    { closed: false, welcomed: false, visited: ['nope'] },
    { closed: false, welcomed: false, visited: [7] },
    { closed: false, welcomed: false, visited: [], extra: true },
  ]) {
    assert.throws(() => save(bad), TypeError, JSON.stringify(bad));
  }
  assert.throws(() => requiredDesktopCapabilityRequest({ capability: 'saveStarterGuideState', args: [] }), TypeError);
});

test('the turn review bar reaches its diff with only a boolean refresh option', () => {
  for (const args of [
    [],
    [{}],
    [{ refresh: true }],
    [{ refresh: false, known: 'a'.repeat(32) }],
    [{ refresh: true, summary: true }],
    [{ refresh: true, summary: true, poll: 'background' }],
  ]) {
    assert.doesNotThrow(() => requiredDesktopCapabilityRequest({ capability: 'getTurnReviewDiff', args }));
  }
  for (const args of [
    [{ refresh: 'yes' }],
    [{ cwd: 'C:/' }],
    [{ known: 'not-a-tag' }],
    [{ summary: 'yes' }],
    [{ poll: 'foreground' }],
    [{ poll: true }],
    [null],
    [[]],
    [{ refresh: true }, {}],
  ]) {
    assert.throws(() => requiredDesktopCapabilityRequest({ capability: 'getTurnReviewDiff', args }), TypeError);
  }
});

test('the request log takes a bounded page, a known status, bounded model and cursor, and period fields', () => {
  const read = (args) => requiredDesktopCapabilityRequest({ capability: 'getUsageRequests', args });
  for (const args of [
    [],
    [{}],
    [{ view: 'hour', limit: 50 }],
    [{ view: 'custom', startDay: '2026-10-01', endDay: '2026-10-31', startTime: '09:00', endTime: '18:00:30' }],
    [{ view: 'week', anchor: '2026-10-31', status: 'failed', model: 'gpt-5.6', cursor: '1789:01ab', limit: 200 }],
    [{ limit: 1 }],
  ]) {
    assert.doesNotThrow(() => read(args), JSON.stringify(args));
  }
  for (const args of [
    [null],
    ['hour'],
    [{ limit: -1 }],
    [{ limit: 0 }],
    [{ limit: 1.5 }],
    [{ limit: 1_000_000 }],
    [{ limit: '50' }],
    [{ cursor: { ts: 1 } }],
    [{ cursor: 'x'.repeat(201) }],
    [{ status: 'abandoned' }],
    [{ status: 1 }],
    [{ model: 'm'.repeat(10_000) }],
    [{ model: 5 }],
    [{ view: 'decade' }],
    [{ anchor: '31/10/2026' }],
    [{ startDay: 20261001 }],
    [{ startTime: '9am' }],
    [{ sessionIds: [] }],
  ]) {
    assert.throws(() => read(args), TypeError, JSON.stringify(args));
  }
});

test('the request log pages twice with the first page time pinned as asOf, and refuses a malformed asOf', () => {
  const read = (args) => requiredDesktopCapabilityRequest({ capability: 'getUsageRequests', args });
  const first = { view: 'hour', status: 'failed', limit: 50 };
  const generatedAt = Date.now() - 1000;
  assert.doesNotThrow(() => read([first]));
  assert.doesNotThrow(() => read([{ ...first, cursor: '1789:01ab', asOf: generatedAt }]));
  assert.doesNotThrow(() => read([{ ...first, cursor: '1788:02cd', asOf: generatedAt }]));
  // A remote runtime's clock may run ahead of this one: the runtime checks the future.
  assert.doesNotThrow(() => read([{ ...first, cursor: '1789:01ab', asOf: Date.now() + 60_000 }]));
  for (const asOf of [0, -1, Number.NaN, Number.POSITIVE_INFINITY, '1789', null]) {
    assert.throws(() => read([{ ...first, cursor: '1789:01ab', asOf }]), TypeError, String(asOf));
  }
});

test('session usage takes only a bounded list of session ids and the agents flag', () => {
  const read = (args) => requiredDesktopCapabilityRequest({ capability: 'getSessionUsage', args, sessionId: 'lead-1' });
  for (const args of [
    [],
    [{}],
    [{ sessionIds: [] }],
    [{ sessionIds: ['sess_a', 'agent-b'] }],
    [{ agents: true }],
    [{ sessionIds: ['sess_a'], agents: false }],
  ]) {
    assert.doesNotThrow(() => read(args), JSON.stringify(args));
  }
  for (const args of [
    [null],
    [{ agents: 'yes' }],
    [{ agents: 1 }],
    [{ sessionIds: 'sess_a' }],
    [{ sessionIds: ['bad id'] }],
    [{ sessionIds: Array.from({ length: 65 }, (_, i) => `s${i}`) }],
    [{ sessionIds: [], days: 1 }],
    [{}, {}],
  ]) {
    assert.throws(() => read(args), TypeError, JSON.stringify(args));
  }
});

test('Local Provider and Code Tidy lifecycle requests pass the desktop IPC boundary', () => {
  assert.deepEqual(
    requiredDesktopCapabilityRequest({
      capability: 'installBuiltinFeature',
      args: ['localProvider'],
    }),
    {
      capability: 'installBuiltinFeature',
      args: ['localProvider'],
    }
  );
  assert.deepEqual(
    requiredDesktopCapabilityRequest({
      capability: 'setBuiltinToolEnabled',
      args: ['localProvider', false],
    }),
    {
      capability: 'setBuiltinToolEnabled',
      args: ['localProvider', false],
    }
  );
  assert.deepEqual(
    requiredDesktopCapabilityRequest({
      capability: 'installBuiltinFeature',
      args: ['tidy'],
    }),
    {
      capability: 'installBuiltinFeature',
      args: ['tidy'],
    }
  );
  assert.deepEqual(
    requiredDesktopCapabilityRequest({
      capability: 'installBuiltinFeature',
      args: ['tidy', { engines: ['ruff'] }],
    }).args,
    ['tidy', { engines: ['ruff'] }]
  );
  for (const args of [
    ['tidy', {}],
    ['tidy', { engines: [] }],
    ['tidy', { engines: ['../x'] }],
    ['office', { engines: ['ruff'] }],
  ]) {
    assert.throws(
      () => requiredDesktopCapabilityRequest({ capability: 'installBuiltinFeature', args }),
      /engines:\[ids\] for tidy/
    );
  }
  assert.deepEqual(
    requiredDesktopCapabilityRequest({
      capability: 'setBuiltinToolEnabled',
      args: ['tidy', false],
    }),
    {
      capability: 'setBuiltinToolEnabled',
      args: ['tidy', false],
    }
  );
});

test('Code Tidy status reads travel the read lane with no arguments', () => {
  for (const capability of ['getTidyEngineStatus', 'getTidyInstallStatus']) {
    assert.deepEqual(requiredDesktopCapabilityRequest({ capability }), { capability, args: [] });
    assert.deepEqual(requiredDesktopCapabilityReadRequests([{ capability, args: [] }]), [{ capability, args: [] }]);
    assert.throws(
      () => requiredDesktopCapabilityRequest({ capability, args: ['tidy'] }),
      /invalid number of arguments/
    );
  }
});

test('desktop IPC still rejects unknown built-in lifecycle names', () => {
  assert.throws(
    () =>
      requiredDesktopCapabilityRequest({
        capability: 'installBuiltinFeature',
        args: ['thirdPartyRuntime'],
      }),
    /git, memory, office, localProvider, tidy, autoEffort, or acpAgents/
  );
  assert.throws(
    () =>
      requiredDesktopCapabilityRequest({
        capability: 'setBuiltinToolEnabled',
        args: ['thirdPartyRuntime', true],
      }),
    /git, office, localProvider, tidy, autoEffort, visualize, media, or acpAgents/
  );
});

test('ACP agents toggle and install through the desktop IPC boundary, the install with no options', () => {
  for (const request of [
    { capability: 'setBuiltinToolEnabled', args: ['acpAgents', true] },
    { capability: 'installBuiltinFeature', args: ['acpAgents'] },
  ]) {
    assert.deepEqual(requiredDesktopCapabilityRequest(request), request);
  }
  // The feature's one install covers every agent: no agent of it installs alone.
  for (const options of [{ engines: ['x'] }, { agent: 'antigravity-cli' }]) {
    assert.throws(
      () => requiredDesktopCapabilityRequest({ capability: 'installBuiltinFeature', args: ['acpAgents', options] }),
      /engines:\[ids\] for tidy/,
      JSON.stringify(options)
    );
  }
});

test('Media generation toggles but never installs, and its generator pin is a one-argument write', () => {
  assert.deepEqual(requiredDesktopCapabilityRequest({ capability: 'setBuiltinToolEnabled', args: ['media', false] }), {
    capability: 'setBuiltinToolEnabled',
    args: ['media', false],
  });
  assert.throws(
    () => requiredDesktopCapabilityRequest({ capability: 'installBuiltinFeature', args: ['media'] }),
    /installBuiltinFeature requires/
  );
  assert.doesNotThrow(() =>
    requiredDesktopCapabilityRequest({ capability: 'setMediaPin', args: [{ kind: 'image', lane: '' }] })
  );
});

test('Model management saves one provider’s visibility and favorites as a checked list', () => {
  const request = (args) => requiredDesktopCapabilityRequest({ capability: 'setModelPreferences', args });
  assert.doesNotThrow(() => request(['openai', [{ model: 'gpt-5.5', hidden: true, favorite: false }]]));
  assert.doesNotThrow(() => request(['openai', []]));
  assert.throws(() => request(['openai']), /invalid number of arguments/);
  assert.throws(() => request(['', []]), /provider id/);
  assert.throws(() => request(['openai', [{ model: 'm', extra: 1 }]]), /unsupported field/);
  assert.throws(() => request(['openai', [{ model: 'm', hidden: 'yes' }]]), /hidden is invalid/);
  assert.throws(() => request(['openai', [{ model: '__proto__' }]]), /invalid/);
});

test('Visualize is a toggle-only built-in: it toggles but never installs', () => {
  assert.deepEqual(
    requiredDesktopCapabilityRequest({ capability: 'setBuiltinToolEnabled', args: ['visualize', false] }),
    { capability: 'setBuiltinToolEnabled', args: ['visualize', false] }
  );
  assert.throws(
    () => requiredDesktopCapabilityRequest({ capability: 'installBuiltinFeature', args: ['visualize'] }),
    /installBuiltinFeature requires/
  );
});

test('visualize tab commands name a session, a tab, and activate or close', () => {
  assert.deepEqual(requiredVisualizeTabCommand({ sessionId: 'sess-1', tabId: 'v2', action: 'close' }), {
    sessionId: 'sess-1',
    tabId: 'v2',
    action: 'close',
  });
  assert.throws(() => requiredVisualizeTabCommand({ sessionId: 'sess-1', tabId: 'v2', action: 'open' }), TypeError);
  assert.throws(() => requiredVisualizeTabCommand({ sessionId: 'sess-1', tabId: '', action: 'close' }), TypeError);
  assert.throws(() => requiredVisualizeTabCommand(null), TypeError);
});

test('visualize version commands carry a kept version number (null = live) and compare', () => {
  const base = { sessionId: 'sess-1', tabId: 'v2' };
  assert.deepEqual(requiredVisualizeTabCommand({ ...base, action: 'version', version: 3, compare: true, extra: 1 }), {
    ...base,
    action: 'version',
    version: 3,
    compare: true,
  });
  assert.deepEqual(requiredVisualizeTabCommand({ ...base, action: 'version', version: null }), {
    ...base,
    action: 'version',
    version: null,
  });
  assert.deepEqual(requiredVisualizeTabCommand({ ...base, action: 'restore', version: 1 }), {
    ...base,
    action: 'restore',
    version: 1,
  });
  for (const version of [0, 1.5, '2', undefined]) {
    assert.throws(() => requiredVisualizeTabCommand({ ...base, action: 'version', version }), TypeError);
  }
  assert.throws(() => requiredVisualizeTabCommand({ ...base, action: 'restore', version: null }), TypeError);
  // A chat card reopens a closed tab's file targets (never URLs, no cwd).
  assert.deepEqual(
    requiredVisualizeTabCommand({
      ...base,
      action: 'reopen',
      targets: ['a.html', 'b.png'],
      label: 'Pair',
      cwd: '/etc',
    }),
    { ...base, action: 'reopen', targets: ['a.html', 'b.png'], label: 'Pair' }
  );
  for (const targets of [[], ['a', 'b', 'c', 'd'], ['http://x/'], [''], 'a.html', [3]]) {
    assert.throws(() => requiredVisualizeTabCommand({ ...base, action: 'reopen', targets }), TypeError);
  }
  // A restore carries the page assets its confirm listed.
  assert.deepEqual(
    requiredVisualizeTabCommand({ ...base, action: 'restore', version: 1, assets: ['site/style.css'] }),
    {
      ...base,
      action: 'restore',
      version: 1,
      assets: ['site/style.css'],
    }
  );
  for (const assets of ['site/style.css', [''], [3], new Array(65).fill('a.css')]) {
    assert.throws(() => requiredVisualizeTabCommand({ ...base, action: 'restore', version: 1, assets }), TypeError);
  }
  assert.throws(
    () => requiredVisualizeTabCommand({ ...base, action: 'version', version: 2, compare: 'yes' }),
    TypeError
  );
  assert.deepEqual(requiredVisualizeTabCommand({ ...base, action: 'network', allow: true, extra: 1 }), {
    sessionId: 'sess-1',
    tabId: 'v2',
    action: 'network',
    allow: true,
  });
  for (const allow of [undefined, 'yes', 1, null]) {
    assert.throws(() => requiredVisualizeTabCommand({ ...base, action: 'network', allow }), TypeError);
  }
});

test('visualize history and export commands validate their payloads', () => {
  assert.deepEqual(requiredVisualizeTabCommand({ sessionId: 'sess-1', action: 'history', entry: 'abc123' }), {
    sessionId: 'sess-1',
    tabId: '',
    action: 'history',
    entry: 'abc123',
  });
  assert.throws(() => requiredVisualizeTabCommand({ sessionId: 'sess-1', action: 'history', entry: '' }), TypeError);
  const base = { sessionId: 'sess-1', tabId: 'v2', action: 'export' };
  assert.deepEqual(requiredVisualizeTabCommand({ ...base, format: 'png', pane: 1 }), {
    ...base,
    format: 'png',
    pane: 1,
  });
  assert.deepEqual(requiredVisualizeTabCommand({ ...base, format: 'project' }), { ...base, format: 'project' });
  for (const format of [undefined, 'gif', 'PNG']) {
    assert.throws(() => requiredVisualizeTabCommand({ ...base, format }), TypeError);
  }
  for (const pane of [-1, 1.5, 99, '1']) {
    assert.throws(() => requiredVisualizeTabCommand({ ...base, format: 'pdf', pane }), TypeError);
  }
});

test('developer settings travel the read lane and option writes require an id and boolean', () => {
  assert.deepEqual(requiredDesktopCapabilityReadRequests([{ capability: 'getDeveloperSettings' }]), [
    { capability: 'getDeveloperSettings', args: [] },
  ]);
  assert.throws(
    () => requiredDesktopCapabilityRequest({ capability: 'getDeveloperSettings', args: ['x'] }),
    /invalid number of arguments/
  );
  assert.deepEqual(
    requiredDesktopCapabilityRequest({ capability: 'setDeveloperOption', args: ['devProviders', true] }),
    {
      capability: 'setDeveloperOption',
      args: ['devProviders', true],
    }
  );
  assert.throws(
    () => requiredDesktopCapabilityRequest({ capability: 'setDeveloperOption', args: ['devProviders', 'on'] }),
    /requires a boolean value/
  );
  assert.throws(
    () => requiredDesktopCapabilityRequest({ capability: 'setDeveloperOption', args: ['  ', false] }),
    /developer option id is invalid/
  );
  assert.throws(
    () => requiredDesktopCapabilityRequest({ capability: 'setDeveloperOption', args: [7, false] }),
    /developer option id must be a string/
  );
  assert.throws(
    () => requiredDesktopCapabilityRequest({ capability: 'setDeveloperOption', args: ['devProviders'] }),
    /invalid number of arguments/
  );
});

test('orchestration modes cross the read/configure and new-task IPC boundaries', () => {
  assert.deepEqual(requiredDesktopCapabilityReadRequests([{ capability: 'getOrchestrationMode' }]), [
    { capability: 'getOrchestrationMode', args: [] },
  ]);
  for (const orchestrationMode of ['none', 'focused', 'balanced', 'swarm']) {
    assert.deepEqual(
      requiredDesktopCapabilityRequest({ capability: 'setOrchestrationMode', args: [orchestrationMode] }),
      { capability: 'setOrchestrationMode', args: [orchestrationMode] }
    );
    assert.deepEqual(requiredNewTaskDraft({ workflowId: 'default', orchestrationMode }), {
      workflowId: 'default',
      orchestrationMode,
    });
  }
  assert.throws(() => requiredNewTaskDraft({ orchestrationMode: 'invalid' }), /orchestrationMode is invalid/);
});

test('git branch validation trims surrounding whitespace without weakening rejection rules', () => {
  assert.equal(requiredGitBranchName('\t feature/topic \n'), 'feature/topic');
  assert.equal(requiredGitBranchName(` ${'x'.repeat(512)} `), 'x'.repeat(512));
  assert.throws(() => requiredGitBranchName(null), { name: 'TypeError', message: 'git branch must be a string.' });
  for (const value of [' \t\n', 'x'.repeat(513), ' -main ', 'fea\0ture', 'fea\nture', 'fea\rture']) {
    assert.throws(() => requiredGitBranchName(value), { name: 'TypeError', message: 'git branch is invalid.' });
  }
});

test('save-as sources accept only http(s) and data URLs', async () => {
  const { requiredSaveSource, requiredAttachmentFile, sanitizedFileName } = await import('./ipc-validation.ts');
  assert.equal(requiredSaveSource('https://example.com/a.txt').kind, 'http');
  assert.equal(requiredSaveSource('data:text/plain;base64,aGk=').bytes.toString(), 'hi');
  assert.equal(requiredSaveSource('data:text/plain,h%20i').bytes.toString(), 'h i');
  for (const bad of ['file:///etc/passwd', 'javascript:alert(1)', 'ftp://x/y', '', 'nope', 5]) {
    assert.throws(() => requiredSaveSource(bad), TypeError);
  }
  assert.equal(sanitizedFileName('a/b\\c:d.txt'), 'a-b-c-d.txt');
  assert.equal(sanitizedFileName(''), 'download');
  const pdf = requiredAttachmentFile('data:application/pdf;base64,aGk=', 'My Report.PDF');
  assert.equal(pdf.extension, 'pdf');
  assert.equal(pdf.baseName, 'My-Report');
  assert.equal(requiredAttachmentFile('data:application/pdf;base64,aGk=', 'noext').extension, 'pdf');
  // Text-kind attachments off the allowlist open as .txt.
  assert.equal(requiredAttachmentFile('data:text/html;base64,aGk=', 'x.html').extension, 'txt');
  assert.equal(requiredAttachmentFile('data:text/plain;base64,aGk=', 'run.bat').extension, 'txt');
  assert.equal(requiredAttachmentFile('data:text/x-python;base64,aGk=', 'a.py').extension, 'txt');
  assert.equal(requiredAttachmentFile('data:text/plain;base64,aGk=', 'notes.md').extension, 'md');
  assert.equal(
    requiredAttachmentFile(
      'data:application/vnd.openxmlformats-officedocument.wordprocessingml.document;base64,aGk=',
      'a.docx'
    ).extension,
    'docx'
  );
  // Anything else off the allowlist is rejected.
  for (const [mime, file] of [
    ['application/octet-stream', 'x.cpl'],
    ['application/octet-stream', 'x.msc'],
    ['application/java-archive', 'x.jar'],
    ['application/octet-stream', 'x.py'],
    ['application/x-msdownload', 'x.exe'],
    ['application/octet-stream', 'noext'],
  ]) {
    assert.throws(() => requiredAttachmentFile(`data:${mime};base64,aGk=`, file), TypeError, `${mime} ${file}`);
  }
  assert.throws(() => requiredAttachmentFile('http://x/', 'a.txt'), TypeError);
});

test('submit options accept the renderer retryFailedTurn field at the IPC boundary', () => {
  // Conversation.tsx resubmits failed turns (and model-switch continuation)
  // with `retryFailedTurn: true`; the allowlist must pass it through.
  assert.doesNotThrow(() => requiredSubmitOptions({ retryFailedTurn: true }));
  assert.doesNotThrow(() => requiredSubmitOptions({ retryFailedTurn: false }));
  assert.deepEqual(requiredSubmitOptions({ id: 'abc', retryFailedTurn: true }), {
    id: 'abc',
    retryFailedTurn: true,
  });
  assert.throws(() => requiredSubmitOptions({ retryFailedTurn: 'yes' }), /submit retryFailedTurn is invalid/);
  assert.throws(() => requiredSubmitOptions({ retryFailedTurn: 1 }), /submit retryFailedTurn is invalid/);
  // Unknown fields are still rejected.
  assert.throws(() => requiredSubmitOptions({ retryFailedTurns: true }), TypeError);
  assert.throws(() => requiredSubmitOptions({ device: 'studio' }), TypeError);
});

test('a model route selection carries contextTokens only as a positive integer', () => {
  const base = { provider: 'openai', model: 'gpt-test', contextPercent: 70 };
  assert.deepEqual(requiredModelSelection({ ...base, contextTokens: 640000 }), { ...base, contextTokens: 640000 });
  for (const bad of [0, -1, 1.5, '640000', Number.NaN]) {
    assert.throws(
      () => requiredModelSelection({ ...base, contextTokens: bad }),
      /contextTokens must be a positive integer/
    );
  }
});

test('prompt content validates image and file parts and keeps their canonical form', () => {
  assert.deepEqual(
    requiredPromptContent([
      { type: 'text', text: 'hi' },
      { type: 'image', data: 'QUJD', mimeType: 'IMAGE/PNG' },
      { type: 'file', data: 'QUJD', mimeType: 'application/pdf', filename: 'a.pdf' },
    ]),
    [
      { type: 'text', text: 'hi' },
      { type: 'image', data: 'QUJD', mimeType: 'image/png' },
      { type: 'file', data: 'QUJD', mimeType: 'application/pdf', filename: 'a.pdf' },
    ]
  );
  assert.throws(
    () => requiredPromptContent([{ type: 'image', data: 'QUJD', mimeType: 'image/bmp' }]),
    /image type is unsupported/
  );
  assert.throws(
    () => requiredPromptContent([{ type: 'image', data: 'not base64!', mimeType: 'image/png' }]),
    /image data is invalid/
  );
  assert.throws(
    () => requiredPromptContent([{ type: 'file', data: 'QUJD', mimeType: 'x/unknown' }]),
    /file type is unsupported/
  );
  assert.throws(
    () => requiredPromptContent([{ type: 'file', data: '', mimeType: 'application/pdf' }]),
    /file data is invalid/
  );
});

test('Vertex AI provider settings are checked at the capability boundary', () => {
  const save = (args) => requiredDesktopCapabilityRequest({ capability: 'saveProviderApiKey', args });
  assert.deepEqual(save(['vertex-ai', '', { authMode: 'adc' }]).args, ['vertex-ai', '', { authMode: 'adc' }]);
  assert.throws(() => save(['vertex-ai', 'key', { authMode: 'adc' }]), /takes no key/);
  assert.throws(() => save(['vertex-ai', 'key', { authMode: 'oauth' }]), /authentication mode is invalid/);
  assert.throws(() => save(['vertex-ai', 'key', { location: 'US East' }]), /location is invalid/);
  assert.throws(() => save(['vertex-ai', 'key', { projectId: 'a b' }]), /project ID is invalid/);
  assert.throws(() => save(['openai', 'key', {}]), /only supported for Vertex AI/);
});
