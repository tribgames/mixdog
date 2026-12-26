import assert from 'node:assert/strict';
import { EventEmitter } from 'node:events';
import test from 'node:test';
import { holdWindowsHidden } from './held-windows.ts';

test('no window of a held run comes to the screen, whichever code opens it', () => {
  const calls = [];
  class Window {
    hide() {
      calls.push('hide');
    }
  }
  const shows = ['show', 'showInactive', 'focus', 'maximize', 'restore'];
  for (const name of shows) Window.prototype[name] = () => calls.push(name);
  const app = new EventEmitter();
  holdWindowsHidden(app);
  const settings = new Window();
  app.emit('browser-window-created', {}, settings);
  for (const name of [...shows, 'hide']) settings[name]();
  assert.deepEqual(calls, ['hide']);
});
