import assert from 'node:assert/strict';
import test from 'node:test';

import { screenKeyChord } from './remote-screen-keys.ts';
import { installScreenReleaseTriggers, screenInputAllowed } from './remote-screen-state.ts';

test('control lost between press and release still lets the ups out', () => {
  const live = { kind: 'live', control: true };
  const lost = { kind: 'blocked', reason: 'uac', dim: false };
  const sent = [];
  const gated = (view, inputs) => sent.push(...inputs.filter((input) => screenInputAllowed(input, view)));
  const chord = screenKeyChord(['AltLeft', 'Tab']);
  gated(live, chord.slice(0, 2));
  gated(lost, chord.slice(2));
  assert.deepEqual(sent, chord);
  sent.length = 0;
  const drag = [
    { type: 'screen-pointer', action: 'down', button: 'left', x: 1, y: 1 },
    { type: 'screen-pointer', action: 'move', x: 5, y: 5 },
    { type: 'screen-pointer', action: 'up', button: 'left', x: 5, y: 5 },
  ];
  gated(live, drag.slice(0, 1));
  gated(lost, drag.slice(1));
  assert.deepEqual(sent, [drag[0], drag[2]]);
});

test('positive input needs a live, controllable view; release is always allowed', () => {
  const inputs = [
    { type: 'screen-pointer', action: 'move', x: 1, y: 1 },
    { type: 'screen-pointer', action: 'down', button: 'left', x: 1, y: 1 },
    { type: 'screen-wheel', x: 1, y: 1, deltaX: 0, deltaY: 120 },
    { type: 'screen-key', action: 'down', vk: 8, scan: 14, extended: false },
    { type: 'screen-text', text: 'a' },
  ];
  const release = { type: 'screen-release' };
  const refused = [
    { kind: 'live', control: false },
    { kind: 'blocked', reason: 'uac', dim: false },
    { kind: 'blocked', reason: 'lock', dim: true },
    { kind: 'connecting' },
    { kind: 'failed' },
    { kind: 'stopped', reason: 'other' },
  ];
  for (const view of refused) {
    assert.deepEqual(
      inputs.filter((input) => screenInputAllowed(input, view)),
      []
    );
    assert.equal(screenInputAllowed(release, view), true);
  }
  const live = { kind: 'live', control: true };
  assert.equal(
    inputs.every((input) => screenInputAllowed(input, live)),
    true
  );
});

function fakeTargets() {
  const make = () => {
    const handlers = new Map();
    return {
      handlers,
      addEventListener: (type, handler) => handlers.set(type, handler),
      removeEventListener: (type, handler) => {
        if (handlers.get(type) === handler) handlers.delete(type);
      },
      fire: (type) => handlers.get(type)?.(),
    };
  };
  const document = Object.assign(make(), { visibilityState: 'visible' });
  return { document, window: make(), stage: make() };
}

test('input is released on hide, pagehide, blur, touchcancel and when the pane is left', () => {
  const targets = fakeTargets();
  let releases = 0;
  const dispose = installScreenReleaseTriggers(targets, () => (releases += 1));
  // Becoming visible is not a release.
  targets.document.fire('visibilitychange');
  assert.equal(releases, 0);
  targets.document.visibilityState = 'hidden';
  targets.document.fire('visibilitychange');
  assert.equal(releases, 1);
  targets.window.fire('pagehide');
  targets.window.fire('blur');
  targets.stage.fire('touchcancel');
  assert.equal(releases, 4);
  dispose();
  assert.equal(releases, 5);
  assert.equal(targets.window.handlers.size + targets.document.handlers.size + targets.stage.handlers.size, 0);
});
