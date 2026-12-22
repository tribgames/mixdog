import assert from 'node:assert/strict';
import { execFile } from 'node:child_process';
import { copyFile, mkdir, mkdtemp, rm, writeFile } from 'node:fs/promises';
import { createRequire } from 'node:module';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { promisify } from 'node:util';
import test from 'node:test';

import electron from 'electron';
import { build } from 'esbuild';

const require = createRequire(import.meta.url);

async function runFixture() {
  const directory = await mkdtemp(join(tmpdir(), 'mixdog-card-kinds-'));
  try {
    // As the built app lays it out: the vendor scripts beside the main bundle.
    const out = join(directory, 'out', 'main');
    await mkdir(join(out, 'assets'), { recursive: true });
    await copyFile(require.resolve('mermaid/dist/mermaid.min.js'), join(out, 'assets', 'mermaid.min.js'));
    await copyFile(require.resolve('echarts/dist/echarts.min.js'), join(out, 'assets', 'echarts.min.js'));
    await writeFile(join(directory, 'package.json'), '{"type":"module"}');
    const main = join(out, 'index.js');
    const { outputFiles } = await build({
      entryPoints: [fileURLToPath(new URL('./test-fixtures/card-kinds.ts', import.meta.url))],
      bundle: true,
      platform: 'node',
      format: 'esm',
      external: ['electron'],
      banner: {
        js: "import { createRequire as fixtureRequire } from 'node:module';const require = fixtureRequire(import.meta.url);",
      },
      write: false,
    });
    await writeFile(main, outputFiles[0].contents);
    const env = { ...process.env, CARD_KINDS_DIRECTORY: directory };
    delete env.ELECTRON_RUN_AS_NODE;
    const run = await promisify(execFile)(electron, [main], {
      env,
      windowsHide: true,
      timeout: 170_000,
      maxBuffer: 8 * 1024 * 1024,
    }).catch((error) => error);
    const stdout = String(run.stdout ?? '');
    const evidence = `\n--- stdout ---\n${stdout.slice(-4000)}\n--- stderr ---\n${String(run.stderr ?? '').slice(-8000)}`;
    assert.ok(!(run instanceof Error), `fixture failed: ${String(run.message).split('\n')[0]}${evidence}`);
    const marker = stdout.split('CARD_KINDS_RESULT ')[1];
    assert.ok(marker, `fixture exited without a CARD_KINDS_RESULT marker${evidence}`);
    return JSON.parse(marker.split('\n')[0]);
  } finally {
    await rm(directory, { recursive: true, force: true });
  }
}

test('a card of every kind gets its picture after the conversation was released from memory', {
  // Like the lane's other suites: the Linux CI lanes have no display server.
  timeout: 180_000,
  skip: process.platform !== 'win32' && 'Windows only',
}, async () => {
  const { released, cards, failed, warnings } = await runFixture();
  const evidence = JSON.stringify(warnings);
  const kinds = ['split', 'mermaid', 'svg', 'chart', 'html', 'markdown', 'image', 'pdf'];
  assert.equal(released, true);
  assert.deepEqual(cards, Object.fromEntries(kinds.map((kind) => [kind, 'drawn'])), evidence);
  assert.deepEqual(failed, ['mermaid: nothing, 1 warning', 'html: nothing, 1 warning'], evidence);
});
