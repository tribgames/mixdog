#!/usr/bin/env node
// The workspace crates a hosted core-lint checked, kept for the next hosted run (release-gate.yml, job core-lint).
//
// A checkout writes every file new, so cargo finds every path package stale and a hosted runner checked all 73 workspace
// crates again on each run (Windows: 382-479 s), though their dependencies came from the cache. The dependency cache cannot
// hold them (prune-core-target.mjs). This entry holds them with the file times their sources had when they were checked:
//
//   stash    after a check that ended: moves out of the build folder the units of the path packages and of every package that
//            depends on one (keptPackages) that this check compiled or found fresh (cargo's JSON messages name each one; a crate
//            with an error has none), without the packages clippy-dispatch.rs recorded a warning for (cargo would find them fresh
//            and the warning would not come again), with a record of each
//            tracked file's blob and time (a file the run modified after the restore is left out) and of each tracked
//            directory's time. A unit outside the graph (another feature set, a crate's earlier manifest) stays behind: its
//            sources were not checked at this commit.
//   restore  before the check: moves the units back, gives each tracked file whose blob is the recorded one its recorded
//            time, and every other file (changed, added) and every directory above a changed, added or removed file a time
//            later than any restored unit, so cargo checks again exactly the crates a change reaches. A record taken under
//            other attributes (line endings) restores no time. The times are whole seconds, so a time put back is the time
//            cargo saw.
//
// Usage: node scripts/ci/lint-check-cache.mjs restore --target native/core/target --profile debug --stash <dir>
//        node scripts/ci/lint-check-cache.mjs stash --target native/core/target --profile debug --stash <dir> --messages <file>
//          --manifest-path native/core/Cargo.toml [--warnings <file>]
//          (writes save=true to GITHUB_OUTPUT when the check rebuilt a unit: an all-fresh check leaves the restored entry valid)
import { execFileSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import {
  appendFileSync,
  existsSync,
  mkdirSync,
  readdirSync,
  readFileSync,
  renameSync,
  rmSync,
  statSync,
  utimesSync,
  writeFileSync,
} from 'node:fs';
import { dirname, join, resolve } from 'node:path';
import { pathToFileURL } from 'node:url';

import { resolveVerifiedCacheRoot } from './prune-core-target.mjs';

const RECORD_VERSION = 1;
const UNIT_KINDS = ['.fingerprint', 'build', 'deps', 'examples'];
const HASHED = /-([0-9a-f]{16})(?:\.|$)/;
const DIR_HASH = /-([0-9a-f]{16})$/;

const git = (root, args) => execFileSync('git', args, { cwd: root, encoding: 'utf8', maxBuffer: 1 << 28 });

/** Tracked regular files of the index: path -> blob (submodules and links are not sources cargo times). */
export function parseLsFiles(text) {
  const files = new Map();
  for (const entry of text.split('\0')) {
    if (!entry) continue;
    const tab = entry.indexOf('\t');
    const [mode, blob] = entry.slice(0, tab).split(' ');
    if (mode === '160000' || mode === '120000') continue;
    files.set(entry.slice(tab + 1), blob);
  }
  return files;
}

/** What turns a blob into the bytes of the checkout: every `.gitattributes`, the info attributes and the eol settings. */
export function attributesDigest(files, extra) {
  const hash = createHash('sha256');
  for (const [path, blob] of [...files].filter(([path]) => path.split('/').pop() === '.gitattributes').sort())
    hash.update(`${path}\0${blob}\n`);
  hash.update(extra);
  return hash.digest('hex');
}

function checkoutAttributes(root, files) {
  const config = (key) => {
    try {
      return git(root, ['config', '--get', key]).trim();
    } catch {
      return '';
    }
  };
  const info = resolve(root, git(root, ['rev-parse', '--git-path', 'info/attributes']).trim());
  const extra = `autocrlf=${config('core.autocrlf')}\neol=${config('core.eol')}\n${existsSync(info) ? readFileSync(info, 'utf8') : ''}`;
  return attributesDigest(files, extra);
}

const ancestors = (path) => {
  const out = [];
  for (let at = path.lastIndexOf('/'); at > 0; at = path.lastIndexOf('/', at - 1)) out.push(path.slice(0, at));
  return out;
};

/**
 * Which tracked files and directories get their recorded time back (`kept`) and which get the time of a change (`changed`).
 * A directory is changed when a file under it changed, appeared or disappeared; without a record everything is changed.
 */
export function planTimes(current, record) {
  const kept = [];
  const changed = [];
  const changedDirs = new Set();
  const dirs = new Set();
  const markChanged = (path) => {
    for (const dir of ancestors(path)) {
      if (changedDirs.has(dir)) break;
      changedDirs.add(dir);
    }
  };
  for (const [path, blob] of current) {
    for (const dir of ancestors(path)) dirs.add(dir);
    const recorded = record?.files[path];
    if (recorded && recorded[0] === blob) kept.push([path, recorded[1]]);
    else {
      changed.push(path);
      markChanged(path);
    }
  }
  if (record) for (const path of Object.keys(record.files)) if (!current.has(path)) markChanged(path);
  const keptDirs = [];
  const changedDirList = [];
  for (const dir of dirs) {
    const recorded = record?.dirs[dir];
    if (!changedDirs.has(dir) && Number.isInteger(recorded)) keptDirs.push([dir, recorded]);
    else changedDirList.push(dir);
  }
  return { kept, changed, keptDirs, changedDirs: changedDirList };
}

/**
 * The packages whose units are kept: the path packages (the workspace's, and the copies `[patch]` puts in `vendor/`), and every
 * package that depends on one, directly or not. A dependent's unit left to the dependency cache (a registry crate over a
 * vendored one: jsonschema over fancy-regex, ast-grep-config over ast-grep-core) is older there than the path unit kept here
 * once that one was checked again, and cargo checks a unit again whenever a dependency's output is newer than its own: on
 * run 50713810678 that re-checked 7 such crates and the 48 workspace crates above them, every run. `metadata` is what
 * checkMetadata returns: the graph of the check's own features on the platform it compiles for.
 */
export function keptPackages(metadata, warned = new Set()) {
  const dependents = new Map();
  for (const node of metadata.resolve.nodes)
    for (const dep of node.deps) {
      if (!dependents.has(dep.pkg)) dependents.set(dep.pkg, []);
      dependents.get(dep.pkg).push(node.id);
    }
  const kept = new Set(metadata.packages.filter((pkg) => pkg.source == null).map((pkg) => pkg.id));
  const queue = [...kept];
  while (queue.length) {
    for (const dependent of dependents.get(queue.pop()) ?? []) {
      if (kept.has(dependent)) continue;
      kept.add(dependent);
      queue.push(dependent);
    }
  }
  for (const pkg of metadata.packages) if (warned.has(pkg.name)) kept.delete(pkg.id);
  return kept;
}

/** The packages of clippy-dispatch.rs's warnings file, one `<package> (<crate>)` a line; it exists only once a crate warned. */
export function warnedPackages(path) {
  if (!path || !existsSync(path)) return new Set();
  return new Set(
    readFileSync(path, 'utf8')
      .split(/\r?\n/)
      .map((line) => line.replace(/ \(.*$/, '').trim())
      .filter(Boolean)
  );
}

/** The unit hashes of the `kept` packages a check's JSON messages name (fresh or rebuilt), and how many were rebuilt. */
export function keptUnits(messages, kept) {
  const hashes = new Set();
  let rebuilt = 0;
  const add = (path) => {
    const normalized = path.replaceAll('\\', '/');
    const base = normalized.slice(normalized.lastIndexOf('/') + 1);
    const parent = normalized.slice(0, normalized.lastIndexOf('/'));
    const hash = HASHED.exec(base)?.[1] ?? DIR_HASH.exec(parent.slice(parent.lastIndexOf('/') + 1))?.[1];
    if (hash) hashes.add(hash);
  };
  for (const line of messages.split(/\r?\n/)) {
    if (!line.startsWith('{')) continue;
    let message;
    try {
      message = JSON.parse(line);
    } catch {
      continue;
    }
    if (!kept.has(message.package_id)) continue;
    if (message.reason === 'compiler-artifact') {
      for (const file of message.filenames ?? []) add(file);
      if (message.fresh === false) rebuilt += 1;
    } else if (message.reason === 'build-script-executed' && message.out_dir) {
      add(message.out_dir);
    }
  }
  return { hashes, rebuilt };
}

function list(dir) {
  try {
    return readdirSync(dir);
  } catch (error) {
    if (error.code === 'ENOENT') return [];
    throw error;
  }
}

function newestTime(path) {
  const stat = statSync(path);
  let newest = stat.mtimeMs;
  if (stat.isDirectory())
    for (const entry of readdirSync(path)) newest = Math.max(newest, newestTime(join(path, entry)));
  return newest;
}

/**
 * Moves the units out of `<target>/<profile>` into `<stash>/units`, with the record of the sources' times: of each tracked file
 * that still has the time the restore gave it (`timed`), so a file the run modified is not vouched for.
 */
export function stash({ root, target, profile, stashDir, hashes, files, attributes, timed }) {
  rmSync(stashDir, { recursive: true, force: true });
  let moved = 0;
  for (const kind of UNIT_KINDS) {
    const from = join(target, profile, kind);
    for (const entry of list(from)) {
      const hash = HASHED.exec(entry)?.[1];
      if (!hash || !hashes.has(hash)) continue;
      const to = join(stashDir, 'units', profile, kind);
      mkdirSync(to, { recursive: true });
      renameSync(join(from, entry), join(to, entry));
      moved += 1;
    }
  }
  const record = { version: RECORD_VERSION, attributes, files: {}, dirs: {} };
  const dirs = new Set();
  for (const [path, blob] of files) {
    let time;
    try {
      time = statSync(join(root, path)).mtimeMs / 1000;
    } catch (error) {
      if (error.code === 'ENOENT') continue;
      throw error;
    }
    if (time !== timed[path]) continue;
    for (const dir of ancestors(path)) dirs.add(dir);
    record.files[path] = [blob, time];
  }
  for (const dir of dirs) record.dirs[dir] = Math.floor(statSync(join(root, dir)).mtimeMs / 1000);
  mkdirSync(stashDir, { recursive: true });
  writeFileSync(join(stashDir, 'record.json'), JSON.stringify(record));
  return { moved };
}

/** Moves stashed units back into `<target>/<profile>` and sets the sources' times (planTimes). */
export function restore({ root, target, profile, stashDir, files, attributes, now = Date.now() }) {
  let record = null;
  let moved = 0;
  let newest = 0;
  const recordPath = join(stashDir, 'record.json');
  if (existsSync(recordPath)) {
    const saved = JSON.parse(readFileSync(recordPath, 'utf8'));
    if (saved.version === RECORD_VERSION && saved.attributes === attributes) record = saved;
  }
  // Without the dependencies (a cold build folder) every unit would be stale: the units are put back only beside them.
  if (record && existsSync(join(target, profile))) {
    for (const kind of UNIT_KINDS) {
      const from = join(stashDir, 'units', profile, kind);
      for (const entry of list(from)) {
        const to = join(target, profile, kind, entry);
        newest = Math.max(newest, newestTime(join(from, entry)));
        rmSync(to, { recursive: true, force: true });
        mkdirSync(dirname(to), { recursive: true });
        renameSync(join(from, entry), to);
        moved += 1;
      }
    }
  }
  rmSync(stashDir, { recursive: true, force: true });
  if (moved === 0) record = null;
  const touch = Math.max(Math.floor(now / 1000), Math.floor(newest / 1000) + 1);
  const plan = planTimes(files, record);
  const timed = {};
  for (const [path, time] of plan.kept) {
    utimesSync(join(root, path), time, time);
    timed[path] = time;
  }
  for (const path of plan.changed) {
    utimesSync(join(root, path), touch, touch);
    timed[path] = touch;
  }
  for (const [dir, time] of plan.keptDirs) utimesSync(join(root, dir), time, time);
  for (const dir of plan.changedDirs) utimesSync(join(root, dir), touch, touch);
  writeFileSync(timedPath(stashDir), JSON.stringify(timed));
  return { moved, kept: plan.kept.length, changed: plan.changed.length };
}

/** The times the restore gave the tracked files, beside the stash folder (which the restore empties). */
export const timedPath = (stashDir) => `${stashDir}.times.json`;

/**
 * `cargo metadata` of what the check compiled: its features, on its platform (`platform`, the `--target` the check passes, else
 * the host `rustc -vV` names), offline from the restored registry. Without the platform filter cargo asks for every
 * platform's crates, which a runner never downloaded (run 50717525598: `failed to download android_system_properties`).
 */
export function checkMetadata({ manifestPath, features = '', platform = null, run }) {
  const host = /^host: (\S+)\s*$/m.exec(run('rustc', ['-vV'], {}))?.[1];
  const triple = platform || host;
  if (!triple) throw new Error('rustc -vV names no host');
  return JSON.parse(
    run(
      'cargo',
      [
        'metadata',
        '--locked',
        '--offline',
        '--format-version',
        '1',
        '--filter-platform',
        triple,
        ...(features ? ['--features', features] : []),
        '--manifest-path',
        manifestPath,
      ],
      { cwd: dirname(manifestPath) }
    )
  );
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  const [command, ...rest] = process.argv.slice(2);
  const args = Object.fromEntries(
    rest.flatMap((arg, i, all) => (arg.startsWith('--') ? [[arg.slice(2), all[i + 1]]] : []))
  );
  if (
    !['restore', 'stash'].includes(command) ||
    !args.target ||
    !args.profile ||
    !args.stash ||
    (command === 'stash' && (!args.messages || !args['manifest-path']))
  )
    throw new Error(
      'usage: restore|stash --target <dir> --profile <debug|release> --stash <dir> [--messages <file> --manifest-path <Cargo.toml> [--features <list>] [--platform <triple>] [--warnings <file>]]'
    );
  if (process.env.GITHUB_ACTIONS !== 'true' || !process.env.GITHUB_WORKSPACE || !process.env.RUNNER_TEMP)
    throw new Error('the lint check cache is restricted to GitHub Actions workspaces');
  const target = resolveVerifiedCacheRoot(args.target, process.env.GITHUB_WORKSPACE);
  const stashDir = resolve(args.stash);
  if (dirname(stashDir) !== resolve(process.env.RUNNER_TEMP))
    throw new Error('the stash must be a folder of RUNNER_TEMP');
  const root = resolve(process.env.GITHUB_WORKSPACE);
  const files = parseLsFiles(git(root, ['ls-files', '-s', '-z']));
  const attributes = checkoutAttributes(root, files);
  if (command === 'restore') {
    const done = restore({ root, target, profile: args.profile, stashDir, files, attributes });
    console.log(
      `[lint-check-cache] restored ${done.moved} unit entries; ${done.kept} tracked files keep their checked time, ${done.changed} are new`
    );
  } else {
    const metadata = checkMetadata({
      manifestPath: resolve(args['manifest-path']),
      features: args.features ?? '',
      platform: args.platform ?? null,
      run: (program, programArgs, options) =>
        execFileSync(program, programArgs, { ...options, encoding: 'utf8', maxBuffer: 1 << 28 }),
    });
    const kept = keptPackages(metadata, warnedPackages(args.warnings));
    const { hashes, rebuilt } = keptUnits(readFileSync(args.messages, 'utf8'), kept);
    const timed = existsSync(timedPath(stashDir)) ? JSON.parse(readFileSync(timedPath(stashDir), 'utf8')) : null;
    const save = rebuilt > 0 && timed !== null;
    if (save) {
      const done = stash({ root, target, profile: args.profile, stashDir, hashes, files, attributes, timed });
      console.log(
        `[lint-check-cache] ${rebuilt} units rebuilt; kept ${done.moved} unit entries of ${hashes.size} units`
      );
    } else if (timed === null) console.log('[lint-check-cache] the restore set no source times: nothing is kept');
    else console.log(`[lint-check-cache] all ${hashes.size} units were fresh: the restored entry stays valid`);
    if (process.env.GITHUB_OUTPUT) appendFileSync(process.env.GITHUB_OUTPUT, `save=${save}\n`);
  }
}
