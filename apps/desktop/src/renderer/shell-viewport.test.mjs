import assert from 'node:assert/strict';
import test from 'node:test';
import { installTestDom } from './test-support/test-dom.mjs';

test('a viewport sync reads the window ahead of its first write', async (t) => {
  const { window } = installTestDom(t, {
    html: '<!doctype html><html data-mixdog-mobile-tabs><body></body></html>',
    expose: ['navigator'],
  });
  const log = [];
  for (const [name, value] of [
    ['innerWidth', 412],
    ['innerHeight', 900],
  ]) {
    Object.defineProperty(window, name, {
      configurable: true,
      get() {
        log.push(`read ${name}`);
        return value;
      },
    });
  }
  // An iOS keyboard: only the visual viewport shrinks.
  const visual = Object.assign(new window.EventTarget(), {
    width: 412,
    height: 540,
    offsetLeft: 0,
    offsetTop: 0,
    scale: 1,
  });
  Object.defineProperty(window, 'visualViewport', { configurable: true, value: visual });
  const root = window.document.documentElement;
  const setProperty = root.style.setProperty.bind(root.style);
  root.style.setProperty = (name, value) => {
    log.push(`write ${name}`);
    setProperty(name, value);
  };
  const { installShellViewport } = await import('./shell-viewport.ts');
  installShellViewport()();

  const firstWrite = log.findIndex((entry) => entry.startsWith('write'));
  assert.ok(firstWrite > 0, `it reads, then writes: ${log}`);
  assert.deepEqual(
    log.slice(firstWrite).filter((entry) => entry.startsWith('read')),
    [],
    `no read after a write, which would lay the page out again: ${log}`
  );
  assert.equal(root.dataset.mixdogKeyboard, 'open');
  assert.equal(root.style.getPropertyValue('--mx-keyboard-inset'), '360px');
  assert.equal(root.style.getPropertyValue('--vvh'), '540px');
});
