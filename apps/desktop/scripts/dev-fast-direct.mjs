import { execFile } from 'node:child_process';
import { createHash } from 'node:crypto';
import { readdirSync } from 'node:fs';
import { chmod, cp, mkdir, open, readFile, readdir, rename, rm, stat, symlink, writeFile } from 'node:fs/promises';
import { createRequire } from 'node:module';
import { basename, dirname, join, relative, resolve, sep } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { promisify } from 'node:util';

import { extractFile, listPackage, statFile } from '@electron/asar';
import { createAsarPackage } from './asar-pack.mjs';
import { DEPLOY_BUILD_ENV } from './deploy-core-artifact.mjs';
import { treeDigest } from './stage-js-bundle.mjs';
import { assertBuiltOutputPathsInAsar } from './verify-built-paths.mjs';

export { assertBuiltOutputPathsInAsar };

const require = createRequire(import.meta.url);
const { readAsarHeader } = require('app-builder-lib/out/asar/asar.js');
const { NtExecutable, NtExecutableResource, Resource } = require('resedit');

const desktopDir = resolve(dirname(fileURLToPath(import.meta.url)), '..');
const repoRoot = resolve(desktopDir, '../..');
// 3: the Node daemon group and the installed `fast-runtime` tree are gone; the core is `resources/core/mixdogd`.
// 4: the package ships no runtime.asar (the installed runtime is the real-file tree under runtime.asar.unpacked).
// A state written by an older schema never matches, so the first deploy over an older install is a complete one.
const schemaVersion = 4;
const desktopPackageManifest = join(desktopDir, 'package.json');

export function asarPath(path) {
  return String(path).replace(/[\\/]+/g, sep);
}

// A native binding cannot load from inside the archive; asar matches unpackDir with minimatch, which takes `/` on Windows.
export const koffiBindingPath = `node_modules/@koromix/koffi-${process.platform}-${process.arch}/${process.platform}_${process.arch}/koffi.node`;

export function fastDirectAsarOptions() {
  return {
    unpackDir: '{out/renderer,node_modules/koffi,node_modules/@koromix/koffi-*}',
  };
}

/** The files whose bytes identify the installed runtime: the real-file package and the record of the closure
 *  the install skipped (the package ships no archive of it). */
export function fastDirectRuntimeIdentityFiles(installedResources) {
  const modules = join(installedResources, 'runtime.asar.unpacked', 'node_modules');
  return [join(modules, 'mixdog', 'package.json'), join(modules, 'mixdog-core-closure.json')];
}

/** Replaces the old archive-byte hash: cover every real payload file, not just two
 * manifests whose contents stay unchanged when an installed dependency is damaged. */
export async function hashInstalledRuntime(installedResources) {
  return treeDigest(join(installedResources, 'runtime.asar.unpacked', 'node_modules'));
}

// What a plan's `core` was built from, besides its artifact: the core's sources (`sources`, the Office templates among
// them), the templates it installs (`templates`) and, for a prebuilt binary, the binary's bytes (`hash`).
const coreInputKeys = ['sources', 'templates', 'hash'];

export function changedPlanGroups(planned = {}, current = {}) {
  return Object.keys(current).filter((name) =>
    name === 'core'
      ? coreInputKeys.some((key) => key in current.core && planned?.core?.[key] !== current.core[key])
      : planned?.[name]?.hash !== current?.[name]?.hash
  );
}

