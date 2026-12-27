import assert from 'node:assert/strict';
import test from 'node:test';
import { createCaptureAuthorizer, listAuthorizationWindows } from './host-authorization.ts';
import { CHROME_SETUP_SESSION_ID } from '../shared/common.ts';

const capture = (extra = {}) => ({ action: 'capture', session_id: 'auth-session', mode: 'state', ...extra });

function policyStub(restricted) {
  const asserted = [];
  return {
    asserted,
    policy: {
      restricted,
      assertWindow: (command, records) => asserted.push({ command, records }),
    },
  };
}

function authorizer({ restricted = false, windows = [] } = {}) {
  const reads = [];
  const fates = [];
  const { policy, asserted } = policyStub(restricted);
  const authorize = createCaptureAuthorizer({
    policy,
    readComputerWindows: async (command) => {
      reads.push(command);
      return windows;
    },
    sessionIdFor: (command) => String(command.session_id || 'default'),
    processFate: async (process) => {
      fates.push(process);
      return { state: 'running', created: '' };
    },
  });
  return { authorize, reads, fates, asserted };
}

test('authorization settings list the current app windows by id, pid, app and title only', async () => {
  const calls = [];
  const listed = await listAuthorizationWindows(async (...args) => {
    calls.push(args);
    return [{ id: 'hwnd:0x1', pid: 7, app: 'notepad', title: 'a.txt', className: 'Edit', focused: true }];
  });
  assert.deepEqual(calls, [[{ action: 'list_windows', session_id: 'computer-settings' }, true]]);
  assert.deepEqual(listed, [{ id: 'hwnd:0x1', pid: 7, app: 'notepad', title: 'a.txt' }]);
  await assert.rejects(
    listAuthorizationWindows(async () => null),
    /^Error: computer_windows_unavailable: could not read current app windows$/
  );
});

test('an unrestricted policy and the Chrome setup session capture without a window check', async () => {
  const open = authorizer();
  await open.authorize(capture(), '');
  assert.deepEqual(open.reads, []);
  assert.deepEqual(open.asserted, []);
  const setup = authorizer({ restricted: true });
  await setup.authorize(capture({ session_id: CHROME_SETUP_SESSION_ID }), '');
  assert.deepEqual(setup.asserted, []);
});

test('a restricted policy refuses full screen and checks the window as a capture', async () => {
  const windows = [{ id: 'hwnd:0x2', pid: 9 }];
  const gated = authorizer({ restricted: true, windows });
  await assert.rejects(
    gated.authorize(capture(), ''),
    /^Error: computer_policy_denied: full-screen capture is not authorized$/
  );
  await gated.authorize(capture({ action: 'zoom', window_id: 'hwnd:0x9' }), 'hwnd:0x2');
  assert.deepEqual(gated.asserted, [
    { command: { ...capture(), action: 'capture', window_id: 'hwnd:0x2' }, records: windows },
  ]);
});
