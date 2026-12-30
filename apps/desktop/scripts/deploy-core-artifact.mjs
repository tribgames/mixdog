// The core a local deploy installs: built from one frozen commit in a worktree only the deploy writes, and kept by
// what went into it, so a later deploy whose core inputs are the same installs the same verified bytes without cargo.
import { execFile, spawn } from 'node:child_process';
import { createHash } from 'node:crypto';
import { createReadStream, existsSync } from 'node:fs';
import { copyFile, mkdir, mkdtemp, readdir, readFile, rename, rm, writeFile } from 'node:fs/promises';
import { homedir } from 'node:os';
import { basename, dirname, join, relative, resolve, sep } from 'node:path';
import { pathToFileURL } from 'node:url';
import { promisify } from 'node:util';

const execFileAsync = promisify(execFile);

const ARTIFACT_SCHEMA = 2;
const CORE_PROFILE = 'release-local';
export const CORE_BINARIES = ['mixdogd', 'mixdog-askpass'];
/** Read by every core build whatever its sources include: the workspace (vendored crates, `.cargo` and the lock
 *  file among them) and the toolchain pin. The files a build reads outside these come from its dep-info. */
const CORE_ROOT_INPUTS = ['native/core', 'rust-toolchain.toml'];
/** Ignored files a core build reads: the OAuth client mixdog-mcp's build script embeds when the environment names none
 *  (its dep-info names only the folder it watches). They never enter a commit: the build worktree gets a copy only its
 *  user can read (placePrivateInputs), and the key one digest of their bytes (privateInputsDigest). */
export const PRIVATE_INPUTS = ['src/runtime/shared/google-oauth-client.generated.json'];
/** Environment that changes the bytes cargo writes: cargo's own settings (its target directory and job count only move
 *  or pace the build), the compiler it runs, and the variables build scripts read. A build adds every variable its build
 *  scripts declared (`rerun-if-env-changed`). */
const KEYED_ENV = [
  'RUSTFLAGS',
  'CARGO_ENCODED_RUSTFLAGS',
  'RUSTC',
  'RUSTC_WORKSPACE_WRAPPER',
  'RUSTUP_TOOLCHAIN',
  'MIXDOG_GOOGLE_OAUTH_CLIENT_ID',
  'MIXDOG_GOOGLE_OAUTH_CLIENT_SECRET',
  'MIXDOG_STATS_RELEASE',
];
/** What a deploy's core is built with beside the caller's environment: the address of the statistics' server, which
 *  only a release's programs have otherwise (mixdog-app-server-daemon `shared_stats`). */
export const DEPLOY_BUILD_ENV = { MIXDOG_STATS_RELEASE: '1' };
const KEYED_ENV_PREFIXES = ['CARGO_BUILD_', 'CARGO_PROFILE_', 'CARGO_TARGET_'];
const UNKEYED_ENV = new Set(['CARGO_TARGET_DIR', 'CARGO_BUILD_TARGET_DIR', 'CARGO_BUILD_JOBS']);
const TOOLCHAIN_FILES = ['rust-toolchain.toml', 'rust-toolchain'].flatMap((name) => [
  name,
  `native/${name}`,
  `native/core/${name}`,
]);
/** Checked for uncommitted edits when the deploy runs outside a snapshot, before any artifact names them. */
const CORE_INPUT_DIRS = ['native', 'src', 'apps/desktop/src/shared', 'apps/desktop/build'];
const BUILD_WORKTREE_NAME = 'mixdog-deploy-core';

export const exeName = (name, platform = process.platform) => (platform === 'win32' ? `${name}.exe` : name);

/** The one cargo invocation of a deploy: the two programs it installs, nothing else. */
function coreBuildArgs(profile = CORE_PROFILE) {
  return [
    'build',
    '--profile',
    profile,
    '--locked',
    '--message-format=json-render-diagnostics',
    '-p',
    'mixdog-cli',
    '--bin',
    'mixdogd',
    '-p',
    'mixdog-askpass',
    '--bin',
    'mixdog-askpass',
  ];
}

