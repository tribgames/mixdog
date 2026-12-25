import assert from 'node:assert/strict';
import test from 'node:test';

import { DESKTOP_IPC } from '../../shared/contract-ipc.ts';
import { registerSeparateMainIpc, registerSeparateSelfIpc, requiredPart } from './ipc.ts';
import { createStudioStarts, sendStudioStart } from './studio-starts.ts';
import { limitedIpcMain, SEPARATE_RIGHTS } from './rights.ts';

function setup(register, starts = createStudioStarts(async () => null)) {
  const calls = [];
  const record =
    (name) =>
    (...args) =>
      calls.push([name, ...args]);
  const mainFrame = {};
  const webContents = { id: 5, mainFrame };
  let answer;
  let listen;
  register({
    window: { webContents },
    starts,
    ipcMain: { handle: (_channel, listener) => (answer = listener), on: (_channel, listener) => (listen = listener) },
    windows: {
      prepare: record('prepare'),
      begin: record('begin'),
      open: record('open'),
      end: record('end'),
      list: () => [],
      own: {
        handover: record('own.handover'),
        tell: record('own.tell'),
        end: record('own.end'),
        needs: record('own.needs'),
        become: record('own.become'),
      },
    },
  });
  const own = { sender: webContents, senderFrame: mainFrame };
  return {
    calls,
    own,
    webContents,
    ask: (event, request) => answer(event, request),
    report: (event, message) => listen(event, message),
  };
}

test('another page, and a frame inside the page, are refused', () => {
  const { calls, own, ask, report } = setup(registerSeparateMainIpc);
  for (const event of [
    { ...own, sender: {} },
    { ...own, senderFrame: {} },
  ]) {
    assert.throws(() => ask(event, { type: 'list' }), /rejected/);
    report(event, { type: 'close', key: 'settings' });
  }
  assert.deepEqual(calls, []);
  assert.deepEqual(ask(own, { type: 'list' }), []);
});

test('a separate window speaks for itself alone, the main window never as a separate one', () => {
  const separate = setup(registerSeparateSelfIpc);
  for (const request of [
    { type: 'open', id: 1, part: { kind: 'settings' } },
    { type: 'begin', id: 2, carry: { part: { kind: 'terminal', sessionId: 's1' }, grip: { x: 0, y: 0 } } },
  ])
    assert.throws(() => separate.ask(separate.own, request), /rejected/);
  separate.report(separate.own, { type: 'prepare', part: { kind: 'terminal', sessionId: 's1' } });
  separate.report(separate.own, { type: 'close', key: 'terminal:s1' });
  separate.report(separate.own, { type: 'self-end' });
  separate.report(separate.own, { type: 'self-needs', size: { width: 660, height: 1 } });
  separate.report(separate.own, { type: 'self-needs', size: null });
  separate.report(separate.own, { type: 'self-tell', message: { name: 'compose', detail: 'text', raise: 'yes' } });
  assert.deepEqual(separate.calls, [
    ['own.end', 5],
    ['own.needs', 5, { width: 660, height: 1 }],
    ['own.needs', 5, null],
    ['own.tell', 5, { name: 'compose', detail: 'text' }],
  ]);
  const main = setup(registerSeparateMainIpc);
  assert.throws(() => main.ask(main.own, { type: 'self-handover' }), /rejected/);
});

test('a window names the part it goes on with, and what it leaves of the former one', () => {
  const { report, own, calls } = setup(registerSeparateSelfIpc);
  const part = { kind: 'conversation', sessionId: 'next' };
  report(own, { type: 'self-become', part: { ...part, preload: 'x' }, left: { text: 'unsent' } });
  report(own, { type: 'self-become', part, left: null });
  assert.deepEqual(calls, [
    ['own.become', 5, part, { text: 'unsent' }],
    ['own.become', 5, part, null],
  ]);
});

test('a report of another shape is refused where it arrives, and its page goes on', (t) => {
  t.mock.method(console, 'error', () => {});
  const main = setup(registerSeparateMainIpc);
  main.report(main.own, { type: 'prepare', part: { kind: 'shell' } });
  main.report(main.own, { type: 'prepare', part: { kind: 'browser', sessionId: 's', tabIds: ['first'] } });
  main.report(main.own, { type: 'move', screen: { x: 'left' } });
  main.report(main.own, { type: 'studio-heard' });
  const separate = setup(registerSeparateSelfIpc);
  separate.report(separate.own, { type: 'self-collected', id: 'first' });
  separate.report(separate.own, { type: 'self-end' });
  assert.deepEqual([main.calls, separate.calls], [[], [['own.end', 5]]]);
});

