import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { cpSync, mkdirSync, readFileSync, mkdtempSync, rmSync, symlinkSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import test from 'node:test';
import { fileURLToPath } from 'node:url';

const root = fileURLToPath(new URL('../', import.meta.url));
const FILES = [
  'scripts/gen-session-method-args.mjs',
  'packages/protocol/src/index.ts',
  'packages/protocol-client/src/actions/action-namespaces.mjs',
  'packages/protocol-client/src/actions/method-args.generated.mjs',
  'packages/protocol-client/src/actions/method-args.generated.d.mts',
];

function tempTree() {
  const dir = mkdtempSync(join(tmpdir(), 'gen-method-args-'));
  for (const file of FILES) {
    mkdirSync(join(dir, file, '..'), { recursive: true });
    cpSync(join(root, file), join(dir, file));
  }
  return dir;
}

const run = (dir, expectedStatus, ...args) => {
  const result = spawnSync(process.execPath, [join(dir, 'scripts/gen-session-method-args.mjs'), ...args], {
    encoding: 'utf8',
  });
  assert.ifError(result.error);
  assert.equal(result.status, expectedStatus, result.stdout + result.stderr);
};

test('--check passes on the committed files and drifts when the protocol changes', () => {
  const dir = tempTree();
  try {
    run(dir, 0, '--check');
    const declaration = join(dir, 'packages/protocol-client/src/actions/method-args.generated.d.mts');
    writeFileSync(declaration, readFileSync(declaration, 'utf8').replaceAll('\r\n', '\n'));
    run(dir, 0, '--check');
    // macOS temp paths can enter through /var while ESM resolves /private/var.
    const alias = join(dir, 'packages-alias');
    symlinkSync(dir, alias, 'junction');
    const protocol = join(dir, 'packages/protocol/src/index.ts');
    const text = readFileSync(protocol, 'utf8');
    const changed = text.replace(
      /^(export type AccountAuthenticateProviderParams = \{[^\r\n]*) \};$/m,
      '$1 extra?: string, };'
    );
    assert.notEqual(changed, text, 'the exposed authentication method was changed');
    writeFileSync(protocol, changed);
    run(alias, 1, '--check');
    run(alias, 0);
    run(dir, 0, '--check');
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});
