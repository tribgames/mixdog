import assert from 'node:assert/strict';
import { EventEmitter } from 'node:events';
import test from 'node:test';

import { withAgentInput } from './agent-input.ts';
import { takenFromPage, watchPageKeys } from './page-keys.ts';

const input = (key, held = {}) => ({ key, control: false, alt: false, shift: false, meta: false, ...held });
const control = { control: true };
const chord = (key, held = {}) => input(key, { ...control, ...held });

test('a short list is taken from the page, and which of it opens something to type in', () => {
  const taken = (press, appKeys = true) => takenFromPage(press, appKeys);
  for (const key of ['n', 'w', '1', '9', 'p', ',', 'Tab', 'PageUp', 'PageDown'])
    assert.deepEqual(taken(chord(key)), { pane: false, opens: true }, key);
  for (const key of ['Tab', 'P', 'F'])
    assert.deepEqual(taken(chord(key, { shift: true })), { pane: false, opens: true }, key);
  assert.deepEqual(taken(chord('j')), { pane: false, opens: false });
  assert.deepEqual(taken(chord('B', { shift: true })), { pane: false, opens: false });
  assert.deepEqual(taken(chord('l')), { pane: true, opens: true });
  for (const press of [input('F5'), chord('r'), chord('='), chord('+', { shift: true }), chord('-'), chord('0')])
    assert.deepEqual(taken(press), { pane: true, opens: false }, press.key);
  assert.deepEqual(taken(input('ArrowLeft', { alt: true })), { pane: true, opens: false });

  for (const key of ['a', 'b', 'c', 'f', 'k', 'o', 'q', 'v', 'z', '/', 'Enter', 'ArrowUp', 'Backspace'])
    assert.equal(taken(chord(key)), null, key);
  for (const key of ['n', 'Escape', 'Tab', 'F1']) assert.equal(taken(input(key)), null, key);
  // A window of the browser alone has none of the app's.
  assert.equal(taken(chord('n'), false), null);
  assert.deepEqual(taken(chord('l'), false), { pane: true, opens: true });
});

test('a key with AltGr is the page’s, whatever it types in the layout', () => {
  for (const key of ['n', '\u0144', 'p', 'l', 'w', '1', '0', '=', '-', '@', '{', '[', 'ArrowLeft', 'F5', 'Tab'])
    assert.equal(takenFromPage(chord(key, { alt: true }), true), null, key);
});

test('the window has the keyboard before it hears of what opens there', async () => {
  const guest = Object.assign(new EventEmitter(), { id: 7 });
  const steps = [];
  watchPageKeys(guest, {
    appKeys: () => true,
    focusWindow: () => steps.push('window'),
    tell: ({ webContentsId, key, ctrlKey, opens }) => steps.push([webContentsId, key, ctrlKey, opens]),
  });
  const press = (key, more = {}) => {
    let kept = true;
    guest.emit(
      'before-input-event',
      { preventDefault: () => (kept = false) },
      { ...chord(key), type: 'keyDown', code: '', isAutoRepeat: false, isComposing: false, ...more }
    );
    return kept;
  };
  assert.equal(press('p'), false);
  assert.equal(press('j'), false);
  assert.deepEqual(steps.splice(0), ['window', [7, 'p', true, true], [7, 'j', true, false]]);
  assert.equal(press('p', { isComposing: true }), true);
  assert.equal(press('p', { type: 'keyUp' }), true);
  assert.equal(press('k'), true);
  await withAgentInput(guest, async () => assert.equal(press('p'), true));
  assert.deepEqual(steps, []);
});
