import assert from 'node:assert/strict';
import { readdirSync, readFileSync } from 'node:fs';
import { join } from 'node:path';
import test from 'node:test';
import { heldWindows } from './held-windows.ts';

test('no window of a held run comes to the screen, not as it is made either', () => {
  const calls = [];
  class Window {
    static getAllWindows = () => 'all';
    constructor(options) {
      this.options = options;
    }
    hide() {
      calls.push('hide');
    }
  }
  const shows = ['show', 'showInactive', 'focus', 'maximize', 'restore'];
  for (const name of shows) Window.prototype[name] = () => calls.push(name);
  const Held = heldWindows(Window);
  const window = new Held({ width: 560, show: true });
  for (const name of [...shows, 'hide']) window[name]();
  assert.deepEqual([window.options, calls], [{ width: 560, show: false }, ['hide']]);
  assert.deepEqual(new Held().options, { show: false });
  assert.deepEqual([window instanceof Held, Held.getAllWindows()], [true, 'all']);
});

test('every window of the app is made with the class that a held run holds', () => {
  const root = import.meta.dirname;
  const makers = readdirSync(root, { recursive: true, withFileTypes: true })
    .filter((entry) => entry.isFile() && /\.ts$/.test(entry.name))
    .map((entry) => join(entry.parentPath, entry.name))
    // Programs of tests and probes, which the app does not contain.
    .filter(
      (path) => !/[\\/](test-fixtures|test-support|harness)[\\/]|\.integration\.ts$|-(probe|load)\.ts$/.test(path)
    )
    .map((path) => [path.slice(root.length + 1), readFileSync(path, 'utf8')])
    .filter(([, source]) => source.includes('new BrowserWindow('));
  assert.ok(makers.length > 10);
  for (const [name, source] of makers)
    assert.match(source, /\{ BrowserWindow\b[^}]*\} (from|= await import\()\s*'(\.\.?\/)+browser-window'/, name);
});
