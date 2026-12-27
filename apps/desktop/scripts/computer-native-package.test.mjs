import assert from 'node:assert/strict';
import { execFile } from 'node:child_process';
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { readFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import test from 'node:test';
import { fileURLToPath } from 'node:url';
import { promisify } from 'node:util';

import { nativeBinaryRunsOn } from '../../../scripts/native-binary-arch.mjs';
import { verifyStagedResources } from './verify-staged-package.mjs';

const execFileAsync = promisify(execFile);
const text = (path) => readFile(new URL(path, import.meta.url), 'utf8');

/** The source of one top-level statement, which the tests below read or run. */
function statement(source, pattern, label) {
  const found = pattern.exec(source)?.[0];
  assert.ok(found, `${label} is no longer a top-level statement of its file`);
  return found;
}

test('electron-builder copies native-tools into the package and signs its executables', async () => {
  const builder = await text('../electron-builder.yml');
  assert.match(builder, /- from: \.runtime\/native-tools\r?\n\s+to: native-tools\r?\n/);
  // electron-builder signs every extra resource ending in .exe unless win.signExts negates it ("!.exe").
  const signExts = statement(builder, /^ {2}signExts:\r?\n(?: {4}- .*\r?\n)+/m, 'win.signExts');
  assert.doesNotMatch(signExts, /!/);
});

async function preparedRuntimeTarget() {
  try {
    return JSON.parse(await text('../.runtime/manifest.json')).target;
  } catch (error) {
    if (error?.code === 'ENOENT') return null;
    throw error;
  }
}

test('a prepared Windows runtime ships the helper for its architecture, which answers --version', async (t) => {
  const target = await preparedRuntimeTarget();
  if (!target?.startsWith('win32-')) {
    return t.skip(`no Windows runtime is prepared in this checkout (${target ?? 'none'})`);
  }
  const helper = fileURLToPath(new URL('../.runtime/native-tools/mixdog-computer.exe', import.meta.url));
  const image = await readFile(helper).catch((error) => {
    if (error?.code !== 'ENOENT') throw error;
    assert.fail(`the prepared ${target} runtime has no ${helper}; prepare it again (npm run prepare:runtime)`);
  });
  const arch = target.slice('win32-'.length);
  assert.ok(nativeBinaryRunsOn(image, arch), `${helper} does not run on ${target}`);
  if (process.platform !== 'win32' || !nativeBinaryRunsOn(image, process.arch)) {
    return t.skip(`a ${arch} helper does not run on ${process.platform}-${process.arch}`);
  }
  const version = /^version\s*=\s*"([^"]+)"/m.exec(await text('../../../native/mixdog-computer/Cargo.toml'))?.[1];
  const { stdout } = await execFileAsync(helper, ['--version'], { timeout: 10_000, windowsHide: true });
  assert.equal(stdout.trim(), `mixdog-computer ${version}`);
});

/** The smallest PE image header native-binary-arch reads: MZ, e_lfanew = 64, PE signature, COFF machine. */
function peImage(machine) {
  const image = Buffer.alloc(88);
  image.writeUInt16LE(0x5a4d, 0);
  image.writeUInt32LE(64, 60);
  image.writeUInt32LE(0x00004550, 64);
  image.writeUInt16LE(machine, 68);
  return image;
}

test('a staged Windows package without the helper for its architecture is refused by name', (t) => {
  const resources = mkdtempSync(join(tmpdir(), 'mixdog-helper-verify-'));
  t.after(() => rmSync(resources, { recursive: true, force: true }));
  mkdirSync(join(resources, 'core'));
  writeFileSync(join(resources, 'core', 'mixdogd.exe'), peImage(0x8664));
  writeFileSync(join(resources, 'core', 'mixdog-askpass.exe'), 'askpass');
  const verify = () => verifyStagedResources({ resources, platform: 'win32', arch: 'x64', deleted: new Set() });
  assert.throws(verify, /the Computer Use helper .*mixdog-computer\.exe is not in the package/);

  mkdirSync(join(resources, 'native-tools'));
  writeFileSync(join(resources, 'native-tools', 'mixdog-computer.exe'), peImage(0xaa64));
  assert.throws(verify, /the Computer Use helper .*mixdog-computer\.exe does not run on win32-x64/);

  writeFileSync(join(resources, 'native-tools', 'mixdog-computer.exe'), peImage(0x8664));
  assert.throws(verify, (error) => !/Computer Use helper/.test(error.message), 'a matching helper passes its check');
});
