import assert from 'node:assert/strict';
import { test } from 'node:test';

import { loginShellOverrides, readLoginShellEnvironment, withHomebrewPath } from './login-shell-environment.ts';

test('the shell wins except for probe, Electron, and launcher-set MIXDOG values', () => {
  const inherited = {
    PATH: '/usr/bin',
    HOME: '/Users/me',
    MIXDOG_GRAPH_BIN: '/app/native-tools/mixdog-graph',
    ELECTRON_RUN_AS_NODE: '1',
  };
  const shell = {
    PATH: '/opt/homebrew/bin:/usr/bin',
    HOME: '/Users/me',
    OPENAI_API_KEY: 'sk-test',
    MIXDOG_GRAPH_BIN: '/elsewhere/mixdog-graph',
    MIXDOG_HOME: '/Users/me/.mixdog-alt',
    ELECTRON_RUN_AS_NODE: '0',
    SHLVL: '2',
    PWD: '/Users/me',
    DISABLE_AUTO_UPDATE: 'true',
  };
  assert.deepEqual(loginShellOverrides(inherited, shell), {
    PATH: '/opt/homebrew/bin:/usr/bin',
    OPENAI_API_KEY: 'sk-test',
    MIXDOG_HOME: '/Users/me/.mixdog-alt',
  });
});

test('the original PATH string is kept verbatim, empty components included', () => {
  const installed = (dir) => dir === '/opt/homebrew/bin';
  assert.deepEqual(withHomebrewPath(':/usr/bin::/bin:', installed), {
    path: ':/usr/bin::/bin::/opt/homebrew/bin',
    added: ['/opt/homebrew/bin'],
  });
  assert.deepEqual(
    withHomebrewPath('/usr/bin::/bin', () => false),
    { path: '/usr/bin::/bin', added: [] }
  );
  assert.deepEqual(withHomebrewPath('', installed), { path: '/opt/homebrew/bin', added: ['/opt/homebrew/bin'] });
});

test('a shell that cannot start is recorded and the next candidate is tried', async () => {
  const missing = ['/nonexistent/mixdog-shell-a', '/nonexistent/mixdog-shell-b'];
  const result = await readLoginShellEnvironment({ platform: 'linux', shells: missing });
  assert.equal(result.environment, null);
  assert.deepEqual(
    result.failures.map((failure) => failure.shell),
    missing
  );
  for (const failure of result.failures) assert.match(failure.reason, /ENOENT/);
});
