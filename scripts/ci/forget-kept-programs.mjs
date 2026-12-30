#!/usr/bin/env node
// Removes, from a cargo build folder that a machine keeps between runs, every file of a program of the workspace, so the build
// that follows writes each program it builds itself.
//
// cargo names an MSVC executable of a path package without the hash of the build that made it (deps/mixdog.exe, not
// deps/mixdog-<hash>.exe), while the fingerprint that calls it fresh is kept per build (version, features, profile). A build whose
// fingerprint survived from an earlier run is fresh against a file another build wrote over it since, and hands that file on as
// its own: run 46204864593 archived the mixdog of 1.5.1, built in the same folder the day before, beside the mixdogd of 1.5.0.
// Without the file the unit is stale and built again; the third-party packages, the libraries and the test binaries (whose names
// carry their build's hash) stay as they are. On Unix every program's name carries its hash, and nothing here is found to remove
// but the copies cargo places again.
//
// Which profile folder a build writes is cargo's to decide (its --target, build.target or CARGO_BUILD_TARGET, its profile), so
// this does not take one: it clears every folder of the target folder that holds cargo's fingerprints, <target>/<profile> and
// <target>/<triple>/<profile>, the only ones whose programs a build can call fresh (a folder without them is built anew). The
// target folder is the one cargo metadata reports for the manifest, which must be the folder beside it that the job's later
// steps read, or, where the job sets CARGO_TARGET_DIR (a machine's folder kept outside the checkout), that folder, with no build
// directory of its own.
//
// It reads nothing over the network: cargo metadata --no-deps --offline for the members, and for the path packages outside the
// workspace (the lock's entries without a source) cargo pkgid --offline and their own manifests. It fails rather than leave a
// program in place: a target of a member, or a library of such a path package, that cargo names without its hash on every
// platform (dylib, cdylib) or of a kind it does not know, a link where it looks for a profile folder (never followed), a link or
// a folder where a program is written, a program that stays after its removal (the error names the file, and on Windows the
// processes running it).
//
// Removed under each profile folder, for each bin and example target of the workspace:
//   <name>[.exe]            the copy cargo places for the build
//   deps/<name_>.exe        the MSVC executable itself (the name with - as _)
//   examples/<name>[.exe], examples/<name_>.exe
//
// With --keep-recorded an MSVC executable of a bin target stays when the build on record wrote it, so a build that changes nothing
// of it links nothing. cargo writes the fingerprint <package>-<hash>/bin-<name> when a build of the program has ended, and calls
// the file fresh by that alone: a fingerprint older than the file is another build's (or one cut short before it ended), and goes.
// Only the build that wrote the file is left to call it fresh; without one the file goes as above. A build that ships programs does
// not pass it.
//
// It empties <target>/tmp too, where the integration tests lay out their own files.
//
// Usage: node scripts/ci/forget-kept-programs.mjs [--keep-recorded] --manifest-path <Cargo.toml> [--manifest-path <Cargo.toml> ...]
import { execFileSync } from 'node:child_process';
import { lstatSync, readdirSync, readFileSync, rmSync, unlinkSync } from 'node:fs';
import { dirname, isAbsolute, join, relative, resolve } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';

import { checked } from './prune-core-target.mjs';

const underscored = (name) => name.replaceAll('-', '_');
// What cargo names by the build's hash, so a build never takes another's: libraries, tests, benches, build scripts, proc macros.
const HASHED = new Set(['lib', 'rlib', 'staticlib', 'proc-macro', 'test', 'bench', 'custom-build']);
const PROGRAMS = new Set(['bin', 'example']);
const LIBRARIES = new Set(['lib', 'rlib', 'dylib', 'cdylib', 'staticlib', 'proc-macro']);

const stat = (path) => {
  try {
    return lstatSync(path);
  } catch (error) {
    if (error.code === 'ENOENT') return null;
    throw error;
  }
};

function refuseUnhashed(pkg, target) {
  const unknown = [...target.kind, ...(target.crate_types ?? [])].filter(
    (type) => !HASHED.has(type) && !PROGRAMS.has(type)
  );
  if (unknown.length)
    throw new Error(
      `${pkg.name} target ${target.name} is ${unknown.join(', ')}: cargo may name it without its build's hash, and this does not remove it`
    );
}

