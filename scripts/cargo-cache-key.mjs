#!/usr/bin/env node

/**
 * Version-neutral digest of the Rust workspace manifest and lockfiles for release cache keys.
 *
 * Deploy rewrites the workspace version in native/core/Cargo.toml and the version of every workspace crate in
 * native/core/Cargo.lock and native/mixdog-main-native/Cargo.lock (scripts/set-core-version.mjs), so hashFiles() over
 * them misses on every release. Only the versions of the crates that live in the repository (a lock entry with no
 * `source`) and the [workspace.package] version are blanked; every dependency, feature and patch stays in the digest. A
 * folder (the workspace's crates) adds the dependency tables of each member manifest below it (crateDependencyTables).
 *   node scripts/cargo-cache-key.mjs <Cargo.toml|Cargo.lock|config.toml|crates folder>...
 */
import { createHash } from 'node:crypto';
import { readdir, readFile, stat } from 'node:fs/promises';
import { basename, join, resolve } from 'node:path';
import { pathToFileURL } from 'node:url';

const CARGO_CACHE_SCHEMA = 1;

export function neutralCargoManifest(text) {
  return text.replace(
    /(\[workspace\.package\][\s\S]*?^\s*version\s*=\s*")[^"]+(")/m,
    (_, head, tail) => `${head}${tail}`
  );
}

export function neutralCargoLock(text) {
  return text.replace(
    /(\[\[package\]\]\r?\nname = "[^"]+"\r?\nversion = ")[^"]+("\r?\n)(?!source = )/g,
    (_, head, tail) => `${head}${tail}`
  );
}

const DEPENDENCY_TABLE =
  /^\[(?:target\.(?:'[^']*'|"[^"]*"|[^\]]+)\.)?(?:(?:dev|build)-)?dependencies(?:\.[^\]]+)?\]$|^\[features\]$/;

/**
 * What a member crate's manifest decides of the compiled third-party packages: its dependency tables and features (which
 * select their versions' features), without comments or blank lines. Its own version, targets and metadata change only the
 * crate itself, which a dependency cache does not hold (scripts/ci/prune-core-target.mjs).
 */
function crateDependencyTables(text) {
  const kept = [];
  let keep = false;
  for (const raw of text.split(/\r?\n/)) {
    const line = raw.trim();
    if (!line || line.startsWith('#')) continue;
    if (/^\[\[?[^\]]+\]\]?$/.test(line)) keep = DEPENDENCY_TABLE.test(line.replace(/\s+/g, ''));
    if (keep) kept.push(line);
  }
  return kept.join('\n');
}

const isWorkspace = (text) => /^\[workspace(?:\.[^\]]+)?\]/m.test(text);

function keyedText({ name, text, member = false }) {
  if (name === 'Cargo.lock') return neutralCargoLock(text);
  if (member && !isWorkspace(text)) return crateDependencyTables(text);
  return neutralCargoManifest(text);
}

export function cargoCacheKey(files) {
  const digest = createHash('sha256');
  digest.update(`cargo-v${CARGO_CACHE_SCHEMA}`);
  for (const file of files) {
    digest.update('\0');
    digest.update(keyedText(file));
  }
  return digest.digest('hex');
}

/** A folder argument stands for every Cargo.toml below it, in path order: the manifests of its member crates. */
async function manifestsUnder(dir) {
  const found = [];
  for (const entry of await readdir(dir, { withFileTypes: true, recursive: true }))
    if (entry.isFile() && entry.name === 'Cargo.toml') found.push(join(entry.parentPath ?? entry.path, entry.name));
  return found.sort();
}

const invokedPath = process.argv[1] ? pathToFileURL(resolve(process.argv[1])).href : '';
if (invokedPath === import.meta.url) {
  const paths = process.argv.slice(2);
  if (!paths.length) throw new Error('Usage: cargo-cache-key.mjs <Cargo.toml|Cargo.lock|config.toml|crates folder>...');
  const files = [];
  for (const path of paths) {
    const member = (await stat(resolve(path))).isDirectory();
    for (const file of member ? await manifestsUnder(resolve(path)) : [resolve(path)])
      files.push({ name: basename(file), text: await readFile(file, 'utf8'), member });
  }
  process.stdout.write(`${cargoCacheKey(files)}\n`);
}