/** Where the deploy keeps its build worktree and its artifacts: beside the build gate (its volume holds the targets),
 *  or under the user's local data without one. The worktree's folder name is what the gate names its target after,
 *  so every deploy builds in the same warm target. */
function deployLocations({ gate = '', env = process.env } = {}) {
  let root;
  if (env.MIXDOG_DEPLOY_BUILD_ROOT) root = resolve(env.MIXDOG_DEPLOY_BUILD_ROOT);
  else if (gate) root = join(dirname(dirname(resolve(gate))), 'deploy');
  else root = join(env.LOCALAPPDATA || homedir(), 'mixdog-dev-deploy');
  return { root, worktree: join(root, BUILD_WORKTREE_NAME), store: join(root, 'core-artifacts') };
}

async function git(cwd, args) {
  const { stdout } = await execFileAsync('git', ['-C', cwd, ...args], {
    maxBuffer: 64 * 1024 * 1024,
    windowsHide: true,
  });
  return stdout;
}

function gitWithInput(cwd, args, input) {
  return new Promise((resolvePromise, reject) => {
    const child = spawn('git', ['-C', cwd, ...args], { stdio: ['pipe', 'pipe', 'pipe'], windowsHide: true });
    let out = '';
    let err = '';
    child.stdout.setEncoding('utf8').on('data', (chunk) => {
      out += chunk;
    });
    child.stderr.setEncoding('utf8').on('data', (chunk) => {
      err += chunk;
    });
    child.once('error', reject);
    child.once('close', (code) =>
      code === 0 ? resolvePromise(out) : reject(new Error(`git ${args[0]} exited ${code}: ${err.trim()}`))
    );
    child.stdin.end(input);
  });
}

function stableJson(value) {
  if (Array.isArray(value)) return `[${value.map(stableJson).join(',')}]`;
  if (value && typeof value === 'object') {
    return `{${Object.keys(value)
      .sort()
      .map((key) => `${JSON.stringify(key)}:${stableJson(value[key])}`)
      .join(',')}}`;
  }
  return JSON.stringify(value);
}

const sha256 = (data) => createHash('sha256').update(data).digest('hex');
export const digestOf = (value) => sha256(stableJson(value));

export function sha256File(path) {
  return new Promise((done, fail) => {
    const hash = createHash('sha256');
    createReadStream(path)
      .on('error', fail)
      .on('data', (chunk) => hash.update(chunk))
      .on('end', () => done(hash.digest('hex')));
  });
}

async function commitOf(repo, commit) {
  return (await git(repo, ['rev-parse', '--verify', '--quiet', `${commit}^{commit}`])).trim();
}

/** The object of each path at `commit`: `<id> tree` for a directory, `<id> blob` for a file, `missing` for neither. */
async function objectIds(repo, commit, paths) {
  const unique = [...new Set(paths)].sort();
  if (!unique.length) return {};
  const out = await gitWithInput(
    repo,
    ['cat-file', '--batch-check=%(objectname) %(objecttype)'],
    unique.map((path) => `${commit}:${path}\n`).join('')
  );
  const lines = out.split('\n').filter((line) => line.length);
  if (lines.length !== unique.length)
    throw new Error(`git cat-file answered ${lines.length} of ${unique.length} paths`);
  return Object.fromEntries(
    unique.map((path, index) => [path, lines[index].endsWith(' missing') ? 'missing' : lines[index]])
  );
}

/** The variables of `env` a build's bytes depend on, with the ones its build scripts declared (`declared`). */
function keyedEnvNames(env, declared = []) {
  const names = new Set([...KEYED_ENV, ...declared]);
  for (const name of Object.keys(env)) {
    const upper = name.toUpperCase();
    if (KEYED_ENV_PREFIXES.some((prefix) => upper.startsWith(prefix)) && !UNKEYED_ENV.has(upper)) names.add(upper);
  }
  return [...names].sort();
}