/**
 * The programs of `members` (cargo metadata --no-deps); a target this does not know how cargo names is refused, of a member or a
 * library of `outside`, the path packages outside the workspace, whose library cargo builds in every crate type it declares (and
 * nothing else of them). A registry or git package's files all carry the build's hash.
 */
export function programsOf(members, outside = []) {
  const programs = [];
  for (const pkg of members)
    for (const target of pkg.targets) {
      refuseUnhashed(pkg, target);
      for (const kind of PROGRAMS) if (target.kind.includes(kind)) programs.push({ name: target.name, kind });
    }
  for (const pkg of outside)
    for (const target of pkg.targets) if (target.kind.some((kind) => LIBRARIES.has(kind))) refuseUnhashed(pkg, target);
  return programs;
}

/** The lock's packages without a source (path packages) that are not `members`, as name and version. */
export function lockedPathPackages(lock, members) {
  const own = new Set(members.map(({ name, version }) => `${name}@${version}`));
  return lock
    .replaceAll('\r\n', '\n')
    .split(/^\[\[package\]\]$/m)
    .slice(1)
    .flatMap((block) => {
      const field = (key) => new RegExp(`^${key} = "([^"]*)"$`, 'm').exec(block)?.[1];
      const [name, version] = [field('name'), field('version')];
      if (!name || !version)
        throw new Error(`a package of the lock has no name and version: ${block.trim().split('\n')[0]}`);
      return field('source') === undefined && !own.has(`${name}@${version}`) ? [{ name, version }] : [];
    });
}

/**
 * The packages of the lock's path packages outside the workspace of `metadata` (cargo metadata --no-deps of `manifest`), each read
 * from its own manifest; `cargo(args, cwd)` runs cargo and answers its output.
 */
export function pathPackagesOutside(metadata, manifest, cargo) {
  const lock = readFileSync(join(metadata.workspace_root, 'Cargo.lock'), 'utf8');
  const read = new Map();
  return lockedPathPackages(lock, metadata.packages).map(({ name, version }) => {
    const id = cargo(
      ['pkgid', '--offline', '--manifest-path', manifest, `${name}@${version}`],
      dirname(manifest)
    ).trim();
    if (!id.startsWith('path+file:'))
      throw new Error(`the lock's ${name} ${version} has no source, and cargo names it ${id}, not a path package`);
    if (!read.has(id)) {
      const folder = fileURLToPath(id.slice('path+'.length).split('#')[0]);
      const own = JSON.parse(
        cargo(
          [
            'metadata',
            '--offline',
            '--no-deps',
            '--format-version',
            '1',
            '--manifest-path',
            join(folder, 'Cargo.toml'),
          ],
          folder
        )
      );
      for (const pkg of own.packages) read.set(pkg.id, pkg);
    }
    const pkg = read.get(id);
    if (!pkg)
      throw new Error(`cargo names the lock's ${name} ${version} ${id}, and the manifest there does not hold it`);
    return pkg;
  });
}

/** The target folder of `metadata` (cargo metadata of `manifest`, under CARGO_TARGET_DIR `kept` when set), or the reason this layout is refused. */
export function targetOf({ metadata, manifest, kept }) {
  const target = resolve(metadata.target_directory);
  if (kept !== undefined && target !== resolve(kept))
    throw new Error(
      `${manifest} builds into ${target}, not CARGO_TARGET_DIR ${kept}, which the job's later steps read`
    );
  if (kept === undefined && target !== resolve(dirname(manifest), 'target'))
    throw new Error(
      `${manifest} builds into ${target}, not the target folder beside it, which the job's later steps read`
    );
  if (metadata.build_directory !== undefined && resolve(metadata.build_directory) !== target)
    throw new Error(
      `${manifest} has a build directory of its own (${metadata.build_directory}): its programs are not where this removes them`
    );
  return target;
}

const runCargo = (words, cwd) => execFileSync('cargo', words, { cwd, encoding: 'utf8', maxBuffer: 1 << 28 });

/**
 * cargo metadata --no-deps of `manifest` and its target folder: the one inside this job's checkout or, where the job sets it,
 * CARGO_TARGET_DIR, by a path without links. Any other folder is refused. `cargo` and `env` are the machine's unless a test gives its own.
 */
