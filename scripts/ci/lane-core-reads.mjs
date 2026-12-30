#!/usr/bin/env node
// The core paths the desktop and root lanes read, against the paths that select those lanes (release-gate.yml `paths`:
// DESKTOP_RE and RUNTIME_RE). A push of core sources selects a lane only when its change is one the lane reads, so a test or
// script of a lane that reads a core path its pattern does not cover would go untested by that push: this names it.
//
// A read is a path spelled in a source of the lane (a string `native/core/...`, relative climbs included, or the segments
// of a `join('native', 'core', ...)` call), outside comments, that names a tracked file or a folder holding tracked files.
// A path no tracked file is under is a fixture of a test, not a read. A folder read counts every tracked file under it.
//
// Usage: DESKTOP_RE=<ERE> RUNTIME_RE=<ERE> node scripts/ci/lane-core-reads.mjs   (exit 1 and the problems on stderr)
import { execFileSync } from 'node:child_process';
import { readFileSync } from 'node:fs';
import { posix } from 'node:path';
import { pathToFileURL } from 'node:url';

const CODE = /\.(?:[cm]?js|jsx|ts|tsx)$/;
const TEST = /\.test\.(?:[cm]?js|jsx|ts|tsx)$/;
/** The test files of each lane, by the lane's pattern name; a lane reads them and the modules they import. */
export const LANES = {
  DESKTOP_RE: (path) => path.startsWith('apps/desktop/'),
  // scripts/ci is the gate's own tooling (a change to it is the full gate): its tests run on fixture trees, and its check of
  // the real core's reads runs in `checks` (core-inputs.mjs). scripts/rust-core runs in core-real.
  RUNTIME_RE: (path) =>
    /^(?:src|scripts|packages|bin|apps\/mixdogd-npm)\//.test(path) && !/^scripts\/(?:ci|rust-core)\//.test(path),
};
/** Root tests that read the whole core by design: `checks` runs them on every event but a release commit's (release-gate.yml). */
export const WHOLE_CORE_READERS = ['scripts/set-core-version.test.mjs'];
// Sources that spell a core path without reading the repository's copy of it, each with what it does instead.
export const NOT_READS = {
  'apps/desktop/scripts/dev-isolated.mjs': 'classifies stack paths that contain native/core/crates; reads no core file',
  'apps/desktop/scripts/dev-fast-direct.test.mjs': 'builds its core tree under a temporary root',
  'apps/desktop/scripts/dev-isolated-lifecycle.slow.test.mjs': 'builds a fake repository under a temporary root',
  'scripts/check-machine-paths.mjs':
    'names the corpus files it exempts; its scan of every tracked file runs in `checks` on every event',
  'scripts/ci/core-inputs.mjs':
    'names the core sources whose reads it lists; `checks` holds the list to them on every push',
  'scripts/ci/core-select.mjs':
    'reads the crates in `changes` and in the local gate; the root tests that import it pass their own',
  'scripts/ci/gate-proof.mjs': 'reads its files at the two commits under proof through git; its tests pass their own',
};