/** The variables the build scripts under `buildDir` (`<profile>/build`) declared they read. */
async function declaredEnv(buildDir) {
  let entries = [];
  try {
    entries = await readdir(buildDir, { withFileTypes: true });
  } catch (error) {
    if (error?.code !== 'ENOENT') throw error;
  }
  const names = new Set();
  for (const entry of entries) {
    if (!entry.isDirectory()) continue;
    const text = await readFile(join(buildDir, entry.name, 'output'), 'utf8').catch((error) => {
      if (error?.code === 'ENOENT') return '';
      throw error;
    });
    for (const match of text.matchAll(/^cargo::?rerun-if-env-changed=(.+?)\s*$/gm)) names.add(match[1]);
  }
  return [...names].sort();
}

/** The compiler a build in `cwd` runs, as `rustc -vV` answers there: the toolchain rustup resolves (the pin or
 *  RUSTUP_TOOLCHAIN) or the one RUSTC names, with its commit, so a reinstalled toolchain of the same name differs. */
async function toolchainAt(cwd, env = process.env) {
  const { stdout } = await execFileAsync(env.RUSTC || 'rustc', ['-vV'], { cwd, env, windowsHide: true });
  return stdout.trim();
}

/** As toolchainAt in the workspace of `commit`, from its toolchain files laid out in a scratch folder under `scratch`. */
async function toolchainOfCommit(repo, commit, scratch, env, ids) {
  const root = join(scratch, `.toolchain-${process.pid}-${Date.now()}`);
  const workspace = join(root, 'native', 'core');
  await mkdir(workspace, { recursive: true });
  try {
    for (const path of TOOLCHAIN_FILES) {
      if (ids[path] === 'missing') continue;
      await writeFile(join(root, ...path.split('/')), await git(repo, ['cat-file', 'blob', `${commit}:${path}`]));
    }
    return await toolchainAt(workspace, env);
  } finally {
    await rm(root, { recursive: true, force: true });
  }
}

/** What of the environment changes the bytes cargo writes without being a file of the commit: the user's cargo config,
 *  the compiler, the keyed variables (one digest: the OAuth secret among them is never written out) and the private
 *  inputs (`privateDigest`, privateInputsDigest). */
async function buildEnvironment(
  env = process.env,
  { names = keyedEnvNames(env), toolchain = null, privateDigest = null } = {}
) {
  const cargoHome = env.CARGO_HOME || join(homedir(), '.cargo');
  const cargoConfig = {};
  for (const name of ['config.toml', 'config']) {
    const text = await readFile(join(cargoHome, name)).catch(() => null);
    if (text) cargoConfig[name] = sha256(text);
  }
  return {
    cargoConfig,
    toolchain,
    variables: digestOf(Object.fromEntries(names.map((name) => [name, env[name] ?? null]))),
    private: privateDigest,
  };
}

const readIfPresent = (path) =>
  readFile(path).catch((error) => {
    if (error?.code === 'ENOENT') return null;
    throw error;
  });

/** One digest of the PRIVATE_INPUTS under `root`, each by the sha256 of its bytes or null where `root` has none. */
async function privateInputsDigest(root) {
  const files = {};
  for (const path of PRIVATE_INPUTS) {
    const bytes = await readIfPresent(join(root, ...path.split('/')));
    files[path] = bytes ? sha256(bytes) : null;
  }
  return digestOf(files);
}

async function currentUserSid() {
  // By its path: under Git Bash the name is another program's.
  const whoami = join(process.env.SystemRoot, 'System32', 'whoami.exe');
  const { stdout } = await execFileAsync(whoami, ['/user', '/fo', 'csv', '/nh'], { windowsHide: true });
  const sid = stdout.trim().split(',').pop()?.replaceAll('"', '') ?? '';
  if (!sid.startsWith('S-')) throw new Error(`whoami named no SID: ${stdout.trim()}`);
  return sid;
}

/** Puts the PRIVATE_INPUTS of the checkout `from` where the build in `worktree` reads them, and removes a copy `from`
 *  no longer has. On Windows no other person can read the copy from its creation on: the build folder's own access
 *  lets every signed-in user read what it holds, and a handle opened before a later restriction keeps its access. So
 *  it is created in a folder no other person can open, given this user's access alone as its own (a move keeps it),
 *  and moved into place. `run` runs icacls. */