export function keptTarget(manifest, { cargo = runCargo, env = process.env } = {}) {
  if (env.GITHUB_ACTIONS !== 'true' || !env.GITHUB_WORKSPACE)
    throw new Error('the kept build folders are those of GitHub Actions workspaces');
  const workspace = resolve(env.GITHUB_WORKSPACE);
  const kept = env.CARGO_TARGET_DIR || undefined;
  if (kept !== undefined && !isAbsolute(kept)) throw new Error(`CARGO_TARGET_DIR ${kept} is not an absolute path`);
  const metadata = JSON.parse(
    cargo(
      ['metadata', '--offline', '--no-deps', '--format-version', '1', '--manifest-path', manifest],
      dirname(manifest)
    )
  );
  const target = targetOf({ metadata, manifest, kept });
  const inside = relative(workspace, target);
  if (kept === undefined && (!inside || inside.startsWith('..') || isAbsolute(inside)))
    throw new Error(`${target} is not a folder inside the checkout ${workspace}`);
  if (stat(target)) checked(target, kept === undefined ? workspace : target);
  return { metadata, target };
}

/**
 * The folders of `target` that hold cargo's fingerprints, <target>/<profile> and <target>/<triple>/<profile>: whatever target and
 * profile a build selects, the folder it writes is one of them or holds nothing it calls fresh. A link among the entries the walk
 * examines (of `target`, and of each of its folders that is not a profile folder) is refused, and never followed: a profile
 * folder could lie behind it.
 */
export function profileFoldersOf(target) {
  if (!stat(target)) return [];
  const folders = (folder) =>
    readdirSync(folder).flatMap((name) => {
      const path = join(folder, name);
      const found = stat(path);
      if (found.isSymbolicLink())
        throw new Error(
          `${path} is a link: a profile folder could lie behind it, outside ${target}, and it is not followed`
        );
      return found.isDirectory() ? [path] : [];
    });
  const fingerprinted = (folder) => stat(join(folder, '.fingerprint')) !== null;
  const found = [];
  for (const first of folders(target)) {
    if (fingerprinted(first)) found.push(first);
    else for (const second of folders(first)) if (fingerprinted(second)) found.push(second);
  }
  return found;
}

const msvcProgram = (folder, name) => join(folder, 'deps', `${underscored(name)}.exe`);

/** The paths cargo writes a program to in a profile folder. */
const filesOf = (folder, { name, kind }) =>
  kind === 'bin'
    ? [join(folder, name), join(folder, `${name}.exe`), msvcProgram(folder, name)]
    : [
        join(folder, 'examples', name),
        join(folder, 'examples', `${name}.exe`),
        join(folder, 'examples', `${underscored(name)}.exe`),
      ];

/** The fingerprints of the bin targets built in a profile folder, by target name. */
function recordsOf(folder) {
  const records = new Map();
  const units = join(folder, '.fingerprint');
  for (const unit of readdirSync(units, { withFileTypes: true })) {
    const path = join(units, unit.name);
    if (unit.isSymbolicLink()) throw new Error(`${path} is a link: the fingerprints behind it are not read`);
    if (!unit.isDirectory()) continue;
    for (const file of readdirSync(path)) {
      if (!file.startsWith('bin-') || file.endsWith('.json')) continue;
      const name = file.slice('bin-'.length);
      records.set(name, [...(records.get(name) ?? []), join(path, file)]);
    }
  }
  return records;
}

/** The processes that run `path` (Windows, where a running program cannot be removed), as "<pid> <command line>". */
export function holdersOf(path) {
  if (process.platform !== 'win32') return [];
  try {
    const out = execFileSync(
      'powershell.exe',
      [
        '-NoProfile',
        '-NonInteractive',
        '-Command',
        'Get-CimInstance Win32_Process | Where-Object { $_.ExecutablePath -eq $env:MIXDOG_HELD } | ForEach-Object { "$($_.ProcessId) $($_.CommandLine)" }',
      ],
      {
        encoding: 'utf8',
        env: { ...process.env, MIXDOG_HELD: path },
        stdio: ['ignore', 'pipe', 'ignore'],
        windowsHide: true,
      }
    );
    return out.split(/\r?\n/).filter(Boolean);
  } catch {
    return [];
  }
}

