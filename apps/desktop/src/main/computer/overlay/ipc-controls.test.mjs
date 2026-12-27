import assert from 'node:assert/strict';
import test from 'node:test';
import { createComputerOverlayController } from './controls.ts';
import { bindComputerOverlayControls } from './ipc-controls.ts';

function fixture(controls, presentation = { sessionIds: ['a'], generation: 1 }) {
  const handlers = new Map();
  const contents = { ipc: { handle: (channel, handler) => handlers.set(channel, handler) }, mainFrame: {} };
  const controller = createComputerOverlayController(controls, () => {});
  bindComputerOverlayControls(contents, controller, controls, () => presentation);
  return (request) =>
    handlers.get('computer-overlay-control')({ sender: contents, senderFrame: contents.mainFrame }, request);
}

test('Stop and Resume are the only controls the overlay accepts', async () => {
  const calls = [];
  const invoke = fixture({
    pause: async () => calls.push('pause'),
    resume: async (generation) => calls.push(`resume:${generation}`),
    stop: async () => calls.push('stop'),
  });
  assert.deepEqual(await invoke({ action: 'stop', generation: 1 }), { accepted: true, busy: false, error: '' });
  // Resume carries the generation the user saw, not the current one.
  assert.deepEqual(await invoke({ action: 'resume', generation: 4 }), { accepted: true, busy: false, error: '' });
  // Pausing belongs to the user's own input, never to a control.
  for (const action of ['pause', 'dismiss']) {
    await assert.rejects(invoke({ action, generation: 1 }), /Invalid overlay request/);
  }
  assert.deepEqual(calls, ['stop', 'resume:4']);
});