export async function placePrivateInputs({ from, worktree, platform = process.platform, run = execFileAsync }) {
  for (const path of PRIVATE_INPUTS) {
    const target = join(worktree, ...path.split('/'));
    const bytes = await readIfPresent(join(from, ...path.split('/')));
    await rm(target, { force: true });
    if (!bytes) continue;
    await mkdir(dirname(target), { recursive: true });
    if (platform !== 'win32') {
      await writeFile(target, bytes);
      continue;
    }
    const sid = await currentUserSid();
    const room = await mkdtemp(join(dirname(target), '.private-'));
    try {
      await run('icacls', [room, '/inheritance:r', '/grant:r', `*${sid}:(OI)(CI)F`], { windowsHide: true });
      const staged = join(room, basename(target));
      await writeFile(staged, bytes, { flag: 'wx' });
      await run('icacls', [staged, '/inheritance:r', '/grant:r', `*${sid}:F`], { windowsHide: true });
      await rename(staged, target);
    } finally {
      await rm(room, { recursive: true, force: true });
    }
  }
}

/** The programs this build wrote, as cargo reported them (`--message-format=json`): the executable of each of
 *  CORE_BINARIES, inside `targetDir`. A target triple or another profile moves them, so an older program elsewhere in
 *  the warm target is never taken for this build's. */
function reportedPrograms(messages, targetDir) {
  const key = (path) => (process.platform === 'win32' ? resolve(path).toLowerCase() : resolve(path));
  const inside = key(targetDir) + sep;
  const found = {};
  for (const line of messages.split(/\r?\n/)) {
    if (!line.startsWith('{')) continue;
    let message;
    try {
      message = JSON.parse(line);
    } catch {
      continue;
    }
    const name = message.target?.name;
    if (message.reason !== 'compiler-artifact' || !message.executable || !CORE_BINARIES.includes(name)) continue;
    if (!key(message.executable).startsWith(inside)) {
      throw new Error(`cargo wrote ${name} to ${message.executable}, outside this build's target ${targetDir}`);
    }
    found[name] = message.executable;
  }
  const missing = CORE_BINARIES.filter((name) => !found[name]);
  if (missing.length) throw new Error(`the build reported no ${missing.join(', ')}; nothing was stored`);
  return found;
}

function inputsRecord({ objects, environment, profile, platform, arch }) {
  return { schema: ARTIFACT_SCHEMA, platform, arch, args: coreBuildArgs(profile), environment, objects };
}

const pick = (ids, paths) => Object.fromEntries([...new Set(paths)].sort().map((path) => [path, ids[path]]));

/** The files a cargo dep-info names (the first rule; `\ ` is a space inside a path). */
export function parseDepInfo(text) {
  const rule = text.replace(/\\\r?\n/g, ' ').split(/\r?\n/)[0] ?? '';
  const colon = rule.indexOf(': ');
  if (colon < 0) return [];
  const body = rule.slice(colon + 2);
  const files = [];
  let current = '';
  for (let index = 0; index < body.length; index += 1) {
    const char = body[index];
    if (char === '\\' && body[index + 1] === ' ') {
      current += ' ';
      index += 1;
    } else if (char === ' ') {
      if (current) files.push(current);
      current = '';
    } else {
      current += char;
    }
  }
  if (current) files.push(current);
  return files;
}

/** The files of the checkout `root` a build read outside `native/core`, as repository paths (`include_str!` targets,
 *  crates beside the workspace, build-script inputs). Toolchain and generated files lie outside the checkout. */
export function externalInputs(files, root) {
  const key = (path) => (process.platform === 'win32' ? path.toLowerCase() : path);
  const base = resolve(root);
  const rootKey = key(base + sep);
  const workspaceKey = key(join(base, 'native', 'core') + sep);
  const out = new Set();
  for (const file of files) {
    const full = resolve(file);
    const fullKey = key(full);
    if (!fullKey.startsWith(rootKey) || fullKey.startsWith(workspaceKey)) continue;
    out.add(relative(base, full).split(sep).join('/'));
  }
  return [...out].sort();
}

