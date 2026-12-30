import assert from 'node:assert/strict';
import { execFile, execFileSync } from 'node:child_process';
import { mkdir, mkdtemp, readdir, readFile, rm, stat, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { dirname, join, sep } from 'node:path';
import test from 'node:test';
import { promisify } from 'node:util';

import {
  CORE_BINARIES,
  DEPLOY_BUILD_ENV,
  exeName,
  lookupArtifact,
  placePrivateInputs,
  prepareWorktree,
  storeArtifact,
} from './deploy-core-artifact.mjs';

const git = (cwd, ...args) => execFileSync('git', ['-C', cwd, ...args], { encoding: 'utf8' }).trim();
const CLIENT = 'src/runtime/shared/google-oauth-client.generated.json';
const env = { CARGO_HOME: join(tmpdir(), 'mixdog-no-cargo-home') };
// What `rustc -vV` answered for the fixture's pin (the pin names a toolchain this PC does not have).
const toolchain = 'rustc 1.99.1 (aaaaaaaaa 2099-01-01)\nhost: x86_64-pc-windows-msvc';

async function put(root, rel, text) {
  const path = join(root, ...rel.split('/'));
  await mkdir(dirname(path), { recursive: true });
  await writeFile(path, text);
}

/** A repository with a workspace, a vendored crate, a crate beside it, an include_str! target and renderer code. */
async function fixture(t) {
  const base = await mkdtemp(join(tmpdir(), 'mixdog-core-artifact-'));
  t.after(() => rm(base, { recursive: true, force: true }));
  const repo = join(base, 'repo');
  await mkdir(repo);
  git(repo, 'init', '-q');
  git(repo, 'config', 'user.email', 't@example.invalid');
  git(repo, 'config', 'user.name', 't');
  git(repo, 'config', 'core.autocrlf', 'false');
  await put(repo, '.gitignore', `target/\n${CLIENT}\n`);
  await put(repo, 'rust-toolchain.toml', '[toolchain]\nchannel = "1.99.1"\n');
  await put(repo, 'native/core/Cargo.toml', '[workspace]\n');
  await put(repo, 'native/core/crates/cli/src/main.rs', 'fn main() {}\n');
  await put(repo, 'native/core/vendor/regress/src/lib.rs', '// vendored\n');
  await put(repo, 'native/mixdog-spawn/src/lib.rs', '// beside the workspace\n');
  await put(repo, 'src/defaults/agents.json', '{}\n');
  await put(repo, 'apps/desktop/src/renderer/view.tsx', 'export {};\n');
  git(repo, 'add', '-A');
  git(repo, 'commit', '-q', '-m', 'base');
  return {
    base,
    repo,
    worktree: join(base, 'deploy', 'wt'),
    store: join(base, 'deploy', 'store'),
    target: join(base, 'target'),
  };
}

/** A commit of the repository's HEAD with `files` changed, made as the snapshot makes one: the working tree is untouched. */
function commitWith(repo, files) {
  const index = join(repo, '.git', `snapshot-index-${Math.random().toString(16).slice(2)}`);
  const run = (args, input) =>
    execFileSync('git', ['-C', repo, ...args], {
      encoding: 'utf8',
      env: { ...process.env, GIT_INDEX_FILE: index },
      input,
    }).trim();
  run(['read-tree', 'HEAD']);
  for (const [rel, text] of Object.entries(files)) {
    const blob = run(['hash-object', '-w', '--stdin'], text);
    run(['update-index', '--add', '--cacheinfo', `100644,${blob},${rel}`]);
  }
  const tree = run(['write-tree']);
  return run(['commit-tree', tree, '-p', 'HEAD', '-m', 'snapshot']);
}

/** What cargo leaves after building the worktree: the two programs, their dep-info, a build script's declared variable,
 *  and the JSON artifact messages naming the programs (returned). */
async function fakeBuild({ target, worktree }, bytes = 'mixdogd-bytes', { triple = '' } = {}) {
  const dir = triple ? join(target, triple, 'release-local') : join(target, 'release-local');
  await mkdir(join(dir, 'build', 'cc-1'), { recursive: true });
  await writeFile(join(dir, 'build', 'cc-1', 'output'), 'cargo:rerun-if-env-changed=CFLAGS\n');
  await writeFile(join(dir, exeName('mixdogd')), bytes);
  await writeFile(join(dir, exeName('mixdog-askpass')), 'askpass-bytes');
  const read = [
    join(worktree, 'native', 'core', 'crates', 'cli', 'src', 'main.rs'),
    [worktree, 'native', 'core', 'crates', 'cli', '..', '..', '..', 'mixdog-spawn', 'src', 'lib.rs'].join(sep),
    [worktree, 'native', 'core', 'crates', 'cli', '..', '..', '..', '..', 'src', 'defaults', 'agents.json'].join(sep),
    join(target, 'release-local', 'build', 'out', 'generated.rs'),
  ];
  await writeFile(
    join(dir, 'mixdogd.d'),
    `${join(dir, exeName('mixdogd'))}: ${read.map((p) => p.replaceAll(' ', '\\ ')).join(' ')}\n`
  );
  await writeFile(join(dir, 'mixdog-askpass.d'), `${join(dir, exeName('mixdog-askpass'))}: ${read[0]}\n`);
  return CORE_BINARIES.map((name) =>
    JSON.stringify({
      reason: 'compiler-artifact',
      target: { kind: ['bin'], name },
      fresh: false,
      executable: join(dir, exeName(name)),
    })
  ).join('\n');
}

async function buildAndStore(f, commit, buildEnv = env) {
  await prepareWorktree({ repo: f.repo, worktree: f.worktree, commit });
  const messages = await fakeBuild(f);
  return storeArtifact({
    worktree: f.worktree,
    commit,
    targetDir: f.target,
    messages,
    store: f.store,
    env: buildEnv,
    toolchain,
  });
}

const lookup = (f, commit, options = {}) =>
  lookupArtifact({ repo: f.repo, commit, store: f.store, env, toolchain, ...options });

/** Who each of `paths` lets in (SIDs), whether that list is its own rather than inherited, and this user's SID. */
function accessOf(paths) {
  const list = paths.map((path) => `'${path.replaceAll("'", "''")}'`).join(', ');
  return JSON.parse(
    execFileSync(
      'pwsh',
      [
        '-NoProfile',
        '-NonInteractive',
        '-Command',
        `@{ me = [Security.Principal.WindowsIdentity]::GetCurrent().User.Value; rows = @(foreach ($p in @(${list})) { $a = Get-Acl -LiteralPath $p; [pscustomobject]@{ path = $p; protected = $a.AreAccessRulesProtected; who = @($a.Access | ForEach-Object { $_.IdentityReference.Translate([Security.Principal.SecurityIdentifier]).Value } | Sort-Object -Unique) } }) } | ConvertTo-Json -Compress -Depth 4`,
      ],
      { encoding: 'utf8', windowsHide: true }
    )
  );
}

test('the build reads its copy of the OAuth client, which no other person could open at any moment of its writing', {
  skip: process.platform !== 'win32' && 'Windows access lists',
}, async (t) => {
  const f = await fixture(t);
  const client = '{"clientId":"x.apps.googleusercontent.com","clientSecret":"never-in-git"}\n';
  await put(f.repo, CLIENT, client);
  const files = async () => {
    const found = [];
    for (const rel of await readdir(f.worktree, { recursive: true })) {
      if ((await stat(join(f.worktree, rel))).isFile()) found.push(join(f.worktree, rel));
    }
    return found;
  };
  // Every access change the placement makes, the files it made by then are looked at first: a handle opened on one
  // while it let others in would keep that access past the change.
  const seen = [];
  const run = async (file, args, options) => {
    const made = await files();
    if (made.length) seen.push(...accessOf(made).rows);
    return promisify(execFile)(file, args, options);
  };
  await placePrivateInputs({ from: f.repo, worktree: f.worktree, run });
  const copy = join(f.worktree, ...CLIENT.split('/'));
  assert.equal(await readFile(copy, 'utf8'), client);
  const { me, rows } = accessOf([copy]);
  assert.ok(seen.length, 'the copy was looked at while its access was set');
  // The system and its administrators read every file anyway; a folder whose parent hands nothing down names them.
  const others = (who) => [who].flat().filter((sid) => ![me, 'S-1-5-18', 'S-1-5-32-544'].includes(sid));
  for (const row of seen) assert.deepEqual(others(row.who), [], `${row.path} existed letting in ${row.who}`);
  assert.equal(rows[0].protected, true, 'its access is its own: a change to the build folder does not reach it');
  assert.deepEqual([rows[0].who].flat(), [me]);
  assert.deepEqual(await files(), [copy], 'nothing else of the placement is left');
});

test('the stored programs are the ones cargo reported writing, never an older one left in the warm target', async (t) => {
  const f = await fixture(t);
  const commit = git(f.repo, 'rev-parse', 'HEAD');
  await prepareWorktree({ repo: f.repo, worktree: f.worktree, commit });
  await fakeBuild(f, 'old-host-build');
  const messages = await fakeBuild(f, 'this-build', { triple: 'x86_64-pc-windows-msvc' });
  const stored = await storeArtifact({
    worktree: f.worktree,
    commit,
    targetDir: f.target,
    messages,
    store: f.store,
    env,
    toolchain,
  });
  assert.equal(await readFile(join(stored.dir, exeName('mixdogd')), 'utf8'), 'this-build');
  await assert.rejects(
    storeArtifact({ worktree: f.worktree, commit, targetDir: f.target, messages: '', store: f.store, env, toolchain }),
    /reported no mixdogd, mixdog-askpass/
  );
});

test('a change to a vendored crate, a crate beside the workspace or an include_str! target is a new core', async (t) => {
  const f = await fixture(t);
  await buildAndStore(f, git(f.repo, 'rev-parse', 'HEAD'));
  const noCompiler = { ...env, RUSTC: join(f.base, 'not-installed') };
  for (const [rel, text] of [
    ['native/core/vendor/regress/src/lib.rs', '// patched\n'],
    ['native/mixdog-spawn/src/lib.rs', '// edited\n'],
    ['src/defaults/agents.json', '{"a":1}\n'],
    ['rust-toolchain.toml', '[toolchain]\nchannel = "1.99.2"\n'],
  ]) {
    const commit = commitWith(f.repo, { [rel]: text });
    assert.equal(await lookup(f, commit), null, rel);
    assert.equal(
      await lookup(f, commit, { toolchain: null, env: noCompiler }),
      null,
      `${rel} rules out reuse before probing rustc`
    );
  }
});

test('a stored core whose bytes changed afterwards is refused, not installed', async (t) => {
  const f = await fixture(t);
  const commit = git(f.repo, 'rev-parse', 'HEAD');
  const stored = await buildAndStore(f, commit);
  await writeFile(join(stored.dir, exeName('mixdogd')), 'replaced');
  await assert.rejects(lookup(f, commit), /not the file its artifact recorded/);
});

test("a deploy takes no core built without the statistics' address, and finds the one it built again", async (t) => {
  const f = await fixture(t);
  const commit = git(f.repo, 'rev-parse', 'HEAD');
  const deploys = { env: { ...env, ...DEPLOY_BUILD_ENV } };
  const plain = await buildAndStore(f, commit);
  assert.equal(await lookup(f, commit, deploys), null);
  const deployed = await buildAndStore(f, commit, deploys.env);
  assert.notEqual(deployed.dir, plain.dir);
  assert.equal((await lookup(f, commit, deploys))?.dir, deployed.dir);
  assert.equal((await lookup(f, commit))?.dir, plain.dir);
});

const { MIXDOG_STATS_RELEASE: _own, ...parentEnv } = process.env;
