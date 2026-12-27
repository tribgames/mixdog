import assert from 'node:assert/strict';
import test from 'node:test';

import { overrideConfirmAction } from './app-confirm.tsx';
import { createSlashExecutor } from './composer-slash-executor.ts';

/** Runs one command. `reply(capability, args)` is the runtime's answer; `answer` is the user's to a confirmation. */
async function runSlash(command, { reply = () => ({}), answer = true, window = null, ...options } = {}) {
  const seen = { calls: [], notices: [], errors: [], settings: [], confirms: [] };
  const previousWindow = globalThis.window;
  if (window) globalThis.window = window(seen);
  overrideConfirmAction((message, confirmOptions) => {
    seen.confirms.push({ message, options: confirmOptions });
    return answer;
  });
  try {
    const run = createSlashExecutor({
      sessionId: 'session-1',
      draftMode: false,
      turnBusy: false,
      provider: 'openai',
      model: 'gpt-6-sol',
      effort: 'high',
      fast: false,
      fastCapable: false,
      invokeResult: async (action) => await action(),
      invokeCapabilityResult: async (capability, args) => {
        seen.calls.push([capability, args]);
        return { value: reply(capability, args) };
      },
      applySnapshot() {},
      submit: async () => {},
      setAttachmentError: (message) => message && seen.errors.push(message),
      clearNotice() {},
      showNotice: (message) => seen.notices.push(message),
      openGoalDialog() {},
      onNewTask() {},
      onResumeSession() {},
      onOpenSessions() {},
      onOpenProjects() {},
      onOpenSettings: (section) => seen.settings.push(section),
      onOpenCommandSurface() {},
      ...options,
    });
    return { accepted: await run(command), ...seen };
  } finally {
    overrideConfirmAction(null);
    globalThis.window = previousWindow;
  }
}

test('/autoclear unlimited and never go to the runtime and read back as unlimited', async () => {
  for (const word of ['unlimited', 'never']) {
    const { accepted, calls, notices } = await runSlash(`/autoclear ${word}`, {
      reply: () => ({ enabled: true, idleMs: 0, unlimited: true, label: 'unlimited' }),
    });
    assert.equal(accepted, true);
    assert.deepEqual(calls, [['setAutoClear', [{ duration: word }]]]);
    assert.deepEqual(notices, ['Auto-clear on · unlimited']);
  }
});

const STALLED = { id: 'goal-old', objective: 'Verify the markets', status: 'duration_reached' };

const runGoal = ({ answer, existing = STALLED } = {}) =>
  runSlash('/goal New work --time 30m', {
    answer,
    reply: (_capability, [request]) =>
      existing && !request.replace
        ? { ok: false, action: 'create', code: 'goal-replace-required', goal: existing, message: 'exists' }
        : { ok: true, action: 'create', goal: { id: 'goal-new' }, message: 'Goal active · New work' },
  });

test('/goal over a stalled Goal asks once, then sends the same command as a replacement', async () => {
  const { accepted, calls, notices, confirms } = await runGoal();
  assert.equal(accepted, true);
  assert.equal(confirms.length, 1);
  assert.match(
    confirms[0].message,
    /^Replace the current goal\?\nVerify the markets \(Time budget reached\) will be replaced/
  );
  assert.equal(confirms[0].options.danger, true);
  assert.deepEqual(calls, [
    ['goalControl', [{ command: 'New work --time 30m' }]],
    ['goalControl', [{ command: 'New work --time 30m', replace: true, expectedGoalId: 'goal-old' }]],
  ]);
  assert.deepEqual(notices, ['Goal active · New work']);
});

test('declining the replacement keeps the stalled Goal and the draft', async () => {
  const { accepted, calls, notices } = await runGoal({ answer: false });
  assert.equal(accepted, false);
  assert.deepEqual(calls, [['goalControl', [{ command: 'New work --time 30m' }]]]);
  assert.deepEqual(notices, []);
});

/** `beginMcpOAuthLogin` goes straight to the host, not through the composer's own capability call. */
async function runMcp(command) {
  const events = [];
  const reply = (capability) =>
    capability === 'mcpStatus' ? { servers: [{ name: 'notion' }, { name: 'linear' }] } : {};
  const result = await runSlash(command, {
    reply,
    window: (seen) => ({
      dispatchEvent: (event) => events.push(event.type),
      CustomEvent: class {
        constructor(type) {
          this.type = type;
        }
      },
      clearTimeout,
      setTimeout,
      mixdogDesktop: {
        invokeCapability: async ({ capability, args }) => {
          seen.calls.push([capability, args]);
          if (capability === 'beginMcpOAuthLogin') throw new Error('stop here');
          return { value: reply(capability) };
        },
      },
    }),
  });
  return { ...result, events };
}

test('/mcp logout signs the named server out', async () => {
  const { accepted, calls, notices, settings } = await runMcp('/mcp logout notion');
  assert.equal(accepted, true);
  assert.deepEqual(calls, [
    ['mcpStatus', []],
    ['signOutMcpServer', ['notion']],
  ]);
  assert.deepEqual(notices, ['MCP signed out of notion']);
  assert.deepEqual(settings, []);
});

const runShells = (command, { jobs = [], answer } = {}) =>
  runSlash(command, {
    answer,
    reply: (capability) => (capability === 'listShellJobs' ? { jobs } : { released: true }),
  });

test('/shells release confirms, then releases', async () => {
  const { accepted, calls, notices, confirms } = await runShells('/shells release job_b');
  assert.equal(accepted, true);
  assert.equal(confirms.length, 1);
  assert.deepEqual(calls, [['releaseShellJob', ['job_b']]]);
  assert.deepEqual(notices, ['Released job_b.']);
});

test('declining the /shells release confirmation releases nothing', async () => {
  const { calls } = await runShells('/shells release job_b', { answer: false });
  assert.deepEqual(calls, []);
});

const RUNNING_JOBS = [
  { taskId: 'job_a', command: 'npm run dev' },
  { taskId: 'job_b', command: 'tail -f log' },
];

const runStop = ({ jobs = RUNNING_JOBS, answer, stopResult = { stopped: 2, stopping: 0 }, draftMode = false } = {}) =>
  runSlash('/stop', {
    answer,
    draftMode,
    turnBusy: true,
    reply: (capability) => (capability === 'listStoppableShellJobs' ? { jobs } : stopResult),
  });

test('/stop confirms once with the commands, then stops them all, even during a turn', async () => {
  const { accepted, calls, notices, confirms } = await runStop();
  assert.equal(accepted, true);
  assert.equal(confirms.length, 1);
  assert.match(confirms[0].message, /^Stop background shells \(2\)\?\n• npm run dev\n• tail -f log$/);
  assert.equal(confirms[0].options.danger, true);
  assert.deepEqual(calls, [
    ['listStoppableShellJobs', []],
    ['stopShellJobs', []],
  ]);
  assert.deepEqual(notices, ['Stopped background shells: 2']);
});

test('cancelling the /stop confirmation stops nothing', async () => {
  const { accepted, calls, notices } = await runStop({ answer: false });
  assert.equal(accepted, true);
  assert.deepEqual(calls, [['listStoppableShellJobs', []]]);
  assert.deepEqual(notices, []);
});

test('/stop reports shells that are still stopping', async () => {
  const { notices } = await runStop({ stopResult: { stopped: 1, stopping: 1 } });
  assert.deepEqual(notices, ['Stopped background shells: 1 · still stopping: 1']);
});
