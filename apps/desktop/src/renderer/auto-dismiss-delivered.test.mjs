import assert from 'node:assert/strict';
import test from 'node:test';
import { installTestDom } from './test-support/test-dom.mjs';

const { restore: restoreBootstrapDom } = installTestDom(null);
test.after(restoreBootstrapDom);
const { clearFinishedAgents, dismissShellRows } = await import('./ComposerIsland.tsx');
const { backgroundJobRows, concludedShellRows } = await import('./background-jobs-model.ts');
const { dismissedShellJobs, resetDismissedShellJobsCache } = await import('./background-jobs-dismissed-store.ts');
const { concludedAgentRows, withoutDismissedAgentRows } = await import('./agent-dismiss.ts');
const { desktopHeaderSnapshotsEqual } = await import('./desktop-snapshot-store.ts');

function withStorage(run) {
  const previous = globalThis.localStorage;
  const store = new Map();
  globalThis.localStorage = {
    getItem: (key) => store.get(key) ?? null,
    setItem: (key, value) => store.set(key, value),
  };
  resetDismissedShellJobsCache();
  try {
    return run();
  } finally {
    globalThis.localStorage = previous;
    resetDismissedShellJobsCache();
  }
}

const job = (taskId, status, exitCode, delivered, extra = {}) => ({
  taskId,
  command: taskId,
  cwd: '',
  startedAt: 1,
  status,
  exitCode,
  finishedAt: 2,
  ...(delivered ? { delivered: true } : {}),
  ...extra,
});

test('finished shells the core delivered or will never deliver leave, whatever the outcome; others stay', () =>
  withStorage(() => {
    const snapshot = {
      shellJobs: {
        count: 1,
        elapsedLabel: '',
        jobs: [{ taskId: 'job_run', command: 'dev', cwd: '', startedAt: 3, delivered: true }],
        finished: [
          job('job_ok', 'completed', 0, true),
          job('job_bad', 'failed', 2, true),
          job('job_stop', 'cancelled', null, true),
          job('job_lost', 'cancelled', null, false, { undeliverable: true }),
          job('job_owed', 'completed', 0, false),
        ],
      },
    };
    dismissShellRows('lead', concludedShellRows(backgroundJobRows(snapshot)), null);
    const shown = () => backgroundJobRows(snapshot, dismissedShellJobs('lead')).map((row) => row.key);
    assert.deepEqual(shown(), ['shell:job_run', 'shell:job_owed']);

    const owed = backgroundJobRows(snapshot).find((row) => row.key === 'shell:job_owed');
    dismissShellRows('lead', [owed], null);
    assert.deepEqual(shown(), ['shell:job_run'], 'manual dismiss still works');
  }));

test("a finished shell's delivery alone is a new header state", () => {
  const header = (delivered) => ({
    shellJobs: { count: 0, elapsedLabel: '', finished: [job('job_a', 'completed', 0, delivered)] },
  });
  assert.equal(desktopHeaderSnapshotsEqual(header(false), header(false)), true);
  assert.equal(desktopHeaderSnapshotsEqual(header(false), header(true)), false);
});

test('a settled agent the core delivered or will never deliver leaves; one working, unsettled or owed stays; a re-run shows again', () =>
  withStorage(() => {
    const agent = (sessionId, status, settledAt, delivered, extra = {}) => ({
      sessionId,
      ownerSessionId: 'lead',
      parentSessionId: sessionId === 'nested' ? 'done' : 'lead',
      agent: 'worker',
      status,
      stage: status,
      settledAt,
      taskId: `task-${sessionId}`,
      ...(delivered ? { delivered: true } : {}),
      ...extra,
    });
    const rows = [
      agent('done', 'completed', 10, true),
      agent('failed', 'failed', 11, true),
      agent('stopped', 'cancelled', 12, true),
      agent('nested', 'completed', 13, true),
      agent('unreported', 'failed', 15, false, { undeliverable: true }),
      agent('working', 'running', null, false),
      agent('settling', 'completed', null, false),
      agent('owed', 'completed', 14, false),
    ];
    const node = (row) => ({ node: { agent: row, children: [] } });
    const island = rows.map(node);
    clearFinishedAgents('lead', concludedAgentRows(island), null);
    const shown = () => withoutDismissedAgentRows(rows).map((row) => row.sessionId);
    assert.deepEqual(shown(), ['working', 'settling', 'owed']);

    clearFinishedAgents(
      'lead',
      island.filter(({ node: { agent: row } }) => row.sessionId === 'owed'),
      null
    );
    assert.deepEqual(shown(), ['working', 'settling'], 'manual clear still works');

    // A follow-up runs the cleared agent again: undelivered, it shows while it works and after it settles, until
    // the core marks that run delivered.
    const again = agent('done', 'running', null, false);
    assert.equal(withoutDismissedAgentRows([again]).length, 1);
    const settledAgain = agent('done', 'completed', 20, false);
    clearFinishedAgents('lead', concludedAgentRows([node(settledAgain)]), null);
    assert.equal(withoutDismissedAgentRows([settledAgain]).length, 1);
    const deliveredAgain = agent('done', 'completed', 20, true);
    clearFinishedAgents('lead', concludedAgentRows([node(deliveredAgain)]), null);
    assert.equal(withoutDismissedAgentRows([deliveredAgain]).length, 0);
  }));
