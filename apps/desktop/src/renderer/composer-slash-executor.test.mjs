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

test('/autoclear shows the idle window as a human duration, not raw milliseconds', async () => {
  const minute = await runSlash('/autoclear 1m', { reply: () => ({ enabled: true, idleMs: 60_000, label: '1m' }) });
  assert.equal(minute.accepted, true);
  assert.deepEqual(minute.calls, [['setAutoClear', [{ duration: '1m' }]]]);
  assert.deepEqual(minute.notices, ['Auto-clear on · idle 1m']);
  const hour = await runSlash('/autoclear status', {
    reply: () => ({ enabled: true, idleMs: 3_600_000, label: '1h' }),
  });
  assert.equal(hour.accepted, true);
  assert.deepEqual(hour.notices, ['Auto-clear on · idle 1h']);
});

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

test('/goal with no stalled Goal asks nothing', async () => {
  const { accepted, calls, confirms } = await runGoal({ existing: null });
  assert.equal(accepted, true);
  assert.deepEqual(confirms, []);
  assert.equal(calls.length, 1);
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

test('plain /mcp still opens MCP settings', async () => {
  const { accepted, calls, settings } = await runMcp('/mcp');
  assert.equal(accepted, true);
  assert.deepEqual(calls, []);
  assert.deepEqual(settings, ['mcp']);
});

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

test('/mcp login begins the connector sign-in and opens the connectors tab', async () => {
  const { accepted, calls, events } = await runMcp('/mcp login linear');
  assert.equal(accepted, true);
  assert.deepEqual(calls, [
    ['mcpStatus', []],
    ['beginMcpOAuthLogin', ['linear']],
  ]);
  assert.ok(events.includes('mixdog:open-connectors'));
});

test('/mcp login and logout reject an unknown server', async () => {
  for (const action of ['login', 'logout']) {
    const { accepted, calls, errors } = await runMcp(`/mcp ${action} nope`);
    assert.equal(accepted, false);
    assert.deepEqual(calls, [['mcpStatus', []]]);
    assert.deepEqual(errors, ['Unknown MCP server: nope']);
  }
});

test('/mcp login and logout need a server name', async () => {
  for (const action of ['login', 'logout']) {
    const { accepted, calls, errors } = await runMcp(`/mcp ${action}`);
    assert.equal(accepted, false);
    assert.deepEqual(calls, []);
    assert.deepEqual(errors, [`Usage: /mcp ${action} <name>`]);
  }
});

test('/model counts as a model choice only when it picks a different model', async () => {
  const applied = [];
  const options = {
    window: () => ({
      mixdogDesktop: {
        listProviderModels: async () => [
          { provider: 'openai', model: 'gpt-6-sol', display: 'Sol' },
          { provider: 'openai', model: 'gpt-6-astra', display: 'Astra' },
        ],
        setModelRoute: async (selection) => ({ ...selection }),
      },
    }),
    reply: () => [],
    onRoutePreferenceApplied: (selection, choice) => applied.push([selection.model, choice?.modelChoice === true]),
  };
  await runSlash('/model gpt-6-sol', options);
  await runSlash('/model gpt-6-astra', options);
  assert.deepEqual(applied, [
    ['gpt-6-sol', false],
    ['gpt-6-astra', true],
  ]);
});

const runShells = (command, { jobs = [], answer } = {}) =>
  runSlash(command, {
    answer,
    reply: (capability) => (capability === 'listShellJobs' ? { jobs } : { released: true }),
  });

test('/shells lists shells and flags unconfirmed terminations', async () => {
  const jobs = [
    { taskId: 'job_a', command: 'npm run dev' },
    { taskId: 'job_b', command: 'tail -f log', terminationUnconfirmed: true },
  ];
  const { accepted, calls, notices } = await runShells('/shells', { jobs });
  assert.equal(accepted, true);
  assert.deepEqual(calls, [['listShellJobs', []]]);
  assert.equal(
    notices[0],
    'job_a  running  npm run dev\njob_b  termination unconfirmed  tail -f log\nRelease a held shell with /shells release <task_id>.'
  );
});

test('/shells with nothing running says so', async () => {
  const { notices } = await runShells('/shells');
  assert.deepEqual(notices, ['No shells are running.']);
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

test('/shells rejects an unknown action', async () => {
  const { accepted, calls, errors } = await runShells('/shells frob');
  assert.equal(accepted, false);
  assert.deepEqual(calls, []);
  assert.equal(errors.length, 1);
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

test('/stop with nothing running says so and asks nothing', async () => {
  const { accepted, calls, notices, confirms } = await runStop({ jobs: [] });
  assert.equal(accepted, true);
  assert.deepEqual(calls, [['listStoppableShellJobs', []]]);
  assert.deepEqual(notices, ['No background shells are running.']);
  assert.deepEqual(confirms, []);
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

test('/stop in a draft pane has no session to act on', async () => {
  const { accepted, calls, errors } = await runStop({ draftMode: true });
  assert.equal(accepted, false);
  assert.deepEqual(calls, []);
  assert.deepEqual(errors, ['Start the task with a message before running this command.']);
});