async function readManifests(store) {
  let entries;
  try {
    entries = await readdir(store, { withFileTypes: true });
  } catch (error) {
    if (error?.code === 'ENOENT') return [];
    throw error;
  }
  const manifests = [];
  for (const entry of entries) {
    if (!entry.isDirectory() || entry.name.startsWith('.')) continue;
    const dir = join(store, entry.name);
    let manifest;
    try {
      manifest = JSON.parse(await readFile(join(dir, 'manifest.json'), 'utf8'));
    } catch (error) {
      if (error?.code === 'ENOENT') continue;
      throw error;
    }
    if (manifest?.schema === ARTIFACT_SCHEMA) manifests.push({ ...manifest, dir });
  }
  return manifests.sort((left, right) => String(right.builtAt).localeCompare(String(left.builtAt)));
}

/** The artifact in `dir`, once every file it holds is the one its manifest recorded. */
async function verifyArtifact(dir) {
  const manifest = JSON.parse(await readFile(join(dir, 'manifest.json'), 'utf8'));
  for (const [name, expected] of Object.entries(manifest.files ?? {})) {
    const actual = await sha256File(join(dir, name));
    if (actual !== expected) {
      throw new Error(
        `${join(dir, name)} is not the file its artifact recorded (sha256 ${actual}, recorded ${expected}); remove ${dir}`
      );
    }
  }
  if (!Object.keys(manifest.files ?? {}).length || manifest.digest !== digestOf(manifest.files)) {
    throw new Error(`${dir} records no consistent set of files; remove it`);
  }
  return { ...manifest, dir };
}

/** The stored artifact built from inputs identical to the core inputs of `commit`, verified; null when there is none.
 *  An artifact names the files its build read outside the workspace, so the comparison covers them at `commit` too.
 *  The private inputs are the ones of the checkout `privateRoot` (the one a build of this commit would copy them from). */
export async function lookupArtifact({
  repo,
  commit,
  store,
  privateRoot = repo,
  env = process.env,
  profile = CORE_PROFILE,
  platform = process.platform,
  arch = process.arch,
  toolchain = null,
}) {
  const resolved = await commitOf(repo, commit);
  const manifests = (await readManifests(store)).filter(
    (manifest) => manifest.inputs?.platform === platform && manifest.inputs?.arch === arch
  );
  if (!manifests.length) return null;
  const ids = await objectIds(repo, resolved, [
    ...CORE_ROOT_INPUTS,
    ...TOOLCHAIN_FILES,
    ...manifests.flatMap((manifest) => manifest.external ?? []),
  ]);
  const candidates = [];
  for (const manifest of manifests) {
    const paths = [...CORE_ROOT_INPUTS, ...(manifest.external ?? [])];
    if (paths.every((path) => manifest.inputs.objects[path] === ids[path])) candidates.push({ manifest, paths });
  }
  if (!candidates.length) return null;
  const [compiler, privateDigest] = await Promise.all([
    toolchain ?? toolchainOfCommit(repo, resolved, store, env, ids),
    privateInputsDigest(privateRoot),
  ]);
  for (const { manifest, paths } of candidates) {
    const objects = pick(ids, paths);
    const environment = await buildEnvironment(env, {
      names: keyedEnvNames(env, manifest.envNames ?? []),
      toolchain: compiler,
      privateDigest,
    });
    if (digestOf(inputsRecord({ objects, environment, profile, platform, arch })) !== manifest.inputsDigest) continue;
    return verifyArtifact(manifest.dir);
  }
  return null;
}

/** Whether a core built from commit `left` and one built from `right` read the same files: the workspace, the toolchain
 *  pin, and every file outside the workspace a stored build read. */
export async function sameCoreInputs({ repo, left, right, store }) {
  const paths = [
    ...CORE_ROOT_INPUTS,
    ...TOOLCHAIN_FILES,
    ...(await readManifests(store)).flatMap((manifest) => manifest.external ?? []),
  ];
  const [ours, theirs] = await Promise.all([left, right].map((commit) => objectIds(repo, commit, paths)));
  return stableJson(ours) === stableJson(theirs);
}

