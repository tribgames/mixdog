import assert from 'node:assert/strict';
import test from 'node:test';

import { ComputerUseCoordinator } from './coordinator';

function begin(coordinator, sessionId, mode = 'background', action = 'click') {
  coordinator.beginCommand({
    sessionId,
    action,
    target: 'Target app',
    mode,
  });
}

test('user takeover cancels target waiters, clears leases, and blocks automation until resume', async () => {
  const coordinator = new ComputerUseCoordinator({ targetLeaseWaitMs: 1_000 });
  try {
    begin(coordinator, 'session-owner', 'foreground');
    await coordinator.acquireTargets('session-owner', ['window-shared']);
    begin(coordinator, 'session-waiter');
    const waiting = coordinator.acquireTargets('session-waiter', ['window-shared']);
    await Promise.resolve();

    const pausedSessions = coordinator.pauseForUser('emergency_shortcut');
    assert.deepEqual(pausedSessions.sort(), ['session-owner', 'session-waiter']);
    assert.equal((await waiting).status, 'user_takeover');
    assert.equal(coordinator.snapshot().targetLeases.length, 0);
    assert.ok(coordinator.snapshot().activities.every((activity) => activity.phase === 'paused_user_takeover'));
    assert.throws(() => begin(coordinator, 'session-blocked'), /computer_user_control_active/);

    coordinator.resumeAfterUserTakeover();
    begin(coordinator, 'session-resumed');
    assert.ok(coordinator.snapshot().activities.some((activity) => activity.sessionId === 'session-resumed'));
  } finally {
    coordinator.reset();
  }
});
