#!/usr/bin/env node
// Runs the pinned local Biome linter over files changed against HEAD plus untracked files.
//
// Usage: npm run lint:changed [-- <biome lint flags...>]
import { execFileSync, spawnSync } from 'node:child_process';
import { existsSync, realpathSync, statSync } from 'node:fs';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';

const ROOT = resolve(dirname(fileURLToPath(import.meta.url)), '..');
const MAX_BATCH_CHARS = 20_000;

function splitNull(buffer) {
  return buffer.toString('utf8').split('\0').filter(Boolean);
}

export function listChangedFiles(root = ROOT, { runGit = execFileSync, isFile } = {}) {
  const checkFile =
    isFile ??
    ((rel) => {
      try {
        return statSync(join(root, rel)).isFile();
      } catch {
        return false;
      }
    });
  const git = (args) =>
    splitNull(runGit('git', args, { cwd: root, maxBuffer: 1 << 26, stdio: ['ignore', 'pipe', 'pipe'] }));
  const changed = git(['diff', '--name-only', '--diff-filter=d', '-z', 'HEAD']);
  const untracked = git(['ls-files', '--others', '--exclude-standard', '-z']);
  const seen = new Set();
  const out = [];
  for (const rel of [...changed, ...untracked]) {
    if (seen.has(rel)) continue;
    seen.add(rel);
    if (checkFile(rel)) out.push(rel);
  }
  return out;
}

export function chunkPaths(paths, maxChars = MAX_BATCH_CHARS) {
  const batches = [];
  let current = [];
  let chars = 0;
  for (const p of paths) {
    const cost = p.length + 3;
    if (current.length > 0 && chars + cost > maxChars) {
      batches.push(current);
      current = [];
      chars = 0;
    }
    current.push(p);
    chars += cost;
  }
  if (current.length > 0) batches.push(current);
  return batches;
}

export function resolveBiomeBin(root = ROOT, fileExists = existsSync) {
  const bin = join(root, 'node_modules', '@biomejs', 'biome', 'bin', 'biome');
  if (!fileExists(bin)) {
    throw new Error(`local @biomejs/biome binary not found at ${bin}; run npm install at the repo root`);
  }
  return bin;
}

export function runLintChanged({
  argv = process.argv.slice(2),
  root = ROOT,
  files = listChangedFiles(root),
  biomeBin = resolveBiomeBin(root),
  runBiome = (bin, args) => {
    const result = spawnSync(process.execPath, [bin, ...args], {
      cwd: root,
      stdio: 'inherit',
      windowsHide: true,
    });
    if (result.error) throw result.error;
    return result.status ?? 1;
  },
  maxBatchChars = MAX_BATCH_CHARS,
  log = console.log,
} = {}) {
  if (files.length === 0) {
    log('[lint:changed] no changed files');
    return 0;
  }
  let exitCode = 0;
  for (const batch of chunkPaths(files, maxBatchChars)) {
    const code = runBiome(biomeBin, ['lint', '--no-errors-on-unmatched', ...argv, ...batch]);
    if (code !== 0 && exitCode === 0) exitCode = code;
  }
  return exitCode;
}

function isFileEntry(entry) {
  if (!entry || entry === '-') return false;
  try {
    return import.meta.url === pathToFileURL(realpathSync(entry)).href;
  } catch {
    return false;
  }
}

if (import.meta.main ?? isFileEntry(process.argv[1])) {
  process.exit(runLintChanged());
}