/** The worktree holds exactly `commit`: its HEAD, and no file that differs from it, untracked ones included. */
async function assertWorktreeAt(worktree, commit) {
  const wanted = await commitOf(worktree, commit);
  const head = (await git(worktree, ['rev-parse', 'HEAD'])).trim();
  if (head !== wanted) throw new Error(`The core build worktree ${worktree} is at ${head}, not the deploy's ${wanted}`);
  const status = (await git(worktree, ['status', '--porcelain', '--untracked-files=all'])).trim();
  if (status) {
    throw new Error(
      `The core build worktree ${worktree} differs from ${wanted}:\n${status.split('\n').slice(0, 20).join('\n')}`
    );
  }
  return wanted;
}

/** Puts the deploy's own worktree at `commit`, with the private inputs of the checkout `privateRoot`. Git rewrites only
 *  the files that differ from its previous commit, so the unchanged ones keep the times cargo's fingerprints recorded
 *  and the build stays incremental. */
export async function prepareWorktree({ repo, worktree, commit, privateRoot = repo }) {
  const resolved = await commitOf(repo, commit);
  if (!existsSync(worktree)) {
    await mkdir(dirname(worktree), { recursive: true });
    await git(repo, ['worktree', 'add', '--force', '--detach', worktree, resolved]);
  } else {
    const common = (cwd) =>
      git(cwd, ['rev-parse', '--git-common-dir']).then((text) => resolve(cwd, text.trim()).toLowerCase());
    if ((await common(worktree)) !== (await common(repo))) {
      throw new Error(`${worktree} is not a worktree of ${repo}; nothing was built`);
    }
    await git(worktree, ['checkout', '--force', '--detach', '--quiet', resolved]);
  }
  await placePrivateInputs({ from: privateRoot, worktree });
  return assertWorktreeAt(worktree, resolved);
}

/** Keeps the newest `max` artifacts and any whose mixdogd is the one installed (`keepCore`, a sha256). */
async function pruneStore(store, { max = 4, keepCore = '' } = {}) {
  let kept = 0;
  for (const manifest of await readManifests(store)) {
    if (keepCore && manifest.files?.[exeName('mixdogd', manifest.inputs?.platform)] === keepCore) continue;
    kept += 1;
    if (kept > max) await rm(manifest.dir, { recursive: true, force: true });
  }
}

/** Records what the build in `worktree` produced for `commit`: its two programs where cargo reported writing them
 *  (`messages`, its JSON output), copied out of the target (a later build rewrites it), and the inputs that made them:
 *  the files of cargo's dep-info, the variables its build scripts declared, the compiler. */
export async function storeArtifact({
  worktree,
  commit,
  targetDir,
  messages,
  store,
  profile = CORE_PROFILE,
  buildMs = null,
  env = process.env,
  platform = process.platform,
  arch = process.arch,
  keepCore = '',
  toolchain = null,
}) {
  const resolved = await assertWorktreeAt(worktree, commit);
  const programs = reportedPrograms(messages, targetDir);
  const sources = {};
  const read = [];
  for (const name of CORE_BINARIES) {
    read.push(...parseDepInfo(await readFile(join(dirname(programs[name]), `${name}.d`), 'utf8')));
    sources[exeName(name, platform)] = programs[name];
  }
  const external = externalInputs(read, worktree);
  const envNames = await declaredEnv(join(dirname(programs.mixdogd), 'build'));
  const objects = await objectIds(worktree, resolved, [...CORE_ROOT_INPUTS, ...external]);
  const environment = await buildEnvironment(env, {
    names: keyedEnvNames(env, envNames),
    toolchain: toolchain ?? (await toolchainAt(join(worktree, 'native', 'core'), env)),
    privateDigest: await privateInputsDigest(worktree),
  });
  const inputs = inputsRecord({ objects, environment, profile, platform, arch });
  const inputsDigest = digestOf(inputs);
  await mkdir(store, { recursive: true });
  const staging = join(store, `.staging-${process.pid}-${Date.now()}`);
  await mkdir(staging);
  try {
    const files = {};
    for (const [name, source] of Object.entries(sources)) {
      await copyFile(source, join(staging, name));
      files[name] = await sha256File(join(staging, name));
    }
    const digest = digestOf(files);
    const manifest = {
      schema: ARTIFACT_SCHEMA,
      commit: resolved,
      inputs,
      inputsDigest,
      external,
      envNames,
      files,
      digest,
      builtAt: new Date().toISOString(),
      buildMs,
    };
    await writeFile(join(staging, 'manifest.json'), `${JSON.stringify(manifest, null, 2)}\n`);
    const dir = join(store, `${digest.slice(0, 16)}-${inputsDigest.slice(0, 12)}`);
    if (existsSync(dir)) {
      await rm(staging, { recursive: true, force: true });
      return verifyArtifact(dir);
    }
    await rename(staging, dir);
    await pruneStore(store, { keepCore });
    return { ...manifest, dir };
  } catch (error) {
    await rm(staging, { recursive: true, force: true });
    throw error;
  }
}

