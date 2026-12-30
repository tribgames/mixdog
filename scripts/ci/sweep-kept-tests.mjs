#!/usr/bin/env node
// Removes, from a cargo build folder that a machine keeps between runs, the test programs the build that just ended did not make.
//
// cargo names a test program by its build's hash (deps/<name>-<hash>[.exe]) and never removes the one an earlier build left: each
// change to a crate, a version or a feature leaves a full set behind. The Windows set is 24 GB (185 programs); two sets filled the
// PC's disk and the gate stopped (run 46705697868). The build's own listing of its binaries (cargo nextest list --list-type
// binaries-only, the file the job's later nextest commands read, or the one an archive of the build holds) names every test program
// it made; any other file of that shape in the folders they are in belongs to no build this job runs. A later build that wants one
// links it again. cargo's fingerprints do not tell: it keeps those of every earlier build too, and they name all 1811 programs of
// the Linux folder, 1610 of them an earlier build's.
//
// On Unix cargo names the workspace's other programs by their build's hash too (deps/mixdogd-<hash>), and the listing names only
// the copy cargo places (debug/mixdogd). The hashed file of the size of that copy stays: without it every build links them all again.
//
// The folder is the one forget-kept-programs.mjs clears (keptTarget), never one the listing names: only real files in the deps
// folders of its profile folders go. The whole listing is checked before the first removal, and one that is not of the build that
// just ended there is refused with nothing removed: of another target folder, empty, without a test target of a workspace crate (a
// push's selection), with a program that is not there, or older than a program of the folder. The listing's time is its file's: one
// taken out of an archive carries the archive's (touch -r). A refusal is a warning and no failure: cleaning proves nothing of the
// product, and the next build's sweep finds the same files.
//
// Usage: node scripts/ci/sweep-kept-tests.mjs --manifest-path <Cargo.toml> <binaries-metadata.json>
import { lstatSync, readdirSync, readFileSync, statSync, unlinkSync } from 'node:fs';
import { dirname, join, resolve } from 'node:path';
import { pathToFileURL } from 'node:url';

import { keptTarget, profileFoldersOf } from './forget-kept-programs.mjs';
import { checked } from './prune-core-target.mjs';

// A program cargo names by its build's hash: no extension, or .exe.
const HASHED_PROGRAM = /^(.+)-[0-9a-f]{16}(?:\.exe)?$/;
const key = (path) => (process.platform === 'win32' ? resolve(path).toLowerCase() : resolve(path));

const refuse = (why) => {
  throw new Error(why);
};

/** nextest's id of the binary of each target of the workspace of `metadata` that `--workspace --tests` builds whatever the features. */
function testBinariesOf(metadata) {
  const members = new Set(metadata.workspace_members);
  return metadata.packages
    .filter((pkg) => members.has(pkg.id))
    .flatMap((pkg) =>
      pkg.targets
        .filter((target) => target.test && !target['required-features']?.length)
        .map(({ name, kind: [kind] }) => {
          if (kind === 'test') return `${pkg.name}::${name}`;
          return ['bin', 'example', 'bench', 'proc-macro'].includes(kind) ? `${pkg.name}::${kind}/${name}` : pkg.name;
        })
    );
}

/**
 * The hashed programs of `target` that the build of `listing` did not make, or an error that says why the listing is refused.
 * `metadata` is cargo metadata --no-deps of the workspace built there; `listedAt` the time of the listing in milliseconds.
 */
function staleTests({ metadata, target, listing, listedAt }) {
  const { 'rust-binaries': binaries = {}, 'rust-build-meta': meta = {} } = listing ?? {};
  const made = Object.values(binaries).map((binary) => binary['binary-path']);
  if (!made.length) refuse('it names no test program');
  const listed = meta['target-directory'];
  if (typeof listed !== 'string' || key(listed) !== key(target))
    refuse(`it is of a build in ${listed}, not in ${target}`);
  const missing = testBinariesOf(metadata).filter((id) => !Object.hasOwn(binaries, id));
  if (missing.length)
    refuse(`it is not of a build of every crate: ${missing.length} test programs are missing, the first ${missing[0]}`);

  const deps = new Map(profileFoldersOf(target).map((folder) => [key(join(folder, 'deps')), join(folder, 'deps')]));
  const kept = new Set(made.map(key));
  const folders = new Set();
  for (const path of made) {
    const folder = deps.get(key(dirname(resolve(path))));
    if (!folder) refuse(`${path} is not in the deps folder of a profile of ${target}`);
    if (!lstatSync(path, { throwIfNoEntry: false })?.isFile()) refuse(`${path} is not there`);
    folders.add(folder);
  }

  const placed = new Map(
    Object.values(meta['non-test-binaries'] ?? {})
      .flat()
      .map(({ name, path }) => [
        name.replaceAll('-', '_'),
        statSync(join(target, path), { throwIfNoEntry: false })?.size,
      ])
  );
  return [...folders].flatMap((folder) => {
    checked(folder, target);
    return readdirSync(folder, { withFileTypes: true })
      .filter((entry) => entry.isFile() && HASHED_PROGRAM.test(entry.name))
      .flatMap(({ name }) => {
        const path = join(folder, name);
        const { size, mtimeMs } = checked(path, target);
        if (mtimeMs > listedAt) refuse(`${path} was written after it, by a later build`);
        return kept.has(key(path)) || placed.get(HASHED_PROGRAM.exec(name)[1]) === size ? [] : [{ path, size }];
      });
  });
}

// A workflow command is one line; GitHub reads these three back.
const warning = (text) =>
  `::warning::[sweep-kept-tests] ${text.replaceAll('%', '%25').replaceAll('\r', '%0D').replaceAll('\n', '%0A')}`;

/**
 * Removes the staleTests by the listing in `file`, or nothing when it is refused, which is whatever fails before the first removal.
 * `remove` is the file system's unless a test gives its own.
 * @returns {string[]} the lines for the job's log, a warning for a refused listing and for each program that cannot be removed
 */
export function sweepKeptTests({ metadata, target, file, remove = unlinkSync }) {
  let stale;
  try {
    const listing = JSON.parse(readFileSync(file, 'utf8'));
    stale = staleTests({ metadata, target, listing, listedAt: statSync(file).mtimeMs });
  } catch (error) {
    return [warning(`the listing is refused and nothing is removed: ${error.message}`)];
  }
  const lines = [];
  let bytes = 0;
  for (const { path, size } of stale) {
    try {
      remove(path);
      bytes += size;
    } catch (error) {
      lines.push(warning(`${path} cannot be removed (${error.code ?? error.message}) and stays until the next sweep`));
    }
  }
  const removed = stale.length - lines.length;
  return [
    `[sweep-kept-tests] ${target}: removed ${removed} test programs of earlier builds, ${(bytes / 2 ** 30).toFixed(1)} GB`,
    ...lines,
  ];
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  const [flag, manifest, file, ...rest] = process.argv.slice(2);
  if (flag !== '--manifest-path' || !file || rest.length)
    throw new Error('usage: sweep-kept-tests.mjs --manifest-path <Cargo.toml> <binaries-metadata.json>');
  for (const line of sweepKeptTests({ ...keptTarget(resolve(manifest)), file })) console.log(line);
}
