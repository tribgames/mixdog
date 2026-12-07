// `--changed` follows relative imports, literal file URLs and explicit
// `// @test-input ./path` declarations for paths assembled at runtime. A
// trailing slash in a declaration covers changed files under that directory.
import { execFileSync } from 'node:child_process';
import { existsSync, readdirSync, readFileSync, realpathSync, statSync } from 'node:fs';
import { dirname, isAbsolute, join, relative, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

// A statement that is type-only as a whole (`import type … from`, `export type … from`) is erased before the test
// runs and is no edge; `import { type A, b }` loads its module and stays one.
const RELATIVE_IMPORT =
  /(?:\bimport\b(?!\s+type\s+(?:[{*]|(?!from\s*['"])[\w$]))\s*(?:[^'"()]*?\bfrom\s*)?|\bexport\b(?!\s+type\s+[{*])\s+[^'"()]*?\bfrom\s*|\bimport\s*\(\s*|\brequire\s*\(\s*)['"](\.{1,2}\/[^'"]+)['"]/g;
const FILE_URL = /\bnew\s+URL\s*\(\s*(['"])(\.{1,2}\/[^'"]+)\1\s*,\s*import\.meta\.url\s*,?\s*\)/g;
const TEST_INPUT = /^[ \t]*\/\/[ \t]+@test-input[ \t]+(\.{1,2}\/[^\r\n]+)$/gm;
const SUFFIXES = ['', '.mjs', '.js', '.ts', '.tsx', '.mts', '.cjs', '/index.mjs', '/index.js', '/index.ts'];
const SOURCE = /\.(?:mjs|cjs|js|ts|tsx|mts)$/;

const toPosix = (path) => path.replaceAll('\\', '/');

function gitLines(args, cwd) {
  return execFileSync('git', args, { cwd, encoding: 'utf8' }).split('\0').filter(Boolean);
}

function findGitRoot(cwd) {
  try {
    return execFileSync('git', ['rev-parse', '--show-toplevel'], {
      cwd,
      encoding: 'utf8',
      stdio: ['ignore', 'pipe', 'ignore'],
    }).replace(/\r?\n$/, '');
  } catch {
    return null;
  }
}

function safeRealpath(path) {
  try {
    return realpathSync(path);
  } catch {
    return resolve(path);
  }
}

/** Repo-wide changes relative to cwd: this package's tests may read sibling packages or repo assets. */
export function changedFiles(cwd = process.cwd(), since = 'HEAD') {
  const root = execFileSync('git', ['rev-parse', '--show-toplevel'], { cwd, encoding: 'utf8' }).replace(/\r?\n$/, '');
  const tracked = gitLines(['diff', '--name-only', '--no-relative', '--no-renames', '-z', since, '--'], root);
  // A two-endpoint range (A..B or A...B) compares commits, not the working tree.
  const untracked = since.includes('..') ? [] : gitLines(['ls-files', '--others', '--exclude-standard', '-z'], root);
  return [...new Set([...tracked, ...untracked].map((file) => toPosix(relative(cwd, join(root, file)))))].sort();
}

/** Read explicit changed paths from a file (one per line or NUL-separated; "-" reads stdin). */
export function readChangedPathsFile(filePath, cwd = process.cwd()) {
  const content = readFileSync(filePath === '-' ? 0 : resolve(cwd, filePath), 'utf8');
  const raw = content.includes('\0') ? content.split('\0') : content.split(/\r?\n/);
  return raw.filter((line) => line.trim().length > 0);
}

const SKIP_WALK_DIRS = new Set(['.git', 'node_modules']);

function isDirectory(path) {
  try {
    return statSync(path).isDirectory();
  } catch {
    return false;
  }
}

function collectFilesInDir(dir, out, visited = new Set()) {
  const realDir = safeRealpath(dir);
  if (visited.has(realDir)) return;
  visited.add(realDir);
  for (const entry of readdirSync(dir, { withFileTypes: true })) {
    const full = join(dir, entry.name);
    if (entry.isDirectory()) {
      if (!SKIP_WALK_DIRS.has(entry.name)) collectFilesInDir(full, out, visited);
    } else if (entry.isFile()) {
      out.push(full);
    } else if (entry.isSymbolicLink()) {
      try {
        const stats = statSync(full);
        if (stats.isDirectory()) {
          if (!SKIP_WALK_DIRS.has(entry.name)) collectFilesInDir(full, out, visited);
        } else if (stats.isFile()) {
          out.push(full);
        }
      } catch {
        // Ignore dangling symlink.
      }
    }
  }
}

function resolveCandidates(raw, realCwd, realRoot, cwdInRoot, inSubdirOfRoot) {
  const slash = raw.replaceAll('\\', '/');
  if (isAbsolute(raw)) {
    return [existsSync(raw) ? safeRealpath(raw) : resolve(raw)];
  }
  if (slash === '.' || slash === '..' || slash.startsWith('./') || slash.startsWith('../')) {
    return [resolve(realCwd, raw)];
  }
  const cwdCandidate = resolve(realCwd, raw);
  if (!inSubdirOfRoot) return [cwdCandidate];

  const rootCandidate = resolve(realRoot, raw);
  const cwdExists = existsSync(cwdCandidate);
  const rootExists = existsSync(rootCandidate);
  // Keep both when cwd-relative and repo-relative interpretations both exist,
  // so an explicit git-diff path like `package.json` from a workspace subdir
  // cannot silently shadow the repo-root file.
  if (cwdExists && rootExists) return [cwdCandidate, rootCandidate];
  if (cwdExists) return [cwdCandidate];
  if (rootExists) return [rootCandidate];

  const underCwdPrefix = slash === cwdInRoot || slash.startsWith(`${cwdInRoot}/`);
  if (underCwdPrefix) return [rootCandidate];
  const hasSlash = slash.includes('/');
  const firstSeg = hasSlash ? slash.split('/')[0] : '';
  const hasCwdTop = hasSlash ? existsSync(join(realCwd, firstSeg)) : true;
  const hasRootTop = hasSlash ? existsSync(join(realRoot, firstSeg)) : true;
  if (hasRootTop && !hasCwdTop) return [rootCandidate];
  if (hasCwdTop && !hasRootTop) return [cwdCandidate];
  return [cwdCandidate, rootCandidate];
}

/** Normalize explicit changed paths (cwd-relative, repo-relative or absolute) to sorted POSIX paths relative to cwd. */
export function normalizeChangedPaths(paths, cwd = process.cwd()) {
  const resolvedCwd = resolve(cwd);
  const realCwd = safeRealpath(resolvedCwd);
  const root = findGitRoot(resolvedCwd);
  const realRoot = root ? safeRealpath(root) : null;
  const cwdInRoot = realRoot && relative(realRoot, realCwd) !== '' ? toPosix(relative(realRoot, realCwd)) : null;
  const inSubdirOfRoot = Boolean(cwdInRoot && cwdInRoot !== '..' && !cwdInRoot.startsWith('../'));
  const out = new Set();
  for (const raw of paths) {
    if (!raw) continue;
    for (const candidate of resolveCandidates(raw, realCwd, realRoot, cwdInRoot, inSubdirOfRoot)) {
      if (isDirectory(candidate)) {
        const files = [];
        collectFilesInDir(candidate, files);
        for (const file of files) {
          const rel = toPosix(relative(realCwd, file));
          if (rel) out.add(rel);
        }
      } else {
        const rel = toPosix(relative(realCwd, candidate));
        if (rel) out.add(rel);
      }
    }
  }
  return [...out].sort();
}

/** Local module paths passed via `--import` in nodeArgs, normalized to POSIX paths relative to cwd. */
export function extractImportPreloads(nodeArgs, cwd = process.cwd()) {
  const preloads = [];
  for (let i = 0; i < nodeArgs.length; i++) {
    const arg = nodeArgs[i];
    let spec = null;
    if (arg === '--import') spec = nodeArgs[++i];
    else if (arg.startsWith('--import=')) spec = arg.slice('--import='.length);
    if (!spec) continue;
    let resolved = null;
    if (spec.startsWith('file://')) {
      try {
        resolved = fileURLToPath(spec);
      } catch {
        continue;
      }
    } else {
      const slash = spec.replaceAll('\\', '/');
      if (isAbsolute(spec) || slash.startsWith('./') || slash.startsWith('../')) {
        resolved = resolve(cwd, spec);
      }
    }
    if (resolved) preloads.push(toPosix(relative(cwd, resolved)));
  }
  return [...new Set(preloads)];
}

function isFile(path) {
  try {
    return statSync(path).isFile();
  } catch {
    return false;
  }
}

// Keep removed candidates before the first live match: a deleted `.mjs` must
// still select the test if extensionless lookup now falls through to `.ts`.
function addImportTargets(targets, cwd, base, changed, isLiveFile) {
  for (const suffix of SUFFIXES) {
    const candidate = `${base}${suffix}`;
    const path = toPosix(relative(cwd, candidate));
    const live = isLiveFile(candidate);
    if (live || changed.has(path)) targets.add(path);
    if (live) break;
  }
}

export function createImportGraph(cwd = process.cwd(), changed = new Set()) {
  const edges = new Map();
  // A shared module is probed by its importers and again when it is read.
  // Reuse the result for this graph only, including failed suffix probes.
  const fileStatus = new Map();
  const isLiveFile = (path) => {
    if (!fileStatus.has(path)) fileStatus.set(path, isFile(path));
    return fileStatus.get(path);
  };
  return (file) => {
    if (edges.has(file)) return edges.get(file);
    const source = join(cwd, file);
    const text = SOURCE.test(file) && isLiveFile(source) ? readFileSync(source, 'utf8') : '';
    const targets = new Set();
    const from = dirname(file);
    for (const match of text.matchAll(RELATIVE_IMPORT)) {
      addImportTargets(targets, cwd, join(cwd, from, match[1]), changed, isLiveFile);
    }
    const addFile = (specifier) => {
      const absolute = join(cwd, from, specifier);
      const path = toPosix(relative(cwd, absolute));
      if (changed.has(path) || isLiveFile(absolute)) targets.add(path);
    };
    for (const match of text.matchAll(FILE_URL)) addFile(match[2]);
    for (const match of text.matchAll(TEST_INPUT)) {
      const specifier = match[1].trimEnd();
      if (specifier.endsWith('/')) {
        const directory = join(cwd, from, specifier);
        for (const path of changed) {
          const child = toPosix(relative(directory, join(cwd, path)));
          if (child && child !== '..' && !child.startsWith('../')) targets.add(path);
        }
      } else {
        addFile(specifier);
      }
    }
    const list = [...targets];
    edges.set(file, list);
    return list;
  };
}

/**
 * Full reachability analysis from testFiles (and any `--import` preloads that
 * run before every test) to changed files.
 */
export function analyzeChangedTests(testFiles, changed, cwd = process.cwd(), { importsOf, preloads = [] } = {}) {
  const changedSet = new Set(changed.map(toPosix));
  const testList = testFiles.map(toPosix);
  // Nothing changed: no test can be reached, so skip reading the whole graph.
  if (!changedSet.size) {
    return {
      selected: [],
      unreached: [],
      affectedPreloads: [],
      seen: new Set(),
      importers: new Map(),
      testList,
      preloadList: [],
    };
  }
  const imports = importsOf ?? createImportGraph(cwd, changedSet);
  const preloadList = testList.length ? [...new Set(preloads.map(toPosix))] : [];
  // Every module the tests (or their preloads) import, with who imports it:
  // reachability then runs backwards from the changed files, which stays exact
  // through import cycles.
  const seen = new Set();
  const importers = new Map();
  const stack = [...testList, ...preloadList];
  while (stack.length) {
    const file = stack.pop();
    if (seen.has(file)) continue;
    seen.add(file);
    for (const target of imports(file)) {
      if (!importers.has(target)) importers.set(target, []);
      importers.get(target).push(file);
      if (!seen.has(target)) stack.push(target);
    }
  }
  const affected = new Set();
  const queue = [...changedSet].filter((file) => seen.has(file));
  while (queue.length) {
    const file = queue.pop();
    if (affected.has(file)) continue;
    affected.add(file);
    queue.push(...(importers.get(file) || []));
  }
  const affectedPreloads = preloadList.filter((file) => affected.has(file));
  const selected = affectedPreloads.length ? [...testFiles] : testFiles.filter((file) => affected.has(toPosix(file)));
  const unreached = [...changedSet].filter((file) => !seen.has(file));
  return { selected, unreached, affectedPreloads, seen, importers, testList, preloadList };
}

/** Test files in an analysis that reach one specific changed file (directly or through a preload). */
export function reachingTestsFor(analysis, changedFile) {
  const target = toPosix(changedFile);
  if (!analysis.seen?.has(target)) return [];
  const reached = new Set();
  const queue = [target];
  while (queue.length) {
    const file = queue.pop();
    if (reached.has(file)) continue;
    reached.add(file);
    queue.push(...(analysis.importers.get(file) || []));
  }
  if (analysis.preloadList.some((file) => reached.has(file))) return [...analysis.testList];
  return analysis.testList.filter((file) => reached.has(file));
}

/**
 * The test files that reach a changed file through static imports (or a
 * `--import` preload), and the changed files no test or preload reaches.
 */
export function selectChangedTests(testFiles, changed, cwd = process.cwd(), importsOfOrOptions) {
  const options =
    typeof importsOfOrOptions === 'function' ? { importsOf: importsOfOrOptions } : (importsOfOrOptions ?? {});
  const { selected, unreached } = analyzeChangedTests(testFiles, changed, cwd, options);
  return { selected, unreached };
}