/** The commit a deploy run from `repo` builds its core from: its HEAD, refused when the files the core reads differ
 *  from it (a run outside a snapshot whose edits the core would silently leave out). */
export async function assertCoreInputsCommitted({ repo, store }) {
  const external = (await readManifests(store)).flatMap((manifest) => manifest.external ?? []);
  const paths = [...new Set([...CORE_ROOT_INPUTS, ...CORE_INPUT_DIRS, ...external])].sort();
  const status = (await git(repo, ['status', '--porcelain', '--untracked-files=all', '--', ...paths])).trim();
  if (status) {
    throw new Error(
      `${repo} has uncommitted changes the core reads; deploy through dev-fast-snapshot.ps1 (npm run deploy:local), which freezes them:\n${status
        .split('\n')
        .slice(0, 20)
        .join('\n')}`
    );
  }
  return (await git(repo, ['rev-parse', 'HEAD'])).trim();
}

function parseArgs(argv) {
  const args = {};
  for (const entry of argv) {
    const match = /^--([^=]+)=(.*)$/s.exec(entry);
    if (match) args[match[1]] = match[2];
  }
  return args;
}

async function main() {
  const args = parseArgs(process.argv.slice(2));
  const need = (name) => {
    if (!args[name]) throw new Error(`--${name} is required for --action=${args.action}`);
    return args[name];
  };
  const print = (value) => process.stdout.write(`${JSON.stringify(value)}\n`);
  const profile = args.profile || CORE_PROFILE;
  const env = { ...process.env, ...DEPLOY_BUILD_ENV };
  switch (args.action) {
    case 'locations':
      return print(deployLocations({ gate: args.gate || '' }));
    case 'build-args':
      return print(coreBuildArgs(profile));
    case 'build-env':
      return print(DEPLOY_BUILD_ENV);
    case 'lookup':
      return print(
        await lookupArtifact({
          repo: need('repo'),
          commit: need('commit'),
          store: need('store'),
          privateRoot: args['private-root'] || args.repo,
          env,
          profile,
        })
      );
    case 'same-core':
      return print(
        await sameCoreInputs({ repo: need('repo'), left: need('left'), right: need('right'), store: need('store') })
      );
    case 'prepare':
      return print({
        commit: await prepareWorktree({
          repo: need('repo'),
          worktree: need('worktree'),
          commit: need('commit'),
          privateRoot: args['private-root'] || args.repo,
        }),
      });
    case 'store': {
      const installedCore = args['installed-core'] && existsSync(args['installed-core']) ? args['installed-core'] : '';
      return print(
        await storeArtifact({
          worktree: need('worktree'),
          commit: need('commit'),
          targetDir: need('target-dir'),
          messages: await readFile(need('messages'), 'utf8'),
          store: need('store'),
          env,
          profile,
          buildMs: args['build-ms'] ? Number(args['build-ms']) : null,
          keepCore: installedCore ? await sha256File(installedCore) : '',
        })
      );
    }
    case 'verify':
      return print(await verifyArtifact(need('artifact-dir')));
    case 'committed-head':
      return print({ commit: await assertCoreInputsCommitted({ repo: need('repo'), store: need('store') }) });
    default:
      throw new Error(`Unknown action: ${args.action}`);
  }
}

if (import.meta.url === pathToFileURL(process.argv[1] || '').href) {
  try {
    await main();
  } catch (error) {
    process.stderr.write(`${error instanceof Error ? error.message : String(error)}\n`);
    process.exit(1);
  }
}
