import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { fileURLToPath } from 'node:url';
import test from 'node:test';

import { applyPassEnv } from './dev-isolated.mjs';

test('applyPassEnv keeps named variables and refuses isolation-owned ones', () => {
  const env = { MIXDOG_DATA_DIR: '/inst/data' };
  const parent = { MIXDOG_DIAGNOSTICS: '1', MIXDOG_DATA_DIR: '/shared' };
  applyPassEnv(env, ['MIXDOG_DIAGNOSTICS', 'MIXDOG_UNSET'], parent);
  assert.equal(env.MIXDOG_DIAGNOSTICS, '1');
  assert.equal('MIXDOG_UNSET' in env, false);
  assert.throws(() => applyPassEnv(env, ['MIXDOG_DATA_DIR'], parent), /isolation/);
  assert.equal(env.MIXDOG_DATA_DIR, '/inst/data');
});

test('a packaged core never receives the test hooks; a dev core does', () => {
  // local-core.ts is TypeScript: a child process with the desktop's own loader evaluates it.
  const desktopDir = fileURLToPath(new URL('..', import.meta.url));
  const script = `
    const { coreEnvironment } = await import('./src/main/protocol/local-core.ts');
    const base = { MIXDOGD_TEST_HOOKS: '1', MIXDOG_DEV_COMPUTER_RUN: '1', MIXDOG_DIAGNOSTICS: '1' };
    console.log(JSON.stringify({
      packaged: coreEnvironment(true, '/res', '/user', base),
      dev: coreEnvironment(false, '/res', '/user', base) === base,
    }));`;
  const out = execFileSync(
    process.execPath,
    ['--import', './scripts/test-env.mjs', '--import', './scripts/test-tsx.mjs', '--input-type=module', '-e', script],
    { cwd: desktopDir, encoding: 'utf8' }
  );
  const { packaged, dev } = JSON.parse(out.trim().split(/\r?\n/).pop());
  assert.equal('MIXDOGD_TEST_HOOKS' in packaged, false);
  assert.equal('MIXDOG_DEV_COMPUTER_RUN' in packaged, false);
  assert.equal(packaged.MIXDOG_DIAGNOSTICS, '1');
  assert.equal(dev, true);
});
