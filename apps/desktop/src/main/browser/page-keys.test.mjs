import assert from 'node:assert/strict';
import { EventEmitter } from 'node:events';
import test from 'node:test';

import { withAgentInput } from './agent-input.ts';
import { watchPageKeys } from './page-keys.ts';

test('the app gets its own chords from the page and their end; typing, editing and the agent stay with the page', async () => {
  const guest = Object.assign(new EventEmitter(), { id: 7 });
  const told = [];
  watchPageKeys(guest, (key) => told.push(key));
  const press = (key, input = {}) => {
    let kept = true;
    const event = { preventDefault: () => (kept = false) };
    const plain = { type: 'keyDown', key, code: '', control: false, shift: false, alt: false, meta: false };
    guest.emit('before-input-event', event, { ...plain, isAutoRepeat: false, isComposing: false, ...input });
    return kept;
  };
  const control = { control: true };
  for (const key of ['a', 'Escape', 'F1', 'ArrowLeft']) assert.equal(press(key), true, key);
  for (const key of ['c', 'v', 'z', 'a', 'Backspace', 'ArrowLeft', 'Enter']) assert.equal(press(key, control), true, key);
  assert.equal(press('w', { ...control, isComposing: true }), true);
  await withAgentInput(guest, async () => assert.equal(press('w', control), true));
  press('Control', { type: 'keyUp' });
  assert.deepEqual(told, []);

  assert.equal(press('Tab', { ...control, code: 'Tab' }), false);
  assert.equal(press('Tab', { ...control, type: 'keyUp' }), true);
  assert.equal(press('Control', { type: 'keyUp' }), true);
  press('Control', { type: 'keyUp' });
  assert.equal(press('F5'), false);
  assert.equal(press('ArrowLeft', { alt: true }), false);
  assert.deepEqual(
    told.map(({ type, key, ctrlKey, webContentsId }) => [type, key, ctrlKey, webContentsId]),
    [
      ['keydown', 'Tab', true, 7],
      ['keyup', 'Control', false, 7],
      ['keydown', 'F5', false, 7],
      ['keydown', 'ArrowLeft', false, 7],
    ]
  );
});