test('a start is sent once, and another window hears its answer by its id until one has it', async () => {
  const sent = [];
  let answer;
  const starts = createStudioStarts((input) => {
    sent.push(input);
    return new Promise((resolve, reject) => (answer = { resolve, reject }));
  });
  const apart = setup(registerSeparateSelfIpc, starts);
  const main = setup(registerSeparateMainIpc, starts);
  const start = (id) => apart.ask(apart.own, { type: 'studio-start', start: id, input: { prompt: 'a boat' } });
  const asked = (id) => main.ask(main.own, { type: 'studio-answer', start: id });
  start('one');
  const heard = asked('one');
  answer.resolve({ id: 'run-1' });
  assert.deepEqual(await heard, { run: { id: 'run-1' } });
  assert.deepEqual(await asked('one'), { run: { id: 'run-1' } });
  main.report(main.own, { type: 'studio-heard', start: 'one' });
  assert.equal(asked('one'), null);
  start('two');
  answer.reject(Object.assign(new Error('Over the limit'), { code: 'MEDIA_CREDIT_LIMIT' }));
  assert.deepEqual(await asked('two'), { refused: { message: 'Over the limit', code: 'MEDIA_CREDIT_LIMIT' } });
  assert.deepEqual(sent, [{ prompt: 'a boat' }, { prompt: 'a boat' }]);
});

test('a start with a picture too large for one frame sends the picture as a blob', async () => {
  const calls = [];
  const protocol = {
    whenSynced: async () => {},
    client: () => ({ server: { limits: { maxInboundFrameBytes: 256 * 1024 } } }),
    call: async (method, params) => {
      calls.push([method, params]);
      return method === 'media/startMediaJob' ? { id: 'run-1' } : {};
    },
  };
  const references = [{ base64: 'QUJD'.repeat(100_000), mime: 'image/png' }];
  assert.deepEqual(await sendStudioStart(protocol, { prompt: 'a boat', references }), { id: 'run-1' });
  const [method, { input }] = calls.at(-1);
  assert.equal(method, 'media/startMediaJob');
  assert.equal(input.prompt, 'a boat');
  assert.match(input.references[0].base64.$blobRef, /^sha256:/);
});

test('a part is named by its own fields alone', () => {
  assert.deepEqual(requiredPart({ kind: 'settings', preload: 'x' }), { kind: 'settings' });
  assert.deepEqual(requiredPart({ kind: 'terminal', sessionId: 's', tabIds: [] }), {
    kind: 'terminal',
    sessionId: 's',
  });
  for (const bad of [
    null,
    { kind: 'terminal' },
    { kind: 'shell', sessionId: 's' },
    { kind: 'browser', sessionId: 's', tabIds: [1] },
    { kind: 'browser', sessionId: 's', tabIds: ['p1', 'first'] },
  ])
    assert.throws(() => requiredPart(bad), TypeError);
});

test('a separate window has a handler only for the channels of its part', () => {
  const handled = [];
  const scope = { handle: (channel) => handled.push(channel), on() {}, removeHandler() {}, removeListener() {} };
  const limited = limitedIpcMain(scope, SEPARATE_RIGHTS.terminal);
  for (const channel of [DESKTOP_IPC.openExternal, DESKTOP_IPC.revealFile, DESKTOP_IPC.browserVaultLogins])
    limited.handle(channel, () => {});
  assert.deepEqual(handled, [DESKTOP_IPC.openExternal, DESKTOP_IPC.revealFile]);
});

test('a browser taken out may import from another browser: every channel its dialog uses is answered', () => {
  const { channels, pushes } = SEPARATE_RIGHTS.browser;
  for (const channel of [
    DESKTOP_IPC.browserProfileImportSources,
    DESKTOP_IPC.browserProfileImportStart,
    DESKTOP_IPC.browserCookieAutoImportStatus,
  ])
    assert.ok(channels.has(channel), channel);
  assert.ok(pushes.has(DESKTOP_IPC.browserProfileImportProgress));
});

test('no window may open a file or folder dialog, or read quotas, that nothing in it asks for', () => {
  const { chooseProject, chooseFile, chooseFiles, pcQuotaInvoke, pcQuotaRead } = DESKTOP_IPC;
  for (const [kind, { channels }] of Object.entries(SEPARATE_RIGHTS))
    assert.deepEqual(
      [chooseProject, chooseFile, chooseFiles, pcQuotaInvoke, pcQuotaRead].filter((channel) => channels.has(channel)),
      kind === 'settings' ? [chooseFile] : [],
      kind
    );
});
