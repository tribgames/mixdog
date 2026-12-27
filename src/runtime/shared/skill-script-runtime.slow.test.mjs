import '../../../scripts/lib/isolated-test-env.mjs';
import assert from 'node:assert/strict';
import { execFile } from 'node:child_process';
import { mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import test from 'node:test';
import { fileURLToPath } from 'node:url';

import { decodeSkillArgv } from './skill-script-runtime.mjs';

const ENTRY = fileURLToPath(new URL('../../skill-script-entry.mjs', import.meta.url));

function run(file, args, options = {}) {
  return new Promise((resolve) => {
    execFile(file, args, { windowsHide: true, ...options }, (error, stdout, stderr) => {
      resolve({ code: error ? error.code : 0, stdout, stderr });
    });
  });
}

const PROBE = [
  "import { resolve } from 'node:path';",
  "import { pathToFileURL } from 'node:url';",
  'console.log(JSON.stringify({',
  '  args: process.argv.slice(2),',
  '  main: import.meta.url === pathToFileURL(resolve(process.argv[1])).href,',
  "  electronMode: 'ELECTRON_RUN_AS_NODE' in process.env,",
  "  argvEnv: 'MIXDOG_SKILL_ARGV' in process.env,",
  '}));',
  'process.exitCode = 7;',
].join('\n');

const PS_ARGS = [
  'missing&ver',
  'a|b',
  'x;y',
  '$(whoami)',
  '%PATH%',
  '!x!',
  "it's",
  'say "hi"',
  'üñí 한글',
  'two words',
  '',
  'trailing\\',
];

test('the argument hand-over survives every argument shape', () => {
  assert.equal(decodeSkillArgv(undefined), null);
  assert.equal(decodeSkillArgv('other'), null);
  assert.deepEqual(decodeSkillArgv('mixdog1'), []);
  assert.deepEqual(decodeSkillArgv('mixdog1,'), ['']);
  assert.deepEqual(decodeSkillArgv('mixdog1,,'), ['', '']);
  const encoded = `mixdog1${PS_ARGS.map((arg) => `,${Buffer.from(arg).toString('base64')}`).join('')}`;
  assert.deepEqual(decodeSkillArgv(encoded), PS_ARGS);
});

test('the bootstrap rewrites argv, removes node mode, and preserves exit codes', async () => {
  const root = mkdtempSync(join(tmpdir(), 'mixdog skill entry '));
  try {
    const script = join(root, 'probe.mjs');
    writeFileSync(script, PROBE);
    const env = { ...process.env, ELECTRON_RUN_AS_NODE: '1' };
    const ok = await run(process.execPath, [ENTRY, 'probe.mjs', '--flag', ''], { cwd: root, env });
    assert.equal(ok.code, 7, ok.stderr);
    assert.deepEqual(JSON.parse(ok.stdout), { args: ['--flag', ''], main: true, electronMode: false, argvEnv: false });

    // argv in the environment (the PowerShell function) only counts when the
    // command line carries none, and never reaches the script.
    const handed = `mixdog1,${Buffer.from('probe.mjs').toString('base64')},${Buffer.from('a&b').toString('base64')},`;
    const viaEnv = await run(process.execPath, [ENTRY], { cwd: root, env: { ...env, MIXDOG_SKILL_ARGV: handed } });
    assert.equal(viaEnv.code, 7, viaEnv.stderr);
    assert.deepEqual(JSON.parse(viaEnv.stdout), { args: ['a&b', ''], main: true, electronMode: false, argvEnv: false });
    const both = await run(process.execPath, [ENTRY, 'probe.mjs', 'cli'], {
      cwd: root,
      env: { ...env, MIXDOG_SKILL_ARGV: handed },
    });
    assert.deepEqual(JSON.parse(both.stdout).args, ['cli']);

    const usage = await run(process.execPath, [ENTRY], { cwd: root, env });
    assert.equal(usage.code, 2);
    assert.match(usage.stderr, /Usage:/);

    const missing = await run(process.execPath, [ENTRY, 'missing.mjs'], { cwd: root, env });
    assert.equal(missing.code, 1);
    assert.match(missing.stderr, /missing\.mjs/);

    writeFileSync(join(root, 'throws.mjs'), "throw new Error('boom');");
    const thrown = await run(process.execPath, [ENTRY, 'throws.mjs'], { cwd: root, env });
    assert.equal(thrown.code, 1);
    assert.match(thrown.stderr, /boom/);
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
});
