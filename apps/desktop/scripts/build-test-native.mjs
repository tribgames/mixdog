#!/usr/bin/env node
import { spawnSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import {
  copyFileSync,
  existsSync,
  mkdirSync,
  readdirSync,
  readFileSync,
  renameSync,
  rmSync,
  statSync,
  utimesSync,
} from 'node:fs';
import { dirname, extname, join, relative, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { STALE_TEMP_MS } from '../../../scripts/lib/stale-temp.mjs';

const root = resolve(fileURLToPath(new URL('../../..', import.meta.url)));
const crate = join(root, 'native', 'mixdog-main-native');
// The crate and what it links by path: the sources prepare-runtime hashes for the packaged copy.
const sourceRoots = [
  crate,
  join(root, 'native', 'core', 'crates', 'mixdog-browser-rules'),
  join(root, 'native', 'core', 'crates', 'mixdog-js'),
  // [patch.crates-io] of the crate's Cargo.toml: the collator it links is this vendored copy.
  join(root, 'native', 'core', 'vendor', 'icu_collator'),
];
const sourceFiles = [join(root, 'native', 'core', 'Cargo.toml')];
const libraryFile =
  { win32: 'mixdog_main_native.dll', darwin: 'libmixdog_main_native.dylib' }[process.platform] ??
  'libmixdog_main_native.so';
const releaseDir = join(process.env.CARGO_TARGET_DIR ?? join(crate, 'target'), 'release');
const library = join(releaseDir, libraryFile);
// Cargo rewrites the dep-info file on every successful build, also one that finds the library up to date and leaves it
// untouched (an edit of the workspace manifest outside what the module inherits from it): its time is the last check.
const depInfo = join(releaseDir, `${libraryFile.slice(0, libraryFile.lastIndexOf('.'))}.d`);

/** The files under `directory`, build output and dependencies left out. */
function* filesOf(directory) {
  const entries = readdirSync(directory, { withFileTypes: true });
  for (const entry of entries.sort((a, b) => (a.name < b.name ? -1 : 1))) {
    if (['dist', 'target', 'node_modules'].includes(entry.name)) continue;
    const path = join(directory, entry.name);
    if (entry.isDirectory()) yield* filesOf(path);
    else yield path;
  }
}
const listSources = () => [...sourceRoots.flatMap((directory) => [...filesOf(directory)]), ...sourceFiles];

const startedAt = new Date();
const newest = Math.max(...listSources().map((file) => statSync(file).mtimeMs));
const checked = Math.max(...[library, depInfo].filter(existsSync).map((file) => statSync(file).mtimeMs));
if (existsSync(library) && checked >= newest) process.exit(0);

// The checkouts of one PC share a cache (test-jsdom.mjs), and in it the modules built from sources they have in common.
// CI keeps the build folder itself.
const modules = fileURLToPath(new URL('../node_modules', import.meta.url));
const cache = process.env.MIXDOG_TEST_TSX_CACHE_DIR
  ? resolve(process.env.MIXDOG_TEST_TSX_CACHE_DIR)
  : existsSync(modules) && join(modules, '.cache', 'mixdog-tests');
const shared = !process.env.CI && cache ? join(cache, 'main-native') : null;

/** Where the module built from the sources as they are now is shared: named by all that decides what cargo makes. */
function sharedModule() {
  const key = createHash('sha256');
  const { RUSTFLAGS, CARGO_ENCODED_RUSTFLAGS, CARGO_BUILD_TARGET, RUSTUP_TOOLCHAIN } = process.env;
  key.update(
    JSON.stringify([
      process.platform,
      process.arch,
      ...[RUSTFLAGS, CARGO_ENCODED_RUSTFLAGS, CARGO_BUILD_TARGET, RUSTUP_TOOLCHAIN].map((value) => value ?? null),
    ])
  );
  for (const file of [...listSources(), join(root, 'rust-toolchain.toml')]) {
    const contents = readFileSync(file);
    key.update(`\n${relative(root, file).replaceAll('\\', '/')} ${contents.length}\n`).update(contents);
  }
  return join(shared, `${key.digest('hex')}${extname(libraryFile)}`);
}

/** Copied beside its place and renamed into it: nobody reads half a module, and a link cargo made there is not written through. */
function put(from, to, time) {
  const temporary = `${to}.${process.pid}.tmp`;
  mkdirSync(dirname(to), { recursive: true });
  try {
    copyFileSync(from, temporary);
    utimesSync(temporary, time, time);
    renameSync(temporary, to);
  } finally {
    rmSync(temporary, { force: true });
  }
}

const built = shared ? sharedModule() : null;
if (built && existsSync(built)) {
  let taken = false;
  try {
    // As old as the look at the sources: one edited since is newer.
    put(built, library, startedAt);
    taken = true;
    const now = new Date();
    utimesSync(built, now, now);
  } catch (error) {
    console.error(
      `[build-test-native] The shared module could not be ${taken ? 'marked as taken' : 'taken'}: ${error.message}`
    );
  }
  if (taken) {
    console.log(`[build-test-native] took ${libraryFile}, built before from the same sources`);
    process.exit(0);
  }
}

console.log(`[build-test-native] building ${libraryFile} (cargo build --release in native/mixdog-main-native)`);
// The crate's own folder is the working directory: its .cargo/config.toml sets the Windows linker and static CRT.
const cargo = spawnSync('cargo', ['build', '--locked', '--release'], {
  cwd: crate,
  env: { ...process.env, __CARGO_TEMPORARY_BUILD_DIR_NEW_LAYOUT_OPT_OUT: '1' },
  stdio: 'inherit',
});
if (cargo.error || cargo.status !== 0) {
  console.error(
    `[build-test-native] The native module could not be built: ${cargo.error?.message ?? `cargo exited ${cargo.status}`}.`
  );
  process.exit(1);
}
if (built && existsSync(library)) {
  try {
    // Sources edited while cargo ran may not be what it built.
    if (sharedModule() === built) {
      put(library, built, new Date());
      for (const name of readdirSync(shared)) {
        const other = join(shared, name);
        const taken = statSync(other, { throwIfNoEntry: false })?.mtimeMs ?? Date.now();
        if (Date.now() - taken > STALE_TEMP_MS) rmSync(other, { force: true });
      }
    }
  } catch (error) {
    console.error(`[build-test-native] Built, but not shared with other checkouts: ${error.message}`);
  }
}
