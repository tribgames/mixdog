import assert from 'node:assert/strict';
import test from 'node:test';
import { createSequenceRunner } from './sequence-runner.ts';

function holdRunner({ stepReply, release, delivery, capture }) {
  const events = [];
  const diagnostics = [];
  const runner = createSequenceRunner({
    sessionIdFor: () => 's',
    freshObservedWindowScope: () => ({ primaryWindowId: 'hwnd:0x1', relatedWindowIds: ['hwnd:0x1'] }),
    recordDiagnostic: (_session, record) => diagnostics.push(record),
    runCommand: async (command) => {
      events.push(`step:${command.action}:${command.input_continues === true}`);
      return { text: JSON.stringify(stepReply(command)) };
    },
    captureAfterAction: async () => {
      events.push('capture');
      await capture?.();
      return { metadata: { ok: true } };
    },
    releaseSequenceHolds: async (sessionId) => {
      events.push(`release:${sessionId}`);
      await release?.();
    },
  });
  const run = () =>
    runner.runBoundedSequence({
      action: 'sequence',
      window_id: 'hwnd:0x1',
      ...(delivery ? { delivery } : {}),
      steps: [
        { action: 'key', keys: 'a' },
        { action: 'key', keys: 'b' },
        { action: 'key', keys: 'c' },
      ],
    });
  return { events, diagnostics, run };
}

test('a hold cleanup failure outranks why the sequence stopped', async () => {
  const failRelease = async () => {
    throw new Error('worker_exited: the worker died');
  };
  const stopped = holdRunner({
    stepReply: (command) =>
      command.keys === 'b'
        ? { ok: false, action: command.action, code: 'background_target_hung', input_may_have_executed: true }
        : { ok: true, action: command.action },
    release: failRelease,
  });
  await assert.rejects(stopped.run(), (error) => {
    assert.match(error.message, /^input_cleanup_unconfirmed: worker_exited/);
    assert.match(error.message, /stopped: background_target_hung/, 'the stop reason stays as detail');
    return true;
  });

  const yielded = holdRunner({
    stepReply: () => {
      throw new Error('user_input_active: the user moved');
    },
    release: failRelease,
  });
  await assert.rejects(yielded.run(), (error) => {
    assert.match(error.message, /^input_cleanup_unconfirmed: worker_exited/);
    assert.match(error.message, /stopped: user_input_active/);
    return true;
  });
});

test('an unconfirmed hold release skips the after-capture and keeps counts and rows', async () => {
  const captureFails = async () => {
    throw new Error('observation_unavailable: no frame');
  };
  const unreleased = holdRunner({
    stepReply: (command) =>
      command.keys === 'c'
        ? { ok: false, action: command.action, code: 'background_target_hung', input_may_have_executed: true }
        : { ok: true, action: command.action },
    release: async () => {
      throw new Error('worker_exited: the worker died');
    },
    capture: captureFails,
  });
  await assert.rejects(unreleased.run(), (error) => {
    assert.match(error.message, /^input_cleanup_unconfirmed: worker_exited/);
    assert.match(error.message, /completed 2\/3 steps \(last completed step 2\), stopped: background_target_hung/);
    assert.match(error.cause.message, /^worker_exited/);
    return true;
  });
  assert.equal(unreleased.events.includes('capture'), false, 'no capture delays the takeover');
  assert.deepEqual(unreleased.events.slice(-1), ['release:s']);
  assert.equal(unreleased.diagnostics.length, 1);
  assert.equal(unreleased.diagnostics[0].code, 'input_cleanup_unconfirmed');
  assert.deepEqual(
    unreleased.diagnostics[0].steps.map((row) => row.status),
    ['succeeded', 'succeeded', 'uncertain']
  );

  const released = holdRunner({
    stepReply: (command) => ({ ok: true, action: command.action }),
    capture: captureFails,
  });
  await assert.rejects(released.run(), /^Error: observation_unavailable/);
});
