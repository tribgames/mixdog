// Predictive local echo: validation gating, echo consumption, rollback, and
// carry across split frames.
import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import test from 'node:test';
import { TerminalLocalEcho } from './terminal-local-echo.ts';

function makeEcho(anchor = 10) {
  const writes = [];
  const clock = { time: 0 };
  const echo = new TerminalLocalEcho({
    write: (data) => writes.push(data),
    renderAnchor: () => anchor,
    cols: () => 80,
    now: () => clock.time,
  });
  return { echo, writes, clock };
}

function validate(echo) {
  echo.onInput('a');
  assert.equal(echo.onIncoming('a'), 'a');
  echo.onInput('b');
  assert.equal(echo.onIncoming('b'), 'b');
}

test('predictions stay invisible until the shell echoes canonically twice', () => {
  const { echo, writes } = makeEcho();
  echo.onInput('a');
  assert.deepEqual(writes, []);
  assert.equal(echo.onIncoming('a'), 'a');
  echo.onInput('b');
  assert.deepEqual(writes, []);
  assert.equal(echo.onIncoming('b'), 'b');
  echo.onInput('c');
  assert.deepEqual(writes, ['c']);
  assert.equal(echo.onIncoming('c'), '');
  echo.reset();
});

test('mismatch rolls back the rendered region and resets validation', () => {
  const { echo, writes } = makeEcho();
  validate(echo);
  echo.onInput('c');
  assert.deepEqual(writes, ['c']);
  assert.equal(echo.onIncoming('x'), '\x1b[11G\x1b[Kx');
  echo.onInput('d');
  assert.deepEqual(writes, ['c'], 'validation resets after a mismatch');
  echo.reset();
});

// Source-text on purpose: TerminalPane mounts xterm and a PTY, which a renderer test cannot run; the shim
// event above and terminal-connect-gate.test.mjs own the behaviour, this pins the pane's subscription wiring.
test('a mounted terminal pane re-ensures on reconnect through its connect gate and cleans up on unmount', async () => {
  const pane = await readFile(new URL('./TerminalPane.tsx', import.meta.url), 'utf8');
  // Every (re)connect goes through the gate, which starts none while one is in flight (terminal-connect-gate.test.mjs).
  assert.match(pane, /const attemptEnsure = \(\) => \{\s*if \(disposed[^}]*connectGate\.connect\(\);/);
  assert.match(pane, /addEventListener\(\s*['"]mixdog:remote-reconnected['"],\s*onRemoteReconnected\s*\)/);
  assert.match(pane, /removeEventListener\(\s*['"]mixdog:remote-reconnected['"],\s*onRemoteReconnected\s*\)/);
});
