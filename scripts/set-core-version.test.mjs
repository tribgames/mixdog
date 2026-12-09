import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { mkdir, mkdtemp, readFile, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import test from 'node:test';
import { fileURLToPath } from 'node:url';

import { workspaceVersion } from './check-release-version.mjs';
import { CORE_VERSION_LOCKS, setCoreVersion } from './set-core-version.mjs';

const VERSION_BEARING_BINARIES = ['mixdog-cli', 'mixdog-entry'];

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
  const member = new RegExp(`name = "mixdog-[^"]+"\\r?\\nversion = "${version.replaceAll('.', '\\.')}"\\r?\\n(?!source = )`);
  const tracked = execFileSync('git', ['ls-files', '*Cargo.lock'], { cwd: root, encoding: 'utf8' }).split('\n').filter(Boolean);
  const carrying = [];
  for (const path of tracked) if (member.test(await readFile(join(root, path), 'utf8'))) carrying.push(path);
  assert.deepEqual(carrying.sort(), [...CORE_VERSION_LOCKS].sort());
  const deploy = await readFile(join(root, '.github/workflows/deploy.yml'), 'utf8');
  const staged = /git add package\.json[\s\S]*?\n\s*if ! git diff --cached/.exec(deploy)[0];
  for (const path of CORE_VERSION_LOCKS) assert.ok(staged.includes(path), `${path} is in the release commit`);
});

test('a version that is not strict non-zero MAJOR.MINOR.PATCH changes nothing', async () => {
  const root = await tree();
  await assert.rejects(setCoreVersion('1.4', root), /strict/);
  await assert.rejects(setCoreVersion('0.0.0', root), /strict/);
  assert.equal(await readFile(join(root, 'native/core/Cargo.toml'), 'utf8'), MANIFEST);
});

test('only the version-bearing binaries inherit the workspace version, and pinned crates never read CARGO_PKG_VERSION', async () => {
  const root = fileURLToPath(new URL('..', import.meta.url));
  const lock = await readFile(join(root, 'native/core/Cargo.lock'), 'utf8');
  const version = await workspaceVersion(join(root, 'native/core/Cargo.toml'));
  const members = [
    ...lock.matchAll(
      new RegExp(`name = "(mixdog-[^"]+)"\\r?\\nversion = "${version.replaceAll('.', '\\.')}"\\r?\\n(?!source = )`, 'g')
    ),
  ].map((match) => match[1]);
  assert.deepEqual(members.sort(), [...VERSION_BEARING_BINARIES].sort());

  const manifests = execFileSync('git', ['ls-files', 'native/core/crates/*/Cargo.toml', 'native/core/crates/*/*/Cargo.toml'], {
    cwd: root,
    encoding: 'utf8',
  })
    .split('\n')
    .filter(Boolean);
  const inheriting = [];
  const pinnedCrateDirs = [];
  for (const rel of manifests) {
    const text = await readFile(join(root, rel), 'utf8');
    if (/^\s*version\.workspace\s*=\s*true\b/m.test(text)) {
      inheriting.push(rel);
    } else if (/^\s*version\s*=\s*"0\.0\.0"/m.test(text)) {
      pinnedCrateDirs.push(rel.replace(/\/Cargo\.toml$/, ''));
    }
  }
  assert.deepEqual(
    inheriting.sort(),
    VERSION_BEARING_BINARIES.map((crate) => `native/core/crates/${crate}/Cargo.toml`).sort()
  );

  // Guard against any 0.0.0 library silently reading CARGO_PKG_VERSION or clap's compile-time version attribute.
  const rustFiles = execFileSync('git', ['ls-files', 'native/core/crates/*.rs'], { cwd: root, encoding: 'utf8' })
    .split('\n')
    .filter(Boolean);
  const offenders = [];
  for (const rel of rustFiles) {
    if (!pinnedCrateDirs.some((dir) => rel.startsWith(`${dir}/`))) continue;
    const text = await readFile(join(root, rel), 'utf8');
    const code = text
      .split(/\r?\n/)
      .map((line) => line.replace(/\/\/.*$/, ''))
      .join('\n');
    if (/\bCARGO_PKG_VERSION\b|\bcrate_version!\s*\(|#\[command\([^)]*\bversion\b/.test(code)) {
      offenders.push(rel);
    }
  }
  assert.deepEqual(offenders, [], `pinned 0.0.0 crates must read mixdog_rt::app_version(), not compile-time version: ${offenders.join(', ')}`);
});
