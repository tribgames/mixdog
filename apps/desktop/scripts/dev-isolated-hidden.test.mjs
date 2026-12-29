import assert from 'node:assert/strict';
import { mkdtemp, readFile, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import test from 'node:test';

import { createHiddenDesktop } from './dev-isolated-desktop.mjs';
import { configMatches } from './dev-isolated.mjs';
import { watchProcessExit } from './dev-isolated-job.mjs';

test('a hidden instance is never reused as a shown one, nor the reverse', () => {
  const want = { mode: 'capture', show: false, relay: 'off', passEnvSig: '' };
  const lease = (instanceConfig) => ({ relayUrl: 'off', instanceConfig });
  assert.equal(configMatches(lease(want), want), true);
  assert.equal(configMatches(lease(want), { ...want, show: true }), false);
  assert.equal(configMatches(lease({ ...want, show: true }), want), false);
  // Started before hidden runs existed: its windows are on the screen.
  assert.equal(configMatches(lease({ ...want, show: undefined }), want), false);
});

test('a program on the hidden desktop gets its arguments and environment, and its message box is answered as cancelled', {
  skip: process.platform !== 'win32' && 'Windows only',
}, async (t) => {
  const dir = await mkdtemp(join(tmpdir(), 'mixdog-hidden-desktop-'));
  t.after(() => rm(dir, { recursive: true, force: true }));
  const logPath = join(dir, 'log.txt');
  const script = join(dir, 'box.ps1');
  await writeFile(logPath, 'before\n');
  await writeFile(
    script,
    `param([string] $Word)
    Add-Type -Namespace T -Name U -MemberDefinition '[DllImport("user32.dll", CharSet = CharSet.Unicode)] public static extern int MessageBoxW(IntPtr owner, string text, string title, uint type);'
    [Console]::Out.WriteLine("word=$Word env=$env:HIDDEN_TEST")
    [Console]::Out.WriteLine('answer=' + [T.U]::MessageBoxW([IntPtr]::Zero, 'text', 'Ask me', 1))`
  );
  const desktop = createHiddenDesktop(`mixdog-test-${process.pid}`);
  const cancelled = [];
  desktop.cancelDialogs((title) => cancelled.push(title), 50);
  const { pid } = desktop.spawn(
    join(process.env.SystemRoot, 'System32', 'WindowsPowerShell', 'v1.0', 'powershell.exe'),
    ['-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', script, 'two "words"\\'],
    { cwd: dir, env: { ...process.env, HIDDEN_TEST: 'on' }, logPath, own: () => true }
  );
  await new Promise((resolve) => watchProcessExit(pid, resolve));
  const IDCANCEL = 2;
  assert.deepEqual((await readFile(logPath, 'utf8')).trim().split(/\r?\n/), [
    'before',
    'word=two "words"\\ env=on',
    `answer=${IDCANCEL}`,
  ]);
  assert.deepEqual(cancelled, ['Ask me']);
});

test('a program nothing would end with its instance never runs', {
  skip: process.platform !== 'win32' && 'Windows only',
}, async (t) => {
  const dir = await mkdtemp(join(tmpdir(), 'mixdog-hidden-desktop-'));
  t.after(() => rm(dir, { recursive: true, force: true }));
  const logPath = join(dir, 'log.txt');
  let pid;
  assert.throws(
    () =>
      createHiddenDesktop(`mixdog-test-unowned-${process.pid}`).spawn(process.execPath, ['-e', 'console.log(1)'], {
        cwd: dir,
        env: process.env,
        logPath,
        own: (started) => {
          pid = started;
          return false;
        },
      }),
    /was not started/
  );
  await new Promise((resolve) => watchProcessExit(pid, resolve));
  assert.equal(await readFile(logPath, 'utf8'), '');
});
