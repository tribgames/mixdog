import '../../../scripts/lib/isolated-test-env.mjs';
import assert from 'node:assert/strict';
import { execFile } from 'node:child_process';
import { mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import test from 'node:test';
import { fileURLToPath } from 'node:url';

import { archiveRootOf, canonicalSkillScriptPath, decodeSkillArgv } from './skill-script-runtime.mjs';

const ENTRY = fileURLToPath(new URL('../../skill-script-entry.mjs', import.meta.url));
const identity = (value) => value;
const SCRIPT = 'src/defaults/skills/pptx/scripts/qc-pages.mjs';

test('a built-in script under the sidecar maps back into the archive that holds the package (Windows)', () => {
  const packageRoot = 'C:\\Program Files\\Mixdog\\resources\\runtime.asar\\node_modules\\mixdog';
  const options = { packageRoot, platform: 'win32', cwd: 'C:\\Work', realpath: identity };
  const expected = `C:\\Program Files\\Mixdog\\resources\\runtime.asar\\node_modules\\mixdog\\${SCRIPT.replaceAll('/', '\\')}`;
  assert.equal(
    canonicalSkillScriptPath(
      `C:/Program Files/Mixdog/resources/runtime.asar.unpacked/node_modules/mixdog/${SCRIPT}`,
      options
    ),
    expected
  );
  // Drive and folder case differ between what the model typed and the package.
  assert.equal(
    canonicalSkillScriptPath(
      `c:\\program files\\mixdog\\resources\\runtime.asar.unpacked\\node_modules\\mixdog\\${SCRIPT}`,
      options
    ),
    expected
  );
  // Already canonical, or not under this archive's sidecar: unchanged.
  assert.equal(canonicalSkillScriptPath(expected, options), expected);
  assert.equal(
    canonicalSkillScriptPath('D:\\Other\\runtime.asar.unpacked\\x.mjs', options),
    'D:\\Other\\runtime.asar.unpacked\\x.mjs'
  );
  assert.equal(canonicalSkillScriptPath('scripts\\x.mjs', options), 'C:\\Work\\scripts\\x.mjs');
});

test('a built-in script under the sidecar maps back into the archive (POSIX)', () => {
  const packageRoot = '/Applications/Mixdog.app/Contents/Resources/runtime.asar/node_modules/mixdog';
  const options = { packageRoot, platform: 'darwin', cwd: '/work', realpath: identity };
  assert.equal(
    canonicalSkillScriptPath(
      `/Applications/Mixdog.app/Contents/Resources/runtime.asar.unpacked/node_modules/mixdog/${SCRIPT}`,
      options
    ),
    `${packageRoot}/${SCRIPT}`
  );
  // POSIX paths are case-sensitive: a different case is a different file.
  const other = `/applications/Mixdog.app/Contents/Resources/runtime.asar.unpacked/node_modules/mixdog/${SCRIPT}`;
  assert.equal(canonicalSkillScriptPath(other, options), other);
});

test('source trees and npm installs keep the real script path', () => {
  assert.equal(
    canonicalSkillScriptPath(SCRIPT, {
      packageRoot: 'C:\\Project\\sample',
      platform: 'win32',
      cwd: 'C:\\Project\\sample',
      realpath: identity,
    }),
    `C:\\Project\\sample\\${SCRIPT.replaceAll('/', '\\')}`
  );
  const npmRoot = '/usr/lib/node_modules/mixdog';
  // Even a path that looks like some other app's sidecar is left alone.
  const lookalike = `/opt/Other/resources/runtime.asar.unpacked/node_modules/mixdog/${SCRIPT}`;
  assert.equal(
    canonicalSkillScriptPath(lookalike, { packageRoot: npmRoot, platform: 'linux', cwd: '/', realpath: identity }),
    lookalike
  );
  // Symlinks resolve, as the ESM loader resolves them for import.meta.url.
  const linked = canonicalSkillScriptPath('/usr/bin/mixdog-link/x.mjs', {
    packageRoot: npmRoot,
    platform: 'linux',
    cwd: '/',
    realpath: (value) => value.replace('/usr/bin/mixdog-link', npmRoot),
  });
  assert.equal(linked, `${npmRoot}/x.mjs`);
  assert.equal(archiveRootOf(npmRoot, 'linux'), null);
  assert.equal(archiveRootOf('/srv/my-runtime.asar/x', 'linux'), null);
  assert.equal(archiveRootOf('C:/R/runtime.asar/node_modules', 'win32'), 'C:\\R\\runtime.asar');
});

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
