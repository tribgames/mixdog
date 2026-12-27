import assert from 'node:assert/strict';
import test from 'node:test';

import { assertExactWindowCommandTarget, createWindowTargeting } from './targeting.ts';

function windowRecord(id, overrides = {}) {
  return {
    id,
    title: '',
    className: '',
    app: 'notepad',
    pid: 100,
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

function targeting(windows, installed = null) {
  return createWindowTargeting({
    readComputerWindows: async () => windows,
    readInstalledApps: async () => installed,
  });
}

test('two matches are refused with their candidates instead of guessed', async () => {
  const { resolveAppWindowId } = targeting([
    windowRecord('hwnd:0x1', { app: 'notepad', title: 'a.txt' }),
    windowRecord('hwnd:0x2', { app: 'notepad', title: 'b.txt' }),
  ]);
  await assert.rejects(resolveAppWindowId({ app: 'notepad' }), (error) => {
    assert.match(error.message, /^ambiguous_window_target: app "notepad" matched 2 windows/);
    assert.match(error.message, /hwnd:0x1 "a\.txt"/);
    assert.match(error.message, /hwnd:0x2 "b\.txt"/);
    assert.match(error.message, /retry with one exact window_id/);
    return true;
  });
});

test('an unmatched or unreadable target fails closed with its own reason', async () => {
  const { resolveAppWindowId } = targeting([windowRecord('hwnd:0x1', { app: 'chrome' })]);
  await assert.rejects(
    resolveAppWindowId({ app: 'notepad' }),
    /^Error: window_target_not_found: no visible window matched app "notepad"/
  );
  await assert.rejects(resolveAppWindowId({ app: '   ' }), /app target is empty/);
  const blind = createWindowTargeting({ readComputerWindows: async () => null });
  await assert.rejects(blind.resolveAppWindowId({ app: 'notepad' }), /could not enumerate windows for app targeting/);
});

test('stale recapture preserves the requested target instead of reusing another observed app', async () => {
  const exact = targeting([
    windowRecord('hwnd:0x1', { app: 'chrome', title: 'Old observation' }),
    windowRecord('hwnd:0x2', { app: 'notepad', title: 'Requested target' }),
  ]);
  assert.deepEqual(await exact.resolveRecaptureWindowTarget({ app: 'notepad' }, 'hwnd:0x1'), { windowId: 'hwnd:0x2' });
  assert.deepEqual(await exact.resolveRecaptureWindowTarget({ window_id: 'hwnd:0x3', app: 'notepad' }, 'hwnd:0x1'), {
    windowId: 'hwnd:0x3',
  });
  assert.deepEqual(await exact.resolveRecaptureWindowTarget({}, 'hwnd:0x1'), { windowId: 'hwnd:0x1' });

  const ambiguous = targeting([
    windowRecord('hwnd:0x4', { app: 'notepad', title: 'a.txt' }),
    windowRecord('hwnd:0x5', { app: 'notepad', title: 'b.txt' }),
  ]);
  const refused = await ambiguous.resolveRecaptureWindowTarget({ app: 'notepad' }, 'hwnd:0x1');
  assert.equal(refused.windowId, '');
  assert.match(refused.error, /ambiguous_window_target/);
  assert.doesNotMatch(refused.error, /hwnd:0x1/);
});

test('the foreground target resolves only when exactly one window has focus', async () => {
  const one = targeting([windowRecord('hwnd:0x1', { focused: true }), windowRecord('hwnd:0x2')]);
  assert.equal(await one.resolveForegroundWindowId({}), 'hwnd:0x1');
  const none = targeting([windowRecord('hwnd:0x1'), windowRecord('hwnd:0x2')]);
  await assert.rejects(
    none.resolveForegroundWindowId({}),
    /no single foreground window is available; use app or window_id/
  );
  const two = targeting([windowRecord('hwnd:0x1', { focused: true }), windowRecord('hwnd:0x2', { focused: true })]);
  await assert.rejects(two.resolveForegroundWindowId({}), /no single foreground window/);
});

test('window and menu mutations require an exact native target before dispatch', () => {
  for (const action of ['focus_window', 'move_window', 'window_state', 'close_window', 'invoke_menu']) {
    assert.throws(
      () => assertExactWindowCommandTarget({ action }),
      new RegExp(`${action} requires an exact window_id before dispatch`)
    );
    assert.doesNotThrow(() => assertExactWindowCommandTarget({ action, window_id: 'hwnd:0x1' }));
  }
  assert.doesNotThrow(() => assertExactWindowCommandTarget({ action: 'launch' }));
});
