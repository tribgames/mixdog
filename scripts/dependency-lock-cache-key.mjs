#!/usr/bin/env node

import { createHash } from 'node:crypto';
import { readFile } from 'node:fs/promises';
import { resolve } from 'node:path';
import { pathToFileURL } from 'node:url';

import { normalizeRuntimeLockfile } from './runtime-dependency-cache-key.mjs';

export const DEPENDENCY_LOCK_CACHE_SCHEMA = 1;

export function dependencyLockCacheKey(lockfile) {
  const normalized = normalizeRuntimeLockfile(lockfile);
  const fingerprint = createHash('sha256').update(JSON.stringify(normalized)).digest('hex');
  return `dependency-lock-v${DEPENDENCY_LOCK_CACHE_SCHEMA}-${fingerprint}`;
}

/**
 * The key of a download cache that holds what a few packages fetch (Electron's zip, electron-builder's tools): their exact
 * locked versions and integrity, so an update of any other package of the lock keeps it.
 */
export function packageCacheKey(lockfile, names) {
  const { packages = {} } = JSON.parse(String(lockfile));
  const locked = names.map((name) => {
    const entry = packages[`node_modules/${name}`];
    if (!entry?.version || !entry.integrity) throw new Error(`the lock has no ${name} with a version and an integrity`);
    return [name, entry.version, entry.integrity];
  });
  const fingerprint = createHash('sha256').update(JSON.stringify(locked)).digest('hex');
  return `packages-v${DEPENDENCY_LOCK_CACHE_SCHEMA}-${fingerprint}`;
}

const invokedPath = process.argv[1] ? pathToFileURL(resolve(process.argv[1])).href : '';
if (invokedPath === import.meta.url) {
  const [lockfilePath, flag, list] = process.argv.slice(2);
  if (!lockfilePath || (flag !== undefined && (flag !== '--packages' || !list)))
    throw new Error('Usage: dependency-lock-cache-key.mjs <package-lock.json> [--packages <name>,...]');
  readFile(resolve(lockfilePath))
    .then((lockfile) =>
      process.stdout.write(
        `${flag ? packageCacheKey(lockfile, list.split(',').filter(Boolean)) : dependencyLockCacheKey(lockfile)}\n`
      )
    )
    .catch((error) => {
      process.stderr.write(`Dependency lock cache key failed: ${error?.message || error}\n`);
      process.exitCode = 1;
    });
}