// What the lanes' loaders (tsx, electron-vite, Node) try for a relative specifier: the path itself, with each extension, a
// `.js` written for its TypeScript source, and a folder's index file.
const EXTENSIONS = ['.ts', '.tsx', '.mts', '.cts', '.mjs', '.js', '.cjs', '.jsx'];
function resolveSpecifier(known, from, spec) {
  const base = posix.normalize(posix.join(posix.dirname(from), spec.replace(/[?#].*$/, '')));
  const candidates = [base, ...EXTENSIONS.map((ext) => base + ext), ...EXTENSIONS.map((ext) => `${base}/index${ext}`)];
  if (/\.[cm]?jsx?$/.test(base)) {
    const stem = base.replace(/\.[cm]?jsx?$/, '');
    candidates.push(...['.ts', '.tsx', '.mts', '.cts'].map((ext) => stem + ext));
  }
  return candidates.find((path) => known.has(path) && CODE.test(path));
}

// Static and dynamic imports, re-exports, side-effect imports and require().
const SPECIFIER = /(?:\bfrom\s*|\bimport\s*\(\s*|\bimport\s+|\brequire\s*\(\s*)['"](\.{1,2}\/[^'"]+)['"]/g;

/**
 * The files the named npm scripts of a package start (a path token of their command), following `npm run <name>`: what the
 * lanes run through npm (the install hooks, the test lanes, the desktop's typecheck and build).
 */
function scriptEntries(known, read, dir, names) {
  const manifest = posix.join(dir, 'package.json');
  if (!known.has(manifest)) return [];
  const scripts = JSON.parse(read(manifest)).scripts ?? {};
  const entries = [];
  const pending = [...names];
  const done = new Set();
  while (pending.length) {
    const name = pending.pop();
    if (done.has(name) || scripts[name] === undefined) continue;
    done.add(name);
    const command = String(scripts[name]);
    pending.push(`pre${name}`, `post${name}`);
    for (const [, next] of command.matchAll(/\bnpm (?:run |run-script )?([\w:.-]+)/g)) pending.push(next);
    for (const [token] of command.matchAll(/[\w./-]+\.(?:[cm]?js|[cm]?ts|tsx)\b/g)) {
      const path = posix.normalize(posix.join(dir, token));
      if (known.has(path)) entries.push(path);
    }
  }
  return entries;
}
const LANE_SCRIPTS = {
  '.': ['preinstall', 'install', 'postinstall', 'prepare', 'test', 'test:slow'],
  'apps/desktop': [
    'preinstall',
    'install',
    'postinstall',
    'prepare',
    'test',
    'test:slow',
    'typecheck',
    'build',
    'build:fast',
  ],
  'apps/mixdogd-npm': ['preinstall', 'install', 'postinstall', 'prepare', 'test'],
};

/**
 * What a lane runs or loads: its tests, the scripts its packages' npm scripts start, the desktop's build config and every
 * source the desktop's typecheck and bundle compile, and every module those import by a relative path, transitively.
 */
export function laneSources(tracked, read, inLane) {
  const known = new Set(tracked);
  const seeds = tracked.filter(
    (path) =>
      inLane(path) &&
      CODE.test(path) &&
      (TEST.test(path) || /^apps\/desktop\/(?:src\/|[^/]+\.config\.[cm]?[jt]s$)/.test(path))
  );
  for (const [dir, names] of Object.entries(LANE_SCRIPTS))
    seeds.push(...scriptEntries(known, read, dir, names).filter(inLane));
  return withImports(known, read, seeds).sort();
}

/** The sources in `seeds` and every module they import by a relative path, transitively. */
export function withImports(known, read, seeds) {
  const seen = new Set(seeds);
  const queue = [...seen];
  while (queue.length) {
    const file = queue.pop();
    for (const [, spec] of read(file).matchAll(SPECIFIER)) {
      const target = resolveSpecifier(known, file, spec);
      if (target && !seen.has(target)) {
        seen.add(target);
        queue.push(target);
      }
    }
  }
  return [...seen];
}

const stripComments = (text) => text.replace(/\/\*[\s\S]*?\*\//g, '').replace(/(^|[^:'"`\\])\/\/.*$/gm, '$1');

/** The core paths a source spells, normalized and repository-relative. */
export function corePathsOf(text) {
  const code = stripComments(text);
  const found = new Set();
  const add = (raw) => {
    const at = raw.indexOf('native/core/');
    if (at < 0) return;
    const path = posix.normalize(raw.slice(at)).replace(/\/+$/, '');
    if (path.startsWith('native/core/')) found.add(path);
  };
  for (const [match] of code.matchAll(/native\/core\/[\w./@-]*/g)) add(match.replace(/[.]+$/, ''));
  for (const match of code.matchAll(/['"]native['"]\s*,\s*['"]core['"]((?:\s*,\s*['"][^'"]+['"])+)/g)) {
    const segments = [...match[1].matchAll(/['"]([^'"]+)['"]/g)].map((part) => part[1]);
    add(['native', 'core', ...segments].join('/'));
  }
  return [...found];
}

/**
 * What the lanes read of the core that their patterns do not cover.
 * @param {string[]} tracked every tracked path
 * @param {(path: string) => string} read
 * @param {Record<string, RegExp>} patterns DESKTOP_RE and RUNTIME_RE
 */
export function laneReadProblems(tracked, read, patterns) {
  const core = tracked.filter((path) => path.startsWith('native/core/'));
  const problems = [];
  for (const [name, inLane] of Object.entries(LANES)) {
    const pattern = patterns[name];
    for (const file of laneSources(tracked, read, inLane)) {
      if (NOT_READS[file] || WHOLE_CORE_READERS.includes(file)) continue;
      for (const path of corePathsOf(read(file))) {
        const under = core.filter((entry) => entry === path || entry.startsWith(`${path}/`));
        const missed = under.filter((entry) => !pattern.test(entry));
        if (missed.length)
          problems.push(
            `${file} reads ${path}, and ${name} does not select its lane for ${missed.length === 1 ? missed[0] : `${missed.length} of its files (${missed[0]}, ...)`}`
          );
      }
    }
  }
  return problems;
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  const patterns = Object.fromEntries(Object.keys(LANES).map((name) => [name, new RegExp(process.env[name] ?? '')]));
  for (const name of Object.keys(LANES))
    if (!process.env[name]) throw new Error(`${name} is not set: pass the lane patterns of release-gate.yml \`paths\``);
  const tracked = execFileSync('git', ['ls-files', '-z'], { encoding: 'utf8', maxBuffer: 1 << 28 })
    .split('\0')
    .filter(Boolean);
  const problems = laneReadProblems(tracked, (path) => readFileSync(path, 'utf8'), patterns);
  for (const problem of problems) console.error(`::error::${problem}`);
  if (problems.length) process.exit(1);
}