/**
 * Removes every file of `programs` in each folder of `folders` (profileFoldersOf `target`) and checks that none stays; with
 * `keepRecorded`, all but the MSVC executables whose own build is on record, and the older fingerprints of those. `remove` and
 * `holders` are the file system's and holdersOf unless a test gives its own.
 * @returns {number} the files removed
 */
export function forgetPrograms({
  target,
  folders,
  programs,
  keepRecorded = false,
  remove = unlinkSync,
  holders = holdersOf,
}) {
  let removed = 0;
  const drop = (path, folder) => {
    checked(path, folder);
    try {
      remove(path);
    } catch (error) {
      const running = holders(path);
      throw new Error(
        `${path} cannot be removed (${error.code ?? error.message})${running.length ? `: run by ${running.join('; ')}` : ''}; the build would take it as its own`
      );
    }
    if (stat(path)) throw new Error(`${path} stays after its removal; the build would take it as its own`);
    removed += 1;
  };
  for (const folder of folders) {
    checked(folder, target);
    const records = keepRecorded ? recordsOf(folder) : new Map();
    for (const program of programs)
      for (const path of filesOf(folder, program)) {
        const found = stat(path);
        if (!found) continue;
        if (!found.isFile())
          throw new Error(
            `${path} is ${found.isSymbolicLink() ? 'a link' : 'not a file'} where cargo writes ${program.name}`
          );
        if (program.kind === 'bin' && path === msvcProgram(folder, program.name)) {
          const own = records.get(program.name) ?? [];
          const older = own.filter((record) => stat(record).mtimeMs < found.mtimeMs);
          for (const record of older) drop(record, folder);
          if (older.length < own.length) continue;
        }
        drop(path, folder);
      }
  }
  return removed;
}

/**
 * Empties <target>/tmp, the folder of the integration tests' own files, which cargo makes and never clears: a test removes what it
 * lays out there, a killed run does not (136 folders, 25 GB, on the project's Mac). No build reads it, so an entry that cannot
 * be removed, on Windows a program a killed run left running, does not stop this one: it is named, and the next build finds it again.
 * @returns {{ removed: number, held: string[] }} held: each entry that stays, with the reason
 */
export function clearTestScratch(target, remove = (path) => rmSync(path, { recursive: true })) {
  const folder = join(target, 'tmp');
  const held = [];
  if (!stat(folder)) return { removed: 0, held };
  checked(folder, target);
  const entries = readdirSync(folder);
  for (const name of entries) {
    try {
      remove(join(folder, name));
    } catch (error) {
      held.push(`${join(folder, name)} (${error.code ?? error.message})`);
    }
  }
  return { removed: entries.length - held.length, held };
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  const words = process.argv.slice(2);
  const args = words.filter((word) => word !== '--keep-recorded');
  const keepRecorded = args.length < words.length;
  const usage = 'usage: [--keep-recorded] --manifest-path <Cargo.toml> [--manifest-path <Cargo.toml> ...]';
  const manifests = [];
  for (let at = 0; at < args.length; at += 2) {
    if (args[at] !== '--manifest-path' || args[at + 1] === undefined) throw new Error(usage);
    manifests.push(resolve(args[at + 1]));
  }
  if (!manifests.length) throw new Error(usage);
  for (const manifest of manifests) {
    const { metadata, target } = keptTarget(manifest);
    const programs = programsOf(metadata.packages, pathPackagesOutside(metadata, manifest, runCargo));
    const folders = profileFoldersOf(target);
    const removed = forgetPrograms({ target, folders, programs, keepRecorded });
    const cleared = folders.map((folder) => relative(target, folder)).join(', ') || 'none yet';
    console.log(
      `[forget-kept-programs] ${target}: removed ${removed} files of ${programs.length} programs from its profile folders (${cleared})`
    );
    const scratch = clearTestScratch(target);
    if (scratch.removed)
      console.log(
        `[forget-kept-programs] removed ${scratch.removed} folders that ended tests left in ${join(target, 'tmp')}`
      );
    for (const held of scratch.held) console.log(`::warning::${held}, which a test left, stays until the next build`);
  }
}
