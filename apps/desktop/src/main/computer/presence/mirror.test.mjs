import assert from 'node:assert/strict';
import test from 'node:test';
import { createComputerPresence } from './mirror.ts';
import { computerUseOverlayPresentation } from '../overlay/model.ts';

const session = (id, extra = {}) => ({
  sessionThreadId: id,
  observeOnly: false,
  windowIds: [],
  mode: 'background',
  phase: 'active_background',
  ...extra,
});
const section = (sessions, extra = {}) => ({
  active: sessions.length > 0,
  observeOnly: false,
  controller: null,
  sessionThreadId: sessions[0]?.sessionThreadId ?? null,
  sessions,
  ...extra,
});
const move = (x = 10, y = 20, extra = {}) => ({ x, y, held: false, mode: 'background', phase: 'move', ...extra });

function rig(options = {}) {
  const released = [];
  const presence = createComputerPresence({
    now: () => 7,
    notifyPointerReleased: (id) => released.push(id),
    ...options,
  });
  return { presence, released };
}

test('a takeover pauses the sessions, removes every arrow and lets none back with the resume', () => {
  const { presence } = rig();
  presence.applySection(section([session('a')]));
  presence.pointerProgress('a', move());
  presence.applySection(
    section([session('a')], { userControl: { active: true, reason: 'emergency_shortcut', resumeMode: 'manual' } })
  );
  const held = presence.snapshot();
  assert.equal(held.userControlActive, true);
  assert.deepEqual(held.pausedSessionIds, ['a']);
  assert.equal(held.activities[0].phase, 'paused_user_takeover');
  assert.equal(computerUseOverlayPresentation(held).paused, true);
  presence.applySection(section([session('a')], { userControl: null }));
  assert.deepEqual(presence.snapshot().cursors, []);
});
