#!/usr/bin/env node
// Fails a build before it starts when the volume it writes to is short of space. A build that runs out part way ends in a
// linker or compiler error that names no cause (LNK1180, "IO failure on output stream") after the time it took to get there.
//
// Usage: node require-free-space.mjs <GiB> <path>...   (a path that does not exist yet is judged by its nearest folder)
import { existsSync, statfsSync } from 'node:fs';
import { dirname, resolve } from 'node:path';
import { pathToFileURL } from 'node:url';

const GIB = 1024 ** 3;

/** The nearest folder of `path` that exists: the volume a new folder there would be made on. */
function existing(path) {
  let at = resolve(path);
  while (!existsSync(at)) {
    const parent = dirname(at);
    if (parent === at) throw new Error(`no folder of ${path} exists`);
    at = parent;
  }
  return at;
}

/**
 * The paths whose volume has less than `gib` GiB free, each with what it has.
 * @param {number} gib
 * @param {string[]} paths
 * @param {(folder: string) => number} freeBytes free bytes of the volume `folder` is on
 */
export function shortOfSpace(
  gib,
  paths,
  freeBytes = (folder) => {
    const { bavail, bsize } = statfsSync(folder);
    return bavail * bsize;
  }
) {
  return paths
    .map((path) => ({ path, free: freeBytes(existing(path)) }))
    .filter(({ free }) => free < gib * GIB)
    .map(({ path, free }) => `${path}: ${(free / GIB).toFixed(1)} GiB free, ${gib} GiB needed`);
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  const [need, ...paths] = process.argv.slice(2);
  const gib = Number(need);
  if (!(gib > 0) || paths.length === 0) {
    console.error('usage: require-free-space.mjs <GiB> <path>...');
    process.exit(2);
  }
  const short = shortOfSpace(gib, paths);
  for (const line of short) console.error(`::error::not enough disk space to build: ${line}`);
  if (short.length) process.exit(1);
  console.log(`disk space: at least ${gib} GiB free for ${paths.join(', ')}`);
}
