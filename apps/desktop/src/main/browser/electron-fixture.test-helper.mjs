import assert from 'node:assert/strict';
import { execFile } from 'node:child_process';
import { mkdir, writeFile } from 'node:fs/promises';
import { createRequire } from 'node:module';
import { join } from 'node:path';
import { promisify } from 'node:util';

import electron from 'electron';

import { electronProcessEnv } from '../../../scripts/electron-harness.mjs';

/** Runs the bundled fixture `app` and returns the JSON it prints after `<name>_RESULT `. */
export async function runElectronFixture(app, name, env) {
  const run = await promisify(execFile)(electron, [app], {
    env: electronProcessEnv(env),
    windowsHide: true,
    timeout: 60_000,
    maxBuffer: 8 * 1024 * 1024,
  }).catch((error) => error);
  const stdout = String(run.stdout ?? '');
  const evidence = `\n--- stdout ---\n${stdout.slice(-4000)}\n--- stderr ---\n${String(run.stderr ?? '').slice(-8000)}`;
  assert.ok(!(run instanceof Error), `fixture failed: ${String(run.message).split('\n')[0]}${evidence}`);
  const marker = stdout.split(`${name}_RESULT `)[1];
  assert.ok(marker, `fixture exited without a ${name}_RESULT marker${evidence}`);
  return JSON.parse(marker.split('\n')[0]);
}

/** Whether the image worker, which resolves sharp from the bundle's own folder, finds it in `directory`. */
export async function placeSharp(directory, available = true) {
  await mkdir(join(directory, 'node_modules/sharp'), { recursive: true });
  const real = JSON.stringify(createRequire(import.meta.url).resolve('sharp'));
  await writeFile(
    join(directory, 'node_modules/sharp/index.js'),
    available ? `module.exports = require(${real});` : "throw new Error('no sharp here');"
  );
}
