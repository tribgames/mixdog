import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { mkdir, mkdtemp, readFile, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import test from 'node:test';
import { fileURLToPath } from 'node:url';

import { workspaceVersion } from './check-release-version.mjs';
import { CORE_VERSION_LOCKS, setCoreVersion } from './set-core-version.mjs';

const MANIFEST =
  '[workspace]\nmembers = ["crates/a"]\n\n[workspace.package]\nversion = "1.4.5" # == root package.json version\nedition = "2024"\n\n[workspace.dependencies]\nserde = { version = "1.4.5" }\n';
const LOCK = [
  'version = 4',
  '',
  '[[package]]',
  'name = "mixdog-a"',
  'version = "1.4.5"',
  'dependencies = [',
  ' "mixdog-lib",',
  ' "serde",',
  ']',
  '',
  '[[package]]',
  'name = "mixdog-lib"',
  'version = "0.0.0"',
  '',
  '[[package]]',
  'name = "serde"',
  'version = "1.4.5"',
  'source = "registry+https://github.com/rust-lang/crates.io-index"',
  'checksum = "00"',
  '',
  '[[package]]',
  'name = "mixdog-workspace-hack"',
  'version = "0.1.0"',
  '',
].join('\n');

async function tree() {
  const root = await mkdtemp(join(tmpdir(), 'core-version-'));
  await mkdir(join(root, 'native/core'), { recursive: true });
  await writeFile(join(root, 'native/core/Cargo.toml'), MANIFEST);
  await writeFile(join(root, 'native/core/Cargo.lock'), LOCK);
  return root;
}

test('the workspace version and the workspace-versioned binaries of Cargo.lock move; pinned libraries and registry crates stay', async () => {
  const root = await tree();
  assert.deepEqual(await setCoreVersion('1.4.6', root), { from: '1.4.5', lockEntries: 1 });
  assert.equal(await workspaceVersion(join(root, 'native/core/Cargo.toml')), '1.4.6');
  const manifest = await readFile(join(root, 'native/core/Cargo.toml'), 'utf8');
  assert.match(manifest, /serde = \{ version = "1\.4\.5" \}/);
  assert.match(manifest, /version = "1\.4\.6" # == root package\.json version/);
  const lock = await readFile(join(root, 'native/core/Cargo.lock'), 'utf8');
  assert.match(lock, /name = "mixdog-a"\nversion = "1\.4\.6"/);
  assert.match(lock, /name = "mixdog-lib"\nversion = "0\.0\.0"/);
  assert.match(lock, /name = "serde"\nversion = "1\.4\.5"\nsource/);
  assert.match(lock, /name = "mixdog-workspace-hack"\nversion = "0\.1\.0"/);
});

// The 1.5.1 release stopped in its gate: mixdog-spawn's lock still named the core crates at 1.5.0, and its `--locked` build
// refused the release commit.
test('every tracked lock that carries workspace crates is one the release moves, and the release commits it', async () => {
  const root = fileURLToPath(new URL('..', import.meta.url));
  const version = await workspaceVersion(join(root, 'native/core/Cargo.toml'));
  const member = new RegExp(
    `name = "mixdog-[^"]+"\\r?\\nversion = "${version.replaceAll('.', '\\.')}"\\r?\\n(?!source = )`
  );
  const tracked = execFileSync('git', ['ls-files', '*Cargo.lock'], { cwd: root, encoding: 'utf8' })
    .split('\n')
    .filter(Boolean);
  const carrying = [];
  for (const path of tracked) if (member.test(await readFile(join(root, path), 'utf8'))) carrying.push(path);
  assert.deepEqual(carrying.sort(), [...CORE_VERSION_LOCKS].sort());
  const deploy = await readFile(join(root, '.github/workflows/deploy.yml'), 'utf8');
  const staged = /git add package\.json[\s\S]*?\n\s*if ! git diff --cached/.exec(deploy)[0];
  for (const path of CORE_VERSION_LOCKS) assert.ok(staged.includes(path), `${path} is in the release commit`);
});
