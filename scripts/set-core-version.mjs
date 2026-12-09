#!/usr/bin/env node
// Sets the release version of the Rust workspace: `native/core/Cargo.toml` [workspace.package] `version` (inherited only
// by the version-bearing shipped binaries `mixdog-cli` and `mixdog-entry`; library crates stay pinned at `0.0.0` so a
// release bump does not recompile them) and their entries in `native/core/Cargo.lock`, so a `--locked` build accepts it.
// Deploy runs it beside `npm version`; `scripts/check-release-version.mjs` checks that the versions agree afterwards.
//   node scripts/set-core-version.mjs 1.4.6
import { readFile, writeFile } from 'node:fs/promises';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';

import { workspaceVersion } from './check-release-version.mjs';

const DEFAULT_ROOT = resolve(dirname(fileURLToPath(import.meta.url)), '..');
const STRICT = /^(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)$/;
// Every lock that carries workspace-versioned crates: only `native/core/Cargo.lock` carries `mixdog-cli` and
// `mixdog-entry`. Library crates linked by path from outside locks (`native/mixdog-main-native`, `native/mixdog-spawn`)
// stay pinned at `0.0.0`.
export const CORE_VERSION_LOCKS = ['native/core/Cargo.lock'];
const escapeRegExp = (text) => text.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');

/** @returns {Promise<{from: string, lockEntries: number}>} */
export async function setCoreVersion(version, root = DEFAULT_ROOT) {
  if (!STRICT.test(version) || version === '0.0.0') {
    throw new Error(`not a strict non-zero MAJOR.MINOR.PATCH version: ${version}`);
  }
  const manifestPath = join(root, 'native/core/Cargo.toml');
  const lockPaths = CORE_VERSION_LOCKS.map((path) => join(root, path));
  const from = await workspaceVersion(manifestPath);
  if (from === '0.0.0') {
    throw new Error(`refusing to rewrite from reserved library placeholder version 0.0.0 in ${manifestPath}`);
  }

  const manifest = await readFile(manifestPath, 'utf8');
  const section = /(\[workspace\.package\][\s\S]*?^\s*version\s*=\s*")[^"]+(")/m;
  if (!section.test(manifest)) throw new Error(`no [workspace.package] version in ${manifestPath}`);
  await writeFile(manifestPath, manifest.replace(section, `$1${version}$2`));

  // A workspace crate has no `source` line; a registry crate that happens to carry the same version has one.
  const entry = new RegExp(
    `(\\[\\[package\\]\\]\\r?\\nname = "[^"]+"\\r?\\nversion = ")${escapeRegExp(from)}("\\r?\\n)(?!source = )`,
    'g'
  );
  let lockEntries = 0;
  for (const lockPath of lockPaths) {
    const lock = (await readFile(lockPath, 'utf8')).replace(entry, (_, head, tail) => {
      lockEntries += 1;
      return `${head}${version}${tail}`;
    });
    await writeFile(lockPath, lock);
  }
  return { from, lockEntries };
}

if (process.argv[1] && import.meta.url === pathToFileURL(resolve(process.argv[1])).href) {
  try {
    const { from, lockEntries } = await setCoreVersion(process.argv[2] ?? '');
    console.log(`[set-core-version] ${from} -> ${process.argv[2]} (${lockEntries} Cargo.lock entries)`);
  } catch (error) {
    console.error(`[set-core-version] ${error.message}`);
    process.exitCode = 1;
  }
}
