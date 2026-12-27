import assert from 'node:assert/strict';
import test from 'node:test';
import { DESKTOP_IPC } from '../shared/contract.ts';
import { registerComputerIpc } from './ipc-computer.ts';

const ready = {
  installed: true,
  outdated: false,
  enrolledKeys: 1,
  missingKeys: [],
  owed: { keys: [], unknown: 0 },
  supported: true,
  otherUser: false,
  needsEnroll: false,
};

function ipc(operation) {
  const handlers = new Map();
  const calls = [];
  registerComputerIpc({
    handle: (channel, fn) => handlers.set(channel, fn),
    shell: { openExternal: async () => {} },
    computer: { readPermissions: async () => ({ screen: 'granted' }), requestPermissions() {} },
    invokeDesktopOperation: async (name, args) => {
      calls.push([name, args]);
      return operation(name);
    },
  });
  return { handlers, calls };
}

test('readiness and approve go through the core and reach the renderer in the old shape', async () => {
  const { handlers, calls } = ipc((name) =>
    name === 'pcAccessReadiness' ? { ...ready, needsEnroll: true } : { outcome: 'installed' }
  );
  const row = await handlers.get(DESKTOP_IPC.computerReadiness)({});
  if (process.platform === 'win32') {
    const approval = await handlers.get(DESKTOP_IPC.approvePcAccess)({});
    assert.deepEqual(row.pcAccess, { state: 'needs-enroll' });
    assert.deepEqual(approval, { outcome: 'done' });
    assert.deepEqual(calls, [
      ['pcAccessReadiness', []],
      ['pcAccessApprove', []],
    ]);
  } else {
    assert.equal(row.pcAccess, undefined);
    await assert.rejects(handlers.get(DESKTOP_IPC.approvePcAccess)({}), /PC access is not available/);
    assert.equal(calls.length, 0);
  }
});
