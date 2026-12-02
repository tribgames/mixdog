#!/usr/bin/env node
// Removes, from a cargo build folder that a machine keeps between runs, the test programs the build that just ended did not make.
//
// cargo names a test program by its build's hash (deps/<name>-<hash>[.exe]) and never removes the one an earlier build left: each
// change to a crate, a version or a feature leaves a full set behind. The Windows set is 24 GB (185 programs); two sets filled the
// PC's disk and the gate stopped (run 46705697868). The build's own listing of its binaries (cargo nextest list --list-type
// binaries-only, the file the job's later nextest commands read) names every test program it made; any other file of that shape in
// the folders they are in belongs to no build this job runs. A later build that wants one links it again.
//
// Usage: node scripts/ci/sweep-kept-tests.mjs <binaries-metadata.json>
import { readdirSync, readFileSync, statSync, unlinkSync } from 'node:fs';
import { dirname, join, resolve } from 'node:path';
import { pathToFileURL } from 'node:url';

// A program cargo names by its build's hash: no extension, or .exe.
const HASHED_PROGRAM = /^.+-[0-9a-f]{16}(?:\.exe)?$/;
const key = (path) => (process.platform === 'win32' ? resolve(path).toLowerCase() : resolve(path));

/** The files among `entries(folder)` of the folders the build's test programs are in that are a hashed program it did not make. */
export function staleTests(metadata, entries) {
  const made = Object.values(metadata['rust-binaries']).map((binary) => binary['binary-path']);
  const kept = new Set(made.map(key));
  const folders = [...new Set(made.map((path) => dirname(resolve(path))))];
  return folders.flatMap((folder) =>
    entries(folder)
      .filter((name) => HASHED_PROGRAM.test(name))
      .map((name) => join(folder, name))
      .filter((path) => !kept.has(key(path)))
  );
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  const [file] = process.argv.slice(2);
  if (!file) throw new Error('usage: sweep-kept-tests.mjs <binaries-metadata.json>');
  const stale = staleTests(JSON.parse(readFileSync(file, 'utf8')), (folder) =>
    readdirSync(folder, { withFileTypes: true })
      .filter((entry) => entry.isFile())
      .map((entry) => entry.name)
  );
  let bytes = 0;
  for (const path of stale) {
    bytes += statSync(path).size;
    unlinkSync(path);
  }
  console.log(
    `[sweep-kept-tests] removed ${stale.length} test programs of earlier builds, ${(bytes / 2 ** 30).toFixed(1)} GB`
  );
}
