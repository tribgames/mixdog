import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { copyFile, writeFile } from 'node:fs/promises';
import { join } from 'node:path';
import test from 'node:test';

import { withTempWorkspace } from './electron-harness.mjs';

// Run the actual phase loop and exit waiter. Only the crash phase needs a real child here.
const harness = new URL('./electron-harness.mjs', import.meta.url).href;
const fixture = `
  import { spawn } from 'node:child_process';
  import { EventEmitter } from 'node:events';
  import { waitForChildExit as wait } from ${JSON.stringify(harness)};
  export { withTempWorkspace, electronProcessEnv } from ${JSON.stringify(harness)};
  export function bundleElectronEntry() {}
  export function spawnElectron(entry, { env, stdio }) {
    const phase = env.MIXDOG_LOGIN_PERSISTENCE_PHASE;
    console.log(phase);
    if (phase === 'login-crash') {
      if (process.argv[2] === 'missing') return spawn(entry);
      const action = process.argv[2] === 'timeout' ? 'setTimeout(() => {}, 5000)' : process.argv[2];
      return spawn(process.execPath, ['-e', action], { stdio, windowsHide: true });
    }
    const child = new EventEmitter();
    queueMicrotask(() => child.emit('exit', 0, null));
    return child;
  }
  export function waitForChildExit(child, options) {
    if (process.argv[2] === 'timeout') options.timeoutMs = 100;
    return wait(child, options);
  }
`;

test('login persistence checks recovery only after killing the ready fixture', async () => {
  await withTempWorkspace('mixdog-login-runner-', async (dir) => {
    const runner = join(dir, 'runner.mjs');
    await copyFile(new URL('./run-browser-login-persistence-integration.mjs', import.meta.url), runner);
    await writeFile(join(dir, 'electron-harness.mjs'), fixture);
    const run = (script) => {
      const result = spawnSync(process.execPath, [runner, script], {
        encoding: 'utf8',
        timeout: 15_000,
        windowsHide: true,
      });
      assert.ifError(result.error);
      return result;
    };
    for (const [script, reason] of [
      ['process.exit(0)', /exit 0/],
      ['process.exit(1)', /exit 1/],
      ["process.kill(process.pid, 'SIGTERM')", /SIGTERM|exit 1/],
      ["process.kill(process.pid, 'SIGKILL')", /SIGKILL|exit 1/],
      ['missing', /ENOENT/],
      ['timeout', /exceeded/],
      ["process.send('not-ready', () => process.exit(0))", /exit 0/],
    ]) {
      const result = run(script);
      assert.equal(result.status, 1, script);
      assert.match(result.stderr, reason);
      assert.match(result.stdout.trim(), /login-crash$/);
    }
    const ready = run("process.send('login-crash-ready'); setTimeout(() => process.exit(2), 5000)");
    assert.equal(ready.status, 0, ready.stderr);
    assert.match(ready.stdout, /login-crash\r?\ncheck\r?\nsigned-out/);
  });
});