function packagedAsarPosixPath(entry) {
  return String(entry).replaceAll('\\', '/').replace(/^\//, '');
}

function packagedAsarFileSet(archivePath) {
  const files = new Set();
  for (const entry of listPackage(archivePath)) {
    const posix = packagedAsarPosixPath(entry);
    if (posix) files.add(posix);
  }
  return files;
}

function nodeModuleSearchDirs(fromDir) {
  const dirs = [];
  let current = fromDir;
  while (true) {
    dirs.push(current ? `${current}/node_modules` : 'node_modules');
    if (!current) break;
    const slash = current.lastIndexOf('/');
    current = slash === -1 ? '' : current.slice(0, slash);
  }
  return dirs;
}

function productionDependencyEntries(manifest) {
  const objectKeys = (value) => (value && typeof value === 'object' && !Array.isArray(value) ? Object.keys(value) : []);
  const optional = new Set(objectKeys(manifest?.optionalDependencies));
  return [...new Set([...objectKeys(manifest?.dependencies), ...optional])]
    .sort()
    .map((name) => ({ name, optional: optional.has(name) }));
}

async function readPackagedPackageJson(archivePath, asarFiles, unpackedRoot, packageDir) {
  const posixPath = packageDir ? `${packageDir}/package.json` : 'package.json';
  if (asarFiles.has(posixPath)) {
    const filename = asarPath(posixPath);
    const meta = statFile(archivePath, filename, false);
    if (!meta.unpacked) {
      return JSON.parse(extractFile(archivePath, filename).toString('utf8'));
    }
  }
  if (!unpackedRoot) return null;
  try {
    return JSON.parse(await readFile(join(unpackedRoot, ...posixPath.split('/')), 'utf8'));
  } catch (error) {
    if (error?.code !== 'ENOENT') throw error;
    return null;
  }
}

export class MissingProductionDependencyError extends Error {
  constructor(chain) {
    super(`Packaged app.asar is missing production dependency ${chain.join(' > ')}`);
    this.name = 'MissingProductionDependencyError';
    this.chain = chain;
  }
}

export function planForceFullForMissingProductionDependency(error) {
  if (!(error instanceof MissingProductionDependencyError)) throw error;
  return true;
}

/**
 * Verify that `archivePath` contains the recursive production dependency
 * closure of its packaged package.json (`dependencies` + `optionalDependencies`).
 * Packages listed in asarUnpack are satisfied from the sibling
 * `app.asar.unpacked` tree, or from `unpackedPackages` when the caller will
 * stage them there. Missing optional deps are allowed.
 */
export async function assertPackagedProductionDependencyClosure(archivePath, options = {}) {
  const asarFiles = packagedAsarFileSet(archivePath);
  const unpackedRoot = Object.hasOwn(options, 'unpackedDir') ? options.unpackedDir : `${archivePath}.unpacked`;
  const unpackedPackages = new Set(options.unpackedPackages || []);
  const unpackedAllowlist = Symbol('unpacked-allowlist');
  const manifests = new Map();
  const visited = new Set();

  const readManifest = async (packageDir) => {
    const key = packageDir || '.';
    if (manifests.has(key)) return manifests.get(key);
    const manifest = await readPackagedPackageJson(archivePath, asarFiles, unpackedRoot, packageDir);
    manifests.set(key, manifest);
    return manifest;
  };

  const resolvePackage = async (fromDir, name) => {
    for (const modulesDir of nodeModuleSearchDirs(fromDir)) {
      const candidate = `${modulesDir}/${name}`;
      if (await readManifest(candidate)) return candidate;
    }
    if (unpackedPackages.has(name)) return unpackedAllowlist;
    return null;
  };

  const walk = async (packageDir, chain) => {
    const key = packageDir || '.';
    if (visited.has(key)) return;
    visited.add(key);
    const manifest = await readManifest(packageDir);
    if (!manifest) {
      if (chain.length === 0) throw new Error('Packaged app.asar is missing package.json');
      throw new MissingProductionDependencyError(chain);
    }
    for (const { name, optional } of productionDependencyEntries(manifest)) {
      const resolved = await resolvePackage(packageDir, name);
      if (resolved === unpackedAllowlist) continue;
      if (resolved == null) {
        if (optional) continue;
        throw new MissingProductionDependencyError([...chain, name]);
      }
      await walk(resolved, [...chain, name]);
    }
  };

  await walk('', []);
}

const repoPackageManifest = join(repoRoot, 'package.json');
const browserImportNativeFileNames = [
  'mixdog-browser-import.exe',
  'bitwarden_chromium_import_helper.exe',
  'LICENSE_GPL.txt',
  'browser-import-NOTICE.txt',
];
const runtimeDependencyInputs = [
  join(repoRoot, 'package.json'),
  join(repoRoot, 'package-lock.json'),
  join(desktopDir, 'package-lock.json'),
  join(repoRoot, 'scripts', 'prune-embedding-runtime.mjs'),
  join(repoRoot, 'scripts', 'prune-desktop-runtime.mjs'),
  join(repoRoot, 'scripts', 'native-binary-arch.mjs'),
  join(repoRoot, 'scripts', 'native-tool-download.mjs'),
  join(repoRoot, 'scripts', 'runtime-dependency-cache-key.mjs'),
  join(desktopDir, 'scripts', 'prepare-runtime.mjs'),
  join(desktopDir, 'scripts', 'prepare-fast-runtime-code.mjs'),
  join(desktopDir, 'scripts', 'cli-args.mjs'),
  join(desktopDir, 'scripts', 'runtime-package-payload.mjs'),
  join(repoRoot, 'native', 'mixdog-browser-import'),
  join(repoRoot, 'native', 'mixdog-computer'),
  join(repoRoot, 'native', 'mixdog-secure-desktop'),
  join(repoRoot, 'native', 'mixdog-window'),
];
/** What decides the bytes of a prebuilt `mixdogd` (`-CoreBinary`, stamped with these): the workspace with its vendored
 *  crates, the toolchain pin, and what mixdogd.d names outside the workspace (the crates beside it, `include_str!`
 *  targets, build-script rules). A deploy that builds its core keys the artifact by its own dep-info instead
 *  (deploy-core-artifact.mjs). `root` is the checkout the core is built in. */
export function coreInputs(root) {
  return [
    join(root, 'rust-toolchain.toml'),
    join(root, 'native', 'core'),
    join(root, 'native', 'mixdog-graph'),
    join(root, 'native', 'mixdog-patch'),
    join(root, 'native', 'mixdog-secure-desktop'),
    join(root, 'native', 'mixdog-spawn'),
    join(root, 'src', 'defaults', 'agents.json'),
    join(root, 'src', 'rules', 'agent'),
    join(root, 'src', 'runtime', 'shared'),
    join(root, 'src', 'runtime', 'effort-judge'),
    join(root, 'src', 'runtime', 'memory', 'data', 'runtime-manifest.json'),
    join(root, 'src', 'runtime', 'agent', 'orchestrator', 'tools', 'graph-manifest.json'),
    join(root, 'apps', 'desktop', 'src', 'shared', 'native-ui-catalogs.json'),
    join(root, 'apps', 'desktop', 'build', 'mixdog.ico'),
  ];
}

const ignoredSource =
  /(?:^|[\\/])(?:node_modules|out|dist|target|\.cache|\.runtime)(?:[\\/]|$)|(?:^|[\\/]).*\.(?:test|spec)\.[^.]+$/i;
/** The changelogs the renderer build stamps into its output (scripts/app-meta.mjs): direct children only, so drafts
 *  in subfolders or under other extensions do not invalidate the renderer. */
function rendererChangelogFiles() {
  const dir = join(repoRoot, 'changelog');
  return readdirSync(dir, { withFileTypes: true })
    .filter((entry) => entry.isFile() && entry.name.endsWith('.md') && !entry.name.startsWith('.'))
    .map((entry) => join(dir, entry.name));
}

// Resolved as computer-source-assets.mjs resolves it; a missing install leaves a path that names no file.
const overlayFontSpecifier = 'pretendard/dist/web/static/woff2-subset/Pretendard-Medium.subset.woff2';
const echartsBrowserFile = join(desktopDir, 'node_modules', 'echarts', 'dist', 'echarts.min.js');
const overlayFontFile = (() => {
  try {
    return require.resolve(overlayFontSpecifier);
  } catch {
    return join(desktopDir, 'node_modules', ...overlayFontSpecifier.split('/'));
  }
})();

const fileContents = new Map();
const fileMetadata = new Map();
const inputFiles = new Map();

export const targetInputs = {
  renderer: [
    join(desktopDir, 'src', 'renderer'),
    join(desktopDir, 'src', 'shared'),
    join(desktopDir, 'electron.vite.config.ts'),
    // The renderer build stamps these Markdown files and pictures into its output (scripts/app-meta.mjs) and runs these Vite plugins.
    join(repoRoot, 'CHANGELOG.md'),
    ...rendererChangelogFiles(),
    join(repoRoot, 'changelog', 'pictures'),
    echartsBrowserFile,
    join(desktopDir, 'scripts', 'renderer-shell.ts'),
    join(desktopDir, 'scripts', 'app-meta.mjs'),
    join(desktopDir, 'scripts', 'boot-chunks.ts'),
    join(desktopDir, 'scripts', 'chunk-prefetch.ts'),
    join(desktopDir, 'scripts', 'css-subject-buckets.ts'),
    join(desktopDir, 'scripts', 'remote-webrtc-sender-csp.mjs'),
    join(desktopDir, 'scripts', 'monaco-typescript-external.mjs'),
  ],
  main: [
    join(desktopDir, 'src', 'main'),
    join(desktopDir, 'src', 'shared'),
    join(desktopDir, 'electron.vite.config.ts'),
    join(desktopDir, 'scripts', 'computer-source-assets.mjs'),
    join(repoRoot, 'native', 'core', 'crates', 'mixdog-browser-engine', 'assets', 'page'),
    // Embedded into the main bundle at build time (electron.vite.config.ts bundledSourceModule, content.ts).
    echartsBrowserFile,
    join(desktopDir, 'node_modules', 'mermaid', 'dist', 'mermaid.min.js'),
    overlayFontFile,
  ],
  preload: [
    join(desktopDir, 'src', 'preload'),
    join(desktopDir, 'src', 'shared'),
    join(desktopDir, 'electron.vite.config.ts'),
  ],
  runtime: [
    join(repoRoot, 'src'),
    join(repoRoot, 'scripts'),
    join(repoRoot, 'LICENSES'),
    join(repoRoot, 'README.md'),
    join(repoRoot, 'NOTICE.md'),
    join(repoRoot, 'package.json'),
    ...runtimeDependencyInputs,
  ],
  runtimeDependencies: runtimeDependencyInputs,
  package: [
    join(desktopDir, 'package.json'),
    join(desktopDir, 'package-lock.json'),
    join(desktopDir, 'electron-builder.yml'),
    join(desktopDir, 'build'),
    join(desktopDir, 'scripts', 'generate-brand-icons.mjs'),
  ],
};

function parseArgs(argv) {
  const args = {};
  for (const entry of argv) {
    const match = /^--([^=]+)=(.*)$/s.exec(entry);
    if (match) args[match[1]] = match[2];
  }
  return args;
}

async function pathExists(path) {
  try {
    await stat(path);
    return true;
  } catch (error) {
    if (error?.code === 'ENOENT') return false;
    throw error;
  }
}

// A named input file is read even under node_modules or dist (the embedded browser builds live there);
// only what a directory input contains is filtered.
async function walkFiles(input, files = [], knownType = '', explicit = false) {
  if (!explicit && ignoredSource.test(input)) return files;
  let type = knownType;
  if (!type) {
    try {
      const metadata = await stat(input);
      if (metadata.isDirectory()) type = 'directory';
      else type = metadata.isFile() ? 'file' : 'other';
    } catch (error) {
      if (error?.code === 'ENOENT') return files;
      throw error;
    }
  }
  if (type === 'file') {
    files.push(input);
    return files;
  }
  if (type !== 'directory') return files;
  const entries = await readdir(input, { withFileTypes: true });
  entries.sort((left, right) => left.name.localeCompare(right.name));
  for (const entry of entries) {
    const path = join(input, entry.name);
    if (entry.isFile()) files.push(path);
    else if (entry.isDirectory()) await walkFiles(path, files, 'directory');
    else await walkFiles(path, files);
  }
  return files;
}

function memoized(cache, key, start) {
  let pending = cache.get(key);
  if (!pending) {
    pending = start();
    cache.set(key, pending);
  }
  return pending;
}

async function filesForInput(input) {
  return memoized(inputFiles, input, () => walkFiles(input, [], '', true));
}

async function contentsForFile(path) {
  return memoized(fileContents, path, () => readFile(path));
}

async function metadataForFile(path) {
  return memoized(fileMetadata, path, () => stat(path));
}

async function mapPool(items, limit, run) {
  let cursor = 0;
  const lanes = Array.from({ length: Math.min(limit, items.length) }, async () => {
    while (cursor < items.length) {
      const index = cursor;
      cursor += 1;
      await run(items[index], index);
    }
  });
  await Promise.all(lanes);
}

/** Commands and test-list edits do not change the packaged application.
 * Keep runtime/package metadata while excluding the scripts object that made
 * harmless developer workflow edits trigger a complete win-unpacked build. */
export function packagingManifestForFingerprint(manifest) {
  const normalized = structuredClone(manifest);
  delete normalized.scripts;
  if (normalized.packageManager === 'traversal@0.0.0') delete normalized.packageManager;
  return normalized;
}

/** A text file's contents with CRLF read as LF. The snapshot is a git checkout (`* text=auto`: LF), the core is built in the
 *  real checkout, and an editor that saved a source with CRLF changes no byte the compiler reads: compared as written, every
 *  such file made the deploy refuse its own snapshot ("core sources changed after planning"). Binary files are unchanged. */
function sameLineEndings(contents) {
  if (contents.indexOf(13) === -1 || contents.subarray(0, 8192).includes(0)) return contents;
  return Buffer.from(
    contents.toString('latin1').replaceAll(String.fromCharCode(13, 10), String.fromCharCode(10)),
    'latin1'
  );
}

function packagingManifestContents(path, contents) {
  const resolvedPath = resolve(path);
  if (resolvedPath !== desktopPackageManifest && resolvedPath !== repoPackageManifest) return null;
  return Buffer.from(JSON.stringify(packagingManifestForFingerprint(JSON.parse(contents.toString('utf8')))));
}

async function contentsForFingerprint(path) {
  const contents = await contentsForFile(path);
  return packagingManifestContents(path, contents) ?? sameLineEndings(contents);
}

async function hashFile(path) {
  const hash = createHash('sha256');
  const contents = await contentsForFile(path);
  hash.update(contents);
  return hash.digest('hex');
}

export async function hashBrowserImportNativeTools(nativeToolsDir) {
  const hash = createHash('sha256');
  for (const fileName of browserImportNativeFileNames) {
    hash.update(fileName);
    hash.update('\0');
    try {
      const contents = await readFile(join(nativeToolsDir, fileName));
      hash.update('present');
      hash.update('\0');
      hash.update(contents);
    } catch (error) {
      if (error?.code !== 'ENOENT') throw error;
      hash.update('missing');
      hash.update('\0');
    }
  }
  return hash.digest('hex');
}

/** The files under `inputs` that git ignores in the checkout `root`: a snapshot of the checkout never holds them. */
async function ignoredFiles(inputs, root) {
  const { stdout } = await promisify(execFile)(
    'git',
    ['-C', root, 'ls-files', '--others', '--ignored', '--exclude-standard', '-z', '--', ...inputs],
    { maxBuffer: 64 * 1024 * 1024 }
  );
  return new Set(
    stdout
      .split('\0')
      .filter(Boolean)
      .map((file) => resolve(root, file))
  );
}

/** The core's inputs as the deploy's snapshot holds them, read from the checkout the core is built in. */
async function coreSourceFingerprint(root) {
  const inputs = coreInputs(root);
  return fingerprint(inputs, root, { left: await ignoredFiles(inputs, root), trackMtime: false });
}

async function fingerprint(inputs, root = repoRoot, { left = new Set(), trackMtime = true } = {}) {
  const fileSet = new Set();
  for (const input of inputs) {
    for (const file of await filesForInput(input)) if (!left.has(resolve(file))) fileSet.add(file);
  }
  const files = [...fileSet];
  files.sort((left, right) => left.localeCompare(right));
  const details = new Array(files.length);
  await mapPool(files, 12, async (file, index) => {
    const [metadata, contents] = await Promise.all([
      trackMtime ? metadataForFile(file) : null,
      contentsForFingerprint(file),
    ]);
    details[index] = { file, metadata, contents };
  });
  const hash = createHash('sha256');
  let newestMtimeMs = 0;
  for (const { file, metadata, contents } of details) {
    if (metadata) newestMtimeMs = Math.max(newestMtimeMs, metadata.mtimeMs);
    hash.update(relative(root, file).replaceAll(sep, '/'));
    hash.update('\0');
    hash.update(String(contents.length));
    hash.update('\0');
    hash.update(contents);
    hash.update('\0');
  }
  return { hash: hash.digest('hex'), newestMtimeMs, fileCount: files.length };
}

export function runtimePackageFileForFingerprint(file) {
  const resolvedFile = resolve(file);
  if (
    runtimeDependencyInputs.some(
      (input) => resolvedFile === resolve(input) || resolvedFile.startsWith(`${resolve(input)}${sep}`)
    )
  ) {
    return true;
  }
  const path = relative(repoRoot, resolvedFile).replaceAll(sep, '/');
  if (!path.startsWith('scripts/')) return true;
  const script = path.slice('scripts/'.length);
  if (script.startsWith('bench/')) return false;
  // package.json's scripts/* exclusions apply only to direct children. Nested
  // build helpers such as scripts/lib/stage-postgres-runtime-windows.ps1 are
  // published and must invalidate the runtime payload.
  if (script.includes('/')) return true;
  return !(
    /^recall-bench-.*\.txt$/i.test(script) ||
    /(?:-test|\.test|-smoke|-bench)\.mjs$/i.test(script) ||
    /^smoke-loop.*\.mjs$/i.test(script) ||
    /bench-.*\.mjs$/i.test(script) ||
    script === 'verify-embedding-runtime.mjs' ||
    /\.(?:ps1|jsx)$/i.test(script)
  );
}

async function runtimeFingerprint(inputs) {
  const files = new Set();
  for (const input of inputs) {
    for (const file of await filesForInput(input)) {
      if (runtimePackageFileForFingerprint(file)) files.add(file);
    }
  }
  return fingerprint([...files]);
}

// `core` is the artifact the deploy installs (deploy-core-artifact.mjs), not a fingerprint of files: its hash is the
// digest of the two programs, so the core is swapped exactly when their bytes differ from the deployed ones.
const planGroupNames = [...Object.keys(targetInputs), 'core'];
const changedByGroup = (changed) => Object.fromEntries(planGroupNames.map((name) => [name, changed(name)]));

/** The plan's `core` group for an artifact (`pending`, with no files, while its build has not finished). */
export function coreGroup(artifact) {
  if (!artifact) return { hash: 'pending' };
  return { hash: artifact.digest, artifactDir: artifact.dir, files: artifact.files, commit: artifact.commit };
}

const coreExeName = process.platform === 'win32' ? 'mixdogd.exe' : 'mixdogd';
const askpassExeName = process.platform === 'win32' ? 'mixdog-askpass.exe' : 'mixdog-askpass';
/** The Office templates the core reads beside mixdogd (installed as `resources/core/assets/templates`). */
const officeTemplates = (root) => join(root, 'native', 'core', 'crates', 'mixdog-office-design', 'assets', 'templates');

/** Every build of the daemon's crate in the profile folder `dir` read `variables` (`NAME=value`), as rustc's dep-info
 *  records; which of several builds a program was linked from is not recorded, so one without them is a no. */
async function daemonBuiltWith(dir, variables) {
  const deps = join(dir, 'deps');
  const names = (await readdir(deps).catch(() => [])).filter((name) => /^mixdog_app_server_daemon-.*\.d$/.test(name));
  const texts = await Promise.all(names.map((name) => readFile(join(deps, name), 'utf8')));
  // The crate's test programs have a record there too, which names no library.
  const libraries = texts.filter((text) => /\.rlib:/.test(text));
  return (
    libraries.length > 0 &&
    libraries.every((text) => {
      const lines = new Set(text.split(/\r?\n/));
      return variables.every((variable) => lines.has(`# env-dep:${variable}`));
    })
  );
}

/** The `core` group of a prebuilt mixdogd (`-CoreBinary`): its bytes and the askpass helper's beside it. */
export async function binaryGroup(binary) {
  const files = {
    [coreExeName]: await hashFile(binary),
    [askpassExeName]: await hashCoreExe(join(dirname(binary), askpassExeName)),
  };
  return { hash: createHash('sha256').update(JSON.stringify(files)).digest('hex'), binary: resolve(binary), files };
}

/** Every file under `dir` with its contents, as one hash; '' when there is no such folder. */
export async function hashTree(dir) {
  let names;
  try {
    names = (await readdir(dir, { recursive: true, withFileTypes: true }))
      .filter((entry) => entry.isFile())
      .map((entry) => relative(dir, join(entry.parentPath ?? entry.path, entry.name)).replaceAll(sep, '/'))
      .sort();
  } catch (error) {
    if (error?.code === 'ENOENT') return '';
    throw error;
  }
  const hash = createHash('sha256');
  for (const name of names)
    hash
      .update(`${name}\0`)
      .update(await readFile(join(dir, ...name.split('/'))))
      .update('\0');
  return hash.digest('hex');
}

/** Whether the install holds exactly the core a plan names: both programs and the Office templates beside them. A
 *  core whose build has not finished has no files, so it is never the installed one. */
function coreInstalled(core, installed) {
  return Boolean(
    core?.files?.[coreExeName] &&
      core.files[coreExeName] === installed?.coreExe &&
      core.files[askpassExeName] === installed?.coreAskpass &&
      core.templates === installed?.coreTemplates
  );
}

const electronTargets = ['main', 'preload', 'renderer'];

/** Which Electron targets bundle a file that is no longer what the installed build bundled: `bundleInputs` are the
 *  repository files (sha256) Rollup reported for each target of the installed build. A target with no record is
 *  changed, since what it bundled from outside its own folders (the protocol client, the runtime) is not known. */
export async function bundleChanges(bundleInputs, root = repoRoot, contents = new Map()) {
  const changed = {};
  for (const target of electronTargets) {
    const files = bundleInputs?.[target];
    if (!files || !Object.keys(files).length) {
      changed[target] = true;
      continue;
    }
    changed[target] = false;
    await mapPool(Object.entries(files), 12, async ([rel, expected]) => {
      if (changed[target]) return;
      const path = join(root, ...rel.split('/'));
      try {
        const bytes = await memoized(contents, path, () => readFile(path));
        const actual = createHash('sha256')
          .update(packagingManifestContents(path, bytes) ?? bytes)
          .digest('hex');
        if (actual !== expected) changed[target] = true;
      } catch (error) {
        if (error?.code !== 'ENOENT') throw error;
        changed[target] = true;
      }
    });
  }
  return changed;
}

function fullPlan(changed) {
  return { full: true, targets: [], core: false, runtime: false, runtimeMode: 'none', changed };
}

const buildTargets = (changed) => electronTargets.filter((name) => changed[name]);

/** What an incremental deploy touches. Anything the installed layout cannot take piecemeal (packaging, the
 *  runtime's dependency tree, a state or install this script did not write) is the complete directory build.
 *  `core` swaps `resources/core` (mixdogd, its askpass helper, the Office templates) whenever they are not what is
 *  installed (`installed`, the install's hashes); `runtime` ('code') swaps the real-file package root the core reads
 *  (`runtime.asar.unpacked/node_modules/mixdog`). */
export function decidePlan({ previous, groups, installedMatches, installed, forceFull = false, bundleChanged = {} }) {
  if (forceFull) {
    const changed = changedByGroup(
      (name) => previous?.schemaVersion !== schemaVersion || previous.groups?.[name]?.hash !== groups[name].hash
    );
    changed.package = true;
    return fullPlan(changed);
  }
  if (previous?.schemaVersion === schemaVersion && installedMatches) {
    const changed = changedByGroup((name) =>
      name === 'core'
        ? !coreInstalled(groups.core, installed)
        : previous.groups?.[name]?.hash !== groups[name].hash || Boolean(bundleChanged[name])
    );
    const full = changed.package || changed.runtimeDependencies;
    const runtime = !full && changed.runtime;
    return {
      full,
      targets: full ? [] : buildTargets(changed),
      core: !full && changed.core,
      runtime,
      runtimeMode: runtime ? 'code' : 'none',
      changed,
    };
  }

  return fullPlan(changedByGroup(() => true));
}

async function currentGroups() {
  return Object.fromEntries(
    await Promise.all(
      Object.entries(targetInputs).map(async ([name, inputs]) => [
        name,
        name === 'runtime' ? await runtimeFingerprint(inputs) : await fingerprint(inputs),
      ])
    )
  );
}

/** The core's inputs in the checkout `root` now, as `plannedCore` (a plan's `core` group) recorded them. */
export async function currentCoreInputs(plannedCore = {}, root = repoRoot) {
  return {
    sources: (await coreSourceFingerprint(root)).hash,
    templates: await hashTree(officeTemplates(root)),
    ...(plannedCore?.binary ? { hash: (await binaryGroup(plannedCore.binary)).hash } : {}),
  };
}

async function artifactFresh(path, newestInputMtimeMs) {
  try {
    return (await stat(path)).mtimeMs >= newestInputMtimeMs;
  } catch (error) {
    if (error?.code === 'ENOENT') return false;
    throw error;
  }
}

// The build output that stands for each prebuilt target group.
const builtTargetArtifacts = {
  renderer: join(desktopDir, 'out', 'renderer', 'index.html'),
  main: join(desktopDir, 'out', 'main', 'index.js'),
  preload: join(desktopDir, 'out', 'preload', 'index.js'),
};

async function currentPrebuilt(groups) {
  const packageMtimeMs = groups.package.newestMtimeMs;
  const prebuilt = {};
  for (const [name, artifact] of Object.entries(builtTargetArtifacts)) {
    prebuilt[name] = await artifactFresh(artifact, Math.max(groups[name].newestMtimeMs, packageMtimeMs));
  }
  return prebuilt;
}

// An install of the Node core has no `mixdogd`; its empty hash is a mismatch with any state, so it plans a complete deploy.
async function hashCoreExe(path) {
  try {
    return await hashFile(path);
  } catch (error) {
    if (error?.code === 'ENOENT') return '';
    throw error;
  }
}

async function installedHashes(installDir) {
  const resources = join(installDir, 'resources');
  const appAsar = join(resources, 'app.asar');
  return {
    appAsar: await hashFile(appAsar),
    runtime: await hashInstalledRuntime(resources),
    coreExe: await hashCoreExe(join(resources, 'core', coreExeName)),
    coreAskpass: await hashCoreExe(join(resources, 'core', askpassExeName)),
    coreTemplates: await hashTree(join(resources, 'core', 'assets', 'templates')),
    browserImportNativeTools: await hashBrowserImportNativeTools(join(resources, 'native-tools')),
  };
}

async function readState(statePath) {
  try {
    return JSON.parse(await readFile(statePath, 'utf8'));
  } catch (error) {
    if (error?.code === 'ENOENT') return null;
    throw error;
  }
}

async function readArtifactManifest(dir) {
  if (!dir) return null;
  return { ...JSON.parse(await readFile(join(dir, 'manifest.json'), 'utf8')), dir: resolve(dir) };
}

/** The new app must start its own core for Windows to group them. Only plan.core replaces the binary. */
export function deployKind(plan, { relayEnvChanged = false } = {}) {
  if (plan.full) return 'full';
  return plan.targets?.length || plan.core || plan.runtime || relayEnvChanged ? 'core' : 'noop';
}

async function createPlan({
  installDir,
  statePath,
  planPath,
  forceFull = false,
  coreArtifactDir = '',
  coreBinary = '',
  commit = '',
}) {
  const [groups, core, inputs, previous, hashes] = await Promise.all([
    currentGroups(),
    coreBinary ? binaryGroup(coreBinary) : readArtifactManifest(coreArtifactDir).then(coreGroup),
    currentCoreInputs(),
    readState(statePath),
    installedHashes(installDir),
  ]);
  groups.core = { ...core, ...inputs };
  const prebuilt = await currentPrebuilt(groups);
  const installedMatches = Boolean(
    previous &&
      previous.installDir === resolve(installDir) &&
      previous.installed?.appAsar === hashes.appAsar &&
      previous.installed?.runtime === hashes.runtime &&
      previous.installed?.coreExe === hashes.coreExe &&
      previous.installed?.browserImportNativeTools === hashes.browserImportNativeTools
  );
  let forceFullPlan = forceFull;
  try {
    await assertPackagedProductionDependencyClosure(join(installDir, 'resources', 'app.asar'));
  } catch (error) {
    planForceFullForMissingProductionDependency(error);
    forceFullPlan = true;
    process.stderr.write(`[fastdirect] ${error.message}; forcing complete win-unpacked fallback\n`);
  }
  const bundleChanged = await bundleChanges(previous?.bundleInputs, repoRoot, fileContents);
  const decision = decidePlan({
    previous,
    groups,
    installedMatches,
    installed: hashes,
    forceFull: forceFullPlan,
    bundleChanged,
  });
  const plan = {
    schemaVersion,
    installDir: resolve(installDir),
    statePath: resolve(statePath),
    source: { commit },
    groups,
    prebuilt,
    installed: hashes,
    installedMatches,
    forceFull: forceFullPlan,
    bundleChanged,
    ...decision,
  };
  await writePlan(planPath, plan);
  return plan;
}

async function writePlan(planPath, plan) {
  await mkdir(dirname(planPath), { recursive: true });
  await writeFile(planPath, `${JSON.stringify(plan, null, 2)}\n`);
}

/** The plan once its core build has finished: the core is swapped only when the built programs differ from the
 *  deployed ones (an edit cargo found irrelevant to them leaves the core running). */
async function setCoreArtifact({ planPath, statePath, artifactDir }) {
  const plan = JSON.parse(await readFile(planPath, 'utf8'));
  const { sources, templates } = plan.groups.core ?? {};
  plan.groups.core = { ...coreGroup(await readArtifactManifest(artifactDir)), sources, templates };
  const decision = decidePlan({
    previous: await readState(statePath),
    groups: plan.groups,
    installedMatches: plan.installedMatches,
    installed: plan.installed,
    forceFull: plan.forceFull,
    bundleChanged: plan.bundleChanged ?? {},
  });
  Object.assign(plan, decision);
  await writePlan(planPath, plan);
  return plan;
}

/** Records, for each Electron target the build left in `out/`, the repository files Rollup bundled into it (the
 *  output cache's record of that very build), so the next plan sees an edit to any of them. */
async function recordBundleInputs({ planPath, cacheRoot }) {
  const plan = JSON.parse(await readFile(planPath, 'utf8'));
  const recorded = {};
  for (const target of electronTargets) {
    let meta;
    try {
      meta = JSON.parse(await readFile(join(cacheRoot, `${target}.meta.json`), 'utf8'));
    } catch (error) {
      if (error?.code === 'ENOENT') continue;
      throw error;
    }
    if (meta.targetHash !== plan.groups?.[target]?.hash || meta.packageHash !== plan.groups?.package?.hash) continue;
    recorded[target] = meta.repoFiles;
  }
  plan.bundleInputs = recorded;
  await writePlan(planPath, plan);
  return recorded;
}

/** The installed files are the ones the last committed deploy recorded, its core the artifact it names. */
async function verifyInstalled({ installDir, statePath }) {
  const state = await readState(statePath);
  if (!state) throw new Error(`No deploy state at ${statePath}`);
  const hashes = await installedHashes(installDir);
  const differs = Object.keys(hashes).filter((name) => state.installed?.[name] !== hashes[name]);
  if (state.coreArtifact?.files?.[coreExeName] && state.coreArtifact.files[coreExeName] !== hashes.coreExe) {
    differs.push('coreArtifact');
  }
  if (differs.length) throw new Error(`${installDir} is not the deployed build (${differs.join(', ')} differ)`);
  return { installDir, source: state.source ?? null, coreArtifact: state.coreArtifact ?? null, installed: hashes };
}

async function hashAsarHeader(path) {
  const { header } = await readAsarHeader(path);
  return {
    algorithm: 'SHA256',
    hash: createHash('sha256').update(header).digest('hex'),
  };
}

async function replaceWinAsarIntegrity(executablePath, integrity) {
  const executable = NtExecutable.from(await readFile(executablePath));
  const resources = NtExecutableResource.from(executable);
  const versionInfo = Resource.VersionInfo.fromEntries(resources.entries);
  if (versionInfo.length !== 1) throw new Error(`Failed to parse version info in ${executablePath}`);
  const languages = versionInfo[0].getAllLanguagesForStringValues();
  if (languages.length !== 1) throw new Error(`Failed to locate language in ${executablePath}`);
  resources.entries = resources.entries.filter((entry) => !(entry.type === 'INTEGRITY' && entry.id === 'ELECTRONASAR'));
  resources.entries.push({
    type: 'INTEGRITY',
    id: 'ELECTRONASAR',
    bin: Buffer.from(
      JSON.stringify(
        Object.entries(integrity).map(([file, value]) => ({
          file: file.replaceAll('/', '\\'),
          alg: value.algorithm,
          value: value.hash,
        }))
      )
    ),
    lang: languages[0].lang,
    codepage: languages[0].codepage,
  });
  resources.outputResource(executable);
  await writeFile(executablePath, Buffer.from(executable.generate()));
}

// The staging template replaces `out/` with the current build, so it is not
// worth extracting from the installed archive.
export const stagedShellDiscardedPaths = ['out'];

function isDiscardedStagedShellPath(relativePath) {
  return stagedShellDiscardedPaths.some(
    (discarded) => relativePath === discarded || relativePath.startsWith(`${discarded}${sep}`)
  );
}

// Unlike asar's `extractAll`, skips the discarded paths, so an unreadable file under `out/` does not abort the deploy.
export async function extractStagedShell(archivePath, destination) {
  // Creating symlinks on Windows needs elevation, so asar extracts links there
  // as plain files. Mirror that per-platform choice instead of inventing one.
  const followLinks = process.platform === 'win32';
  await mkdir(destination, { recursive: true });
  const failures = [];
  for (const entry of listPackage(archivePath)) {
    const relativePath = entry.replace(/^[\\/]+/, '');
    if (isDiscardedStagedShellPath(relativePath)) continue;
    const destinationPath = join(destination, relativePath);
    if (relative(destination, destinationPath).startsWith('..')) {
      throw new Error(`${entry}: file "${destinationPath}" writes out of the package`);
    }
    const node = statFile(archivePath, relativePath, followLinks);
    if ('files' in node) {
      await mkdir(destinationPath, { recursive: true });
      continue;
    }
    if ('link' in node) {
      const linkSource = dirname(join(destination, node.link));
      if (relative(destination, linkSource).startsWith('..')) {
        throw new Error(`${entry}: file "${node.link}" links out of the package to "${linkSource}"`);
      }
      // A link cannot be overwritten in place.
      await rm(destinationPath, { force: true });
      await symlink(join(relative(dirname(destinationPath), linkSource), basename(node.link)), destinationPath);
      continue;
    }
    try {
      await writeFile(destinationPath, extractFile(archivePath, relativePath, followLinks));
      if (node.executable) await chmod(destinationPath, '755');
    } catch (error) {
      failures.push(error);
    }
  }
  if (failures.length) {
    throw new Error(
      `Unable to extract the installed app shell from ${archivePath}:\n\n` +
        failures.map((error) => error.stack).join('\n\n')
    );
  }
}

// Windows file-system filters can fail CopyFileW with a status libuv cannot translate; read/write never issues that call.
async function stageFile(source, destination, mode) {
  let failure;
  for (let attempt = 0; attempt < 4; attempt += 1) {
    try {
      await writeFile(destination, await readFile(source));
      await chmod(destination, mode);
      return;
    } catch (error) {
      failure = error;
      await new Promise((settle) => setTimeout(settle, 100 * (attempt + 1)));
    }
  }
  throw new Error(`FastDirect could not stage ${source}: ${failure?.message ?? failure}`);
}

async function stageTree(source, destination) {
  await mkdir(destination, { recursive: true });
  for (const entry of await readdir(source)) {
    const from = join(source, entry);
    const to = join(destination, entry);
    // stat, not the directory entry's own kind: a snapshot deploy links parts of
    // the tree back to the real checkout, and those links are followed here
    // rather than recreated inside the staging root, which Windows refuses.
    const info = await stat(from);
    if (info.isDirectory()) {
      await stageTree(from, to);
      continue;
    }
    await stageFile(from, to, info.mode);
  }
}

/** The `out/**` exclusions of electron-builder.yml `files`, which the full Windows package applies. `path` is
 *  relative to the package root, with `/` separators. */
export function packageExcludesOutputFile(path) {
  return path === 'out/main/capture-window.js' || path.endsWith('.map');
}

// walkFiles skips any path under an `out` directory, so this lists the tree itself.
async function pruneExcludedPackageOutput(outDir) {
  for (const entry of await readdir(outDir, { recursive: true, withFileTypes: true })) {
    if (!entry.isFile()) continue;
    const file = join(entry.parentPath, entry.name);
    if (packageExcludesOutputFile(`out/${relative(outDir, file).replaceAll(sep, '/')}`))
      await rm(file, { force: true });
  }
}

async function stageShell({ installDir, artifactDir }) {
  const startedAt = performance.now();
  const installedResources = join(installDir, 'resources');
  const installedArchive = join(installedResources, 'app.asar');
  const artifactResources = join(artifactDir, 'resources');
  const artifactArchive = join(artifactResources, 'app.asar');
  const installedIntegrity = await hashAsarHeader(installedArchive);
  const cacheParent = join(desktopDir, '.cache', 'dev-fast-direct-shell');
  const stagingRoot = join(cacheParent, installedIntegrity.hash);
  const cacheMarker = `${stagingRoot}.ready`;
  const cacheHit = (await pathExists(cacheMarker)) && (await pathExists(stagingRoot));

  await mkdir(cacheParent, { recursive: true });
  if (!cacheHit) {
    const temporary = `${stagingRoot}.${process.pid}.tmp`;
    await rm(temporary, { recursive: true, force: true });
    await extractStagedShell(installedArchive, temporary);
    await rm(stagingRoot, { recursive: true, force: true });
    // Antivirus scans hold the just-extracted files open for a moment, and a
    // directory with any open handle inside cannot be renamed on Windows.
    for (let attempt = 1; ; attempt += 1) {
      try {
        await rename(temporary, stagingRoot);
        break;
      } catch (error) {
        if (!['EPERM', 'EBUSY', 'EACCES'].includes(error?.code) || attempt >= 20) throw error;
        await new Promise((resolve) => setTimeout(resolve, 250));
      }
    }
    await writeFile(cacheMarker, `${installedIntegrity.hash}\n`);
  }

  for (const entry of await readdir(cacheParent, { withFileTypes: true })) {
    const path = join(cacheParent, entry.name);
    if (path === stagingRoot || path === cacheMarker) continue;
    await rm(path, { recursive: entry.isDirectory(), force: true });
  }

  await rm(artifactDir, { recursive: true, force: true });
  await mkdir(artifactResources, { recursive: true });
  await rm(join(stagingRoot, 'out'), { recursive: true, force: true });
  await stageTree(join(desktopDir, 'out'), join(stagingRoot, 'out'));
  await pruneExcludedPackageOutput(join(stagingRoot, 'out'));
  try {
    await createAsarPackage(stagingRoot, artifactArchive, fastDirectAsarOptions());
  } finally {
    // The cache keeps only the immutable installed shell. Current build output
    // is short-lived so a failed stage cannot be mistaken for a clean template.
    await rm(join(stagingRoot, 'out'), { recursive: true, force: true });
  }
  for (const file of ['out/renderer/index.html', koffiBindingPath]) {
    if (!statFile(artifactArchive, asarPath(file), false).unpacked) {
      throw new Error(`FastDirect artifact did not unpack ${file}`);
    }
  }
  for (const file of ['out/main/index.js', 'out/preload/index.js']) {
    if (statFile(artifactArchive, asarPath(file), false).unpacked) {
      throw new Error(`FastDirect artifact unexpectedly unpacked ${file}`);
    }
  }
  await assertPackagedProductionDependencyClosure(artifactArchive);
  assertBuiltOutputPathsInAsar(artifactArchive);
  const artifactExe = join(artifactDir, 'Mixdog.exe');
  await cp(join(installDir, 'Mixdog.exe'), artifactExe);
  // app.asar is the only archive the package carries.
  await replaceWinAsarIntegrity(artifactExe, {
    'resources/app.asar': await hashAsarHeader(artifactArchive),
  });
  process.stdout.write(
    `[fastdirect] staged app shell in ${((performance.now() - startedAt) / 1000).toFixed(2)}s` +
      ` (template cache ${cacheHit ? 'hit' : 'miss'})\n`
  );
}

async function commitState({ installDir, statePath, plan }) {
  const previous = await readState(statePath);
  const installed = await installedHashes(installDir);
  // The installed shell is this build's only when one was staged; otherwise it is still the one recorded before.
  const shellStaged = plan.full || (plan.targets ?? []).length > 0;
  const state = {
    schemaVersion,
    installDir: resolve(installDir),
    source: plan.source ?? null,
    groups: plan.groups,
    coreArtifact: plan.groups?.core?.artifactDir ? plan.groups.core : (previous?.coreArtifact ?? null),
    bundleInputs: shellStaged ? (plan.bundleInputs ?? {}) : (previous?.bundleInputs ?? {}),
    installed,
    deployedAt: new Date().toISOString(),
  };
  await mkdir(dirname(statePath), { recursive: true });
  // On disk before it is renamed over the state: a deploy interrupted here leaves the old state or this one whole, and
  // its journal has the next deploy record it again.
  const temporary = `${statePath}.${process.pid}.tmp`;
  const handle = await open(temporary, 'w');
  try {
    await handle.writeFile(`${JSON.stringify(state, null, 2)}\n`);
    await handle.sync();
  } finally {
    await handle.close();
  }
  await rename(temporary, statePath);
}

async function main() {
  const args = parseArgs(process.argv.slice(2));
  const action = args.action;
  if (action === 'assert-prod-deps') {
    let archivePath = '';
    if (args.asar) archivePath = resolve(args.asar);
    else if (args['install-dir']) archivePath = join(resolve(args['install-dir']), 'resources', 'app.asar');
    if (!archivePath) {
      throw new Error('--action=assert-prod-deps requires --asar=<path> or --install-dir=<dir>');
    }
    await assertPackagedProductionDependencyClosure(archivePath);
    return;
  }
  const installDir = resolve(args['install-dir'] || '');
  const statePath = resolve(args.state || join(desktopDir, '.cache', 'dev-fast-direct-state.json'));
  const planPath = resolve(args.plan || join(desktopDir, '.cache', 'dev-fast-direct-plan.json'));
  if (!action || !installDir) throw new Error('--action and --install-dir are required');
  if (action === 'plan') {
    const plan = await createPlan({
      installDir,
      statePath,
      planPath,
      forceFull: String(args['force-full']).toLowerCase() === 'true',
      coreArtifactDir: args['core-artifact'] || '',
      coreBinary: args['core-binary'] || '',
      commit: args.commit || '',
    });
    process.stdout.write(`${JSON.stringify(plan)}\n`);
    return;
  }
  if (action === 'prebuilt') {
    const groups = await currentGroups();
    process.stdout.write(`${JSON.stringify(await currentPrebuilt(groups))}\n`);
    return;
  }
  if (action === 'set-core-artifact') {
    const plan = await setCoreArtifact({ planPath, statePath, artifactDir: args['core-artifact'] || '' });
    process.stdout.write(`${JSON.stringify(plan)}\n`);
    return;
  }
  if (action === 'record-bundle-inputs') {
    const recorded = await recordBundleInputs({ planPath, cacheRoot: resolve(args['cache-root'] || '') });
    process.stdout.write(
      `[fastdirect] recorded the bundled inputs of ${Object.keys(recorded).join(', ') || 'no target'}\n`
    );
    return;
  }
  if (action === 'verify-installed') {
    process.stdout.write(`${JSON.stringify(await verifyInstalled({ installDir, statePath }))}\n`);
    return;
  }
  if (action === 'stamp-core-binary' || action === 'assert-core-binary') {
    // A core built ahead (through any cargo target dir) is used by a deploy only while the sources it was built
    // from are the sources now: its sidecar holds their fingerprint, and the environment it was built with.
    const root = resolve(args['source-root'] || repoRoot);
    const binary = resolve(args.binary || '');
    const { hash } = await coreSourceFingerprint(root);
    const sidecar = `${binary}.source-hash`;
    const builtWith = Object.entries(DEPLOY_BUILD_ENV).map(([name, value]) => `${name}=${value}`);
    const notBuiltWith = `${binary} is not known to be built with ${builtWith.join(' ')}; rebuild it so, and stamp it`;
    if (action === 'stamp-core-binary') {
      if (!(await daemonBuiltWith(dirname(binary), builtWith))) throw new Error(notBuiltWith);
      await writeFile(sidecar, `${[hash, ...builtWith].join(' ')}\n`);
      process.stdout.write(`[fastdirect] stamped ${binary} with the core sources of ${root}\n`);
      return;
    }
    const [stamped, ...stampedWith] = (await readFile(sidecar, 'utf8').catch(() => '')).trim().split(' ');
    if (stamped !== hash) {
      throw new Error(
        `${binary} was not built from the core sources in ${root} (${stamped ? 'they changed since' : 'no .source-hash beside it'}); rebuild it`
      );
    }
    if (stampedWith.join(' ') !== builtWith.join(' ')) throw new Error(notBuiltWith);
    process.stdout.write(`[fastdirect] ${binary} matches the core sources\n`);
    return;
  }
  const plan = JSON.parse(await readFile(planPath, 'utf8'));
  if (action === 'assert-current') {
    const [groups, core] = await Promise.all([currentGroups(), currentCoreInputs(plan.groups?.core)]);
    const changed = changedPlanGroups(plan.groups, { ...groups, core });
    if (changed.length) {
      throw new Error(
        `FastDirect inputs changed after planning/build (${changed.join(', ')}); rerun the deploy so stale artifacts are never installed`
      );
    }
    process.stdout.write('[fastdirect] planned inputs are still current\n');
    return;
  }
  if (action === 'kind') {
    const relayEnvChanged = String(args['relay-changed']).toLowerCase() === 'true';
    process.stdout.write(`${deployKind(plan, { relayEnvChanged })}\n`);
    return;
  }
  if (action === 'stage-shell') {
    await stageShell({
      installDir,
      artifactDir: resolve(args.artifact || join(desktopDir, '.cache', 'dev-fast-direct-artifact')),
    });
    return;
  }
  if (action === 'commit') {
    await commitState({ installDir, statePath, plan });
    return;
  }
  throw new Error(`Unknown action: ${action}`);
}

if (import.meta.url === pathToFileURL(process.argv[1] || '').href) {
  await main();
}
