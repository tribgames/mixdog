import assert from 'node:assert/strict';
import { AsyncLocalStorage } from 'node:async_hooks';
import { registerHooks } from 'node:module';
import test from 'node:test';

registerHooks({
  resolve(specifier, context, next) {
    return specifier === 'electron'
      ? {
          url:
            'data:text/javascript,' +
            encodeURIComponent('export const BrowserWindow = { getAllWindows: () => [] }; export const screen = {};'),
          shortCircuit: true,
        }
      : next(specifier, context);
  },
});
const { createWindowArrivals } = await import('./window-arrivals.ts');
const { createSessionLifecycle } = await import('./session-lifecycle.ts');
const { createExecutionState } = await import('./execution-state.ts');
const { createComputerExecutionPolicy } = await import('./execution-policy.ts');
const { settleInputRun } = await import('./input-run-settle.ts');
const { ComputerUseCoordinator } = await import('../session/coordinator.ts');

function record(id, title, overrides = {}) {
  return {
    id,
    title,
    className: 'Chrome_WidgetWin_1',
    app: 'chrome',
    pid: 7,
    ownerId: '',
    focused: false,
    minimized: false,
    maximized: false,
    x: 0,
    y: 0,
    width: 800,
    height: 600,
    ...overrides,
  };
}

const CONSOLE = record('hwnd:0x10', 'Search Console - Chrome', { focused: true });
const POPUP = record('hwnd:0x20', 'Authorize app / X - Chrome', { width: 500, height: 640 });
const OTHER = record('hwnd:0x30', 'Notes', { app: 'notepad', pid: 9 });

/** A desktop whose snapshot read, like the native one, carries no app names.
 *  `failNext` makes the next arrivals reads fail; `hang` leaves them unanswered. */
function desktop(initial) {
  const windows = [...initial];
  const readComputerWindows = async (_command, includeApp = false) =>
    windows.map((window) => (includeApp ? { ...window } : { ...window, app: '' }));
  const screen = {
    windows,
    failNext: 0,
    hang: false,
    readComputerWindows,
    peekComputerWindows: (command, includeApp) => {
      if (screen.hang) return new Promise(() => {});
      if (screen.failNext > 0) {
        screen.failNext--;
        return Promise.resolve(null);
      }
      return readComputerWindows(command, includeApp);
    },
  };
  return screen;
}

function lifecycleFixture(t, screen, runCommand, policy = createComputerExecutionPolicy()) {
  const coordinator = new ComputerUseCoordinator();
  const sessionIdFor = (command) => command.session_id;
  const arrivals = createWindowArrivals({ policy, sessionIdFor, peekComputerWindows: screen.peekComputerWindows });
  const host = createSessionLifecycle({
    coordinator,
    execution: createExecutionState(),
    powerShellBySession: new Map(),
    workerLastUsedAt: new Map(),
    retirePowerShell() {},
    callPowerShell: async () => ({ ok: true }),
    cancelElevatedSession: async () => true,
    elevatedSessionIds: () => [],
    sessionIdFor,
    releaseSessionState() {},
    invalidateWorkerGeneration() {},
    releaseCaptureSession() {},
    cleanupInput: async () => true,
    runCommand,
    recaptureRequiredReply: async () => null,
    windowArrivals: arrivals,
  });
  t.after(async () => {
    await host.stopAllComputerSessions();
    coordinator.reset();
  });
  const send = (command) =>
    host.executeSerialized({ session_id: 'agent', ...command }).then((result) => JSON.parse(result.text));
  return Object.assign(send, { arrivals, host });
}

const reply = (action, extra = {}) => ({ text: JSON.stringify({ ok: true, action, ...extra }) });

test('a restricted session hears only about windows its authorization covers', async (t) => {
  const policy = createComputerExecutionPolicy({
    version: 1,
    actions: ['capture', 'act'],
    windows: [{ id: CONSOLE.id, pid: CONSOLE.pid }],
    expiresAt: '2099-01-01T00:00:00Z',
  });
  const screen = desktop([OTHER]);
  const send = lifecycleFixture(t, screen, async (command) => reply(command.action), policy);
  await send({ action: 'capture', window_id: CONSOLE.id });
  // The authorized window (re)appears beside a popup the authorization does not cover.
  screen.windows.push(CONSOLE, POPUP);
  const next = await send({ action: 'capture', window_id: CONSOLE.id });
  assert.deepEqual(next.windows_opened_since_last_action, [{ id: CONSOLE.id, title: CONSOLE.title, app: 'chrome' }]);
  assert.doesNotMatch(JSON.stringify(next), /Authorize app/);
  // An unauthorized arrival is never named later either.
  assert.equal((await send({ action: 'capture', window_id: CONSOLE.id })).windows_opened_since_last_action, undefined);
});

const RESTRICTED = {
  version: 1,
  actions: ['capture', 'act'],
  windows: [{ id: CONSOLE.id, pid: CONSOLE.pid }],
  expiresAt: '2099-01-01T00:00:00Z',
};

/** One batched act step through the real settle, whose native reply shows
 *  `opened` appearing between its before and after lists. */
async function settleActStep(policy, screen, arrivals, opened) {
  const command = { action: 'click', window_id: CONSOLE.id, session_id: 'agent' };
  const executionContext = new AsyncLocalStorage();
  const host = {
    sessionIdFor: () => 'agent',
    executionContext,
    sessionDesktopAnchor: new Map(),
    claimComputerTargets: async () => {},
    readComputerWindows: screen.readComputerWindows,
    windowArrivals: arrivals,
  };
  const before = await screen.readComputerWindows(command);
  screen.windows.push(...opened);
  const after = await screen.readComputerWindows(command);
  const settled = await executionContext.run({ sessionId: 'agent', aborted: false }, () =>
    settleInputRun(host, policy, {
      run: { command, action: 'click', isMutation: true, actionTimings: {} },
      prepared: { targetWindowId: CONSOLE.id, logicalTargetWindowId: CONSOLE.id, batchSequenceStep: true },
      response: {
        ok: true,
        result: {
          step_result: { pid: CONSOLE.pid, delivery_accepted: true },
          windows_before: before,
          windows_after: after,
          settle_delay_ms: 150,
        },
      },
      commandStartedAt: performance.now(),
    })
  );
  return { command, reply: JSON.parse(settled.text) };
}

test('a restricted act never names disallowed popups that select no successor', async () => {
  const screen = desktop([CONSOLE]);
  const policy = createComputerExecutionPolicy(RESTRICTED);
  const arrivals = createWindowArrivals({ policy, sessionIdFor: () => 'agent', ...screen });
  await arrivals.read({ session_id: 'agent' });
  // Two same-process popups: no unique successor, so no successor authorization runs.
  const twin = { ...POPUP, id: 'hwnd:0x21', title: 'Authorize app (2) / X - Chrome' };
  const { command, reply: settled } = await settleActStep(policy, screen, arrivals, [POPUP, twin]);
  assert.equal(settled.window_transition.next_target, undefined);
  assert.deepEqual(settled.window_transition.opened_windows, []);
  assert.doesNotMatch(JSON.stringify(settled), /Authorize app/);
  const next = await arrivals.report(command, await arrivals.read(command), reply('capture'));
  assert.doesNotMatch(next.text, /Authorize app/);
});

// The pool's workers are the native `mixdog-computer` helper, which the fake spawn below stands in for: the pool only names its binary.
process.env.MIXDOG_COMPUTER_BIN ||= 'mixdog-computer';
