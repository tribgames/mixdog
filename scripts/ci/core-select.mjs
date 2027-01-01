#!/usr/bin/env node
// Prints, as `name=value` lines (GitHub's output file format): core, core_scope (all | packages | none), core_packages,
// core_archive_args, core_filter, core_features, core_pg, core_pg_matrix, core_pg_macos_profiles, core_entry,
// core_tests, core_build, mixdogd_linux, mixdogd_windows, mixdogd_matrix_linux, mixdogd_matrix_windows, test_matrix_linux,
// core_systems, core_macos, core_windows, macos_build, windows_build, build_matrix_linux, core_real_matrix,
// lint_matrix, core_doctests, core_daemon, store_key_<program>.
// core_system_args, core_system_filter, core_system_features (what macOS and Windows test).
// --all is the full gate (every crate, three systems); without it a push or a pull request (the crates the change can affect,
// Linux). --system-base is a push's: the crates whose system-specific code differs from that commit are tested on macOS and Windows
// too. --shipped is a release commit whose base passed the full gate: core-real on the three systems and no crate. Also store_key_<program>: the content key of each program a job keeps in its store (STORES).
//
// Usage: node scripts/ci/core-select.mjs --changed <file with one path per line> [--all] [--mixdogd-dev true|false] [--mixdogd-windows true|false]
//          [--shipped] [--metadata <cargo metadata json>] [--root <repository root>]
import { execFileSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { existsSync, readdirSync, readFileSync } from 'node:fs';
import { join, posix, relative, resolve, sep } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';

import { canonical } from './coverage/ids.mjs';
import {
  buildScriptReads,
  codeMap,
  inputReaders,
  isCoreInput,
  reachesOf,
  REVIEWED,
  TEST_PROGRAMS,
} from './core-inputs.mjs';

// A leg takes about this many tests (about 4,370 s of summed test time over 15,902 tests is 0.27 s a test: a leg of this size is
// four to five minutes of a four-core runner). A run of a part of the crates has at most `maxLegs` legs per OS, a run of all of
// them exactly that many: coverage/plan.json names those legs. A system whose tests run slower names a smaller share of its own
// (`testsPerLeg`).
export const TESTS_PER_LEG = 4000;

// The systems the product ships on. `nextest` is the name get.nexte.st serves the prebuilt binary under. Linux arm64 and
// macOS x64 are built by mixdogd-build.yml and not tested natively: the code that depends on the architecture is seven files
// (cfg(target_arch)), none of it a behaviour the x64/arm64 pair of these three systems does not run.
// Linux builds an archive once and runs test legs up to six (3,000 tests a leg; six for every crate); macOS and Windows each build, list, and test
// in one job (`core-tests-macos`, `core-tests-windows`) without packing or transferring a test archive.
export const SYSTEMS = [
  // The Linux archive is built in the project's own PC's Ubuntu 22.04 (WSL: the hosted runner's release, so its glibc, and its
  // checkout path /home/runner/work/mixdog/mixdog). This is the archive of every push and pull request of the repository.
  {
    os: 'linux',
    runner: 'ubuntu-22.04',
    buildRunner: 'mixdog-pc-linux',
    testRunner: 'mixdog-pc-linux',
    daemonRunner: 'mixdog-pc-linux',
    nextest: 'linux',
    exe: '',
    maxLegs: 6,
    testsPerLeg: 3000,
  },
  // macOS builds, lists, and tests (ci, services-pg, pg, handoff) in one job (release-gate.yml core-tests-macos), with no
  // archive transfer and no test legs here (no `maxLegs`): on the project's own M4 (`mixdog-m4-build`), or hosted `macos-15`
  // when the M4 is offline.
  {
    os: 'macos',
    runner: 'macos-15',
    buildRunner: 'mixdog-m4-build',
    nextest: 'mac',
    exe: '',
  },
  // Windows builds and tests in one job (release-gate.yml core-tests-windows), which has no legs here (no `maxLegs`): on the
  // project's own PC (`mixdog-pc`), with the PC off on the hosted runner. The dev daemon (`mixdogd-windows`) and Windows
  // lint (`core-lint (windows)`) use `mixdog-pc2` when online, falling back to `windows-2022`. The hosted runner's four cores
  // took 47 minutes for the build (run 46606774374); an archive handed from a build job to test jobs cost the PC 12 minutes
  // to pack and 10 to upload (run 46677447914), or 20.8 to download one built elsewhere (run 46517243897).
  {
    os: 'windows',
    runner: 'windows-2022',
    buildRunner: 'mixdog-pc',
    daemonRunner: 'mixdog-pc2',
    nextest: 'windows-tar',
    exe: '.exe',
  },
];

const HACK = 'mixdog-workspace-hack';
// The nextest profiles of the #[ignore]d tests that need a Postgres runtime (native/core/.config/nextest.toml), each with the one
// crate whose tests it selects.
const PG_PROFILES = [
  { name: 'services-pg', package: 'mixdog-services' },
  { name: 'pg', package: 'mixdog-app-server-daemon' },
];
const slash = (path) => path.split(sep).join('/');

// A change to any of these reaches every crate: the build's own inputs, and this gate.
const WHOLE = [
  /^native\/core\/(Cargo\.(toml|lock)|clippy\.toml)$/,
  /^native\/rustfmt\.toml$/,
  /^native\/core\/(\.cargo|\.config|build-support)\//,
  /^rust-toolchain\.toml$/,
  /^\.github\/workflows\/release-gate\.yml$/,
  /^\.github\/actions\/install-nextest\/action\.yml$/,
  /^scripts\/ci\//,
];

// What every program's build reads beyond the crates it compiles: the workspace manifest and lockfile, the cargo config, the
// patched vendor crates and the toolchain pin.
const WORKSPACE_INPUTS = /^(native\/core\/(Cargo\.(toml|lock)|\.cargo\/|vendor\/)|rust-toolchain\.toml$)/;

// Node and Python test files, outside the crates, are loaded by no Rust job (a crate's own files are classified by their crate).
const NODE_TEST = /(?:\.test|-test)\.(?:mjs|ts)$|^benchmarks\/.*(?:\/tests\/|\/test_[^/]*\.py$)/;

// The libraries of four standalone native tools are built into the core by the crates of the same name (their sources are
// `path = "../../../mixdog-spawn/src/lib.rs"` and so on); their own tests are not compiled by the core. Those
// crates are no members of the workspace, so `cargo metadata` names them only as dependencies of the members.
const OUTSIDE = ['mixdog-spawn', 'mixdog-patch', 'mixdog-graph', 'mixdog-secure-desktop'];
const STANDALONE = /^native\/(mixdog-(?:spawn|patch|graph|secure-desktop))\/(?:src\/|Cargo\.(?:toml|lock)$|build\.rs$)/;

// Reader text classification only: a changed file propagates whatever its name; a reader in these files reaches its tests alone.
export const TEST_ONLY = /(^|\/)(tests|benches|examples)\/|_tests?\.rs$|\/tests\.rs$/;
// The folders of a crate (relative to it) that only its test, bench and example targets compile.
const TARGET_ONLY = /^(tests|benches|examples)\//;

const escapeRegExp = (text) => text.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');

function walkRust(dir, out = []) {
  for (const entry of readdirSync(dir, { withFileTypes: true })) {
    if (entry.name === 'target' || entry.name === 'node_modules') continue;
    const path = join(dir, entry.name);
    if (entry.isDirectory()) walkRust(path, out);
    else if (entry.name.endsWith('.rs')) out.push(path);
  }
  return out;
}

export function readWorkspace({ root, metadata }) {
  const meta =
    metadata ??
    JSON.parse(
      execFileSync(
        'cargo',
        [
          'metadata',
          '--locked',
          '--no-deps',
          '--format-version',
          '1',
          '--manifest-path',
          join(root, 'native/core/Cargo.toml'),
        ],
        { cwd: join(root, 'native/core'), encoding: 'utf8', maxBuffer: 1 << 28 }
      )
    );
  const names = new Set([...meta.packages.map((pkg) => pkg.name), ...OUTSIDE]);
  // A crate that links one of OUTSIDE compiles what that one depends on too.
  const through = new Map(
    OUTSIDE.map((name) => {
      const manifest = join(root, 'native/core/crates', name, 'Cargo.toml');
      const text = existsSync(manifest) ? readFileSync(manifest, 'utf8') : '';
      return [name, [...text.matchAll(/^(mixdog-[\w-]+)\s*=/gm)].map((match) => match[1])];
    })
  );
  const linked = (dependencies) => [
    ...new Set(
      dependencies.flatMap((dep) => [dep.name, ...(through.get(dep.name) ?? [])]).filter((name) => names.has(name))
    ),
  ];
  return meta.packages.map((pkg) => ({
    name: pkg.name,
    dir: slash(relative(root, resolve(pkg.manifest_path, '..'))),
    deps: linked(pkg.dependencies),
    // What a build of the crate compiles: normal and build dependencies, optional ones included.
    buildDeps: linked(pkg.dependencies.filter((dep) => dep.kind !== 'dev')),
    requiredFeatures: [...new Set((pkg.targets ?? []).flatMap((target) => target['required-features'] ?? []))],
    testFeatures: pkg.metadata?.mixdog?.['test-features'] ?? [],
  }));
}

const CFG_TEST = /#\[\s*cfg\s*\(\s*test\s*\)\s*\]/y;
const INNER_CFG_TEST = /#!\[\s*cfg\s*\(\s*test\s*\)\s*\]/y;
const ANY_CFG_TEST = /#!?\[\s*cfg\s*\(\s*test\s*\)\s*\]/;

/** A Rust source split into the items under a plain #[cfg(test)] (a file under #![cfg(test)] whole) and the rest. */
export function splitCfgTest(text) {
  if (!ANY_CFG_TEST.test(text)) return { product: text, tests: '' };
  const code = codeMap(text);
  const product = [];
  const tests = [];
  let depth = 0;
  let from = 0;
  // The item under #[cfg(test)]: where it starts and the bracket depth it ends at.
  let item = null;
  const close = (end) => {
    tests.push(text.slice(item.start, end));
    from = end;
    item = null;
  };
  for (let i = 0; i < text.length; ) {
    if (!code[i]) {
      i += 1;
      continue;
    }
    const c = text[i];
    if (c === '#' && item === null) {
      INNER_CFG_TEST.lastIndex = i;
      if (depth === 0 && INNER_CFG_TEST.test(text)) return { product: '', tests: text };
      CFG_TEST.lastIndex = i;
      if (CFG_TEST.test(text)) {
        product.push(text.slice(from, i));
        from = i;
        item = { start: i, depth };
        i = CFG_TEST.lastIndex;
        continue;
      }
    }
    if (c === '{' || c === '(' || c === '[') depth += 1;
    else if (c === '}' || c === ')' || c === ']') {
      depth -= 1;
      // A closing bracket below the item's depth ends the block around it; one back at its depth ends its own body.
      if (item && depth < item.depth) close(i);
      else if (item && depth === item.depth && c === '}') close(i + 1);
    } else if (item && depth === item.depth && (c === ';' || c === ',')) close(i + 1);
    i += 1;
  }
  product.push(text.slice(from));
  return { product: product.join(''), tests: tests.join('\n') };
}

// A path named in a comment is prose, not a read.
const withoutCommentLines = (text) => text.replace(/^[ \t]*\/\/.*$/gm, '');

// The text of each source under `root`, read once: the selection and the store keys go over the same files.
function sourceTexts(root) {
  const texts = new Map();
  return (path) => {
    if (!texts.has(path)) texts.set(path, readFileSync(join(root, path), 'utf8'));
    return texts.get(path);
  };
}

// Comments and string contents blanked, line breaks kept.
function codeOnly(text) {
  const code = codeMap(text);
  let out = '';
  for (let from = 0, to = 0; from < text.length; from = to) {
    while (to < text.length && code[to] === code[from]) to += 1;
    const run = text.slice(from, to);
    out += code[from] ? run : run.replace(/[^\n]/g, ' ');
  }
  return out;
}

// One read of each crate's sources, split into what its tests alone compile and the rest.
function crateTexts(root, sourceOf) {
  const texts = new Map();
  return (crate) => {
    if (!texts.has(crate.name)) {
      const product = [];
      const tests = [];
      const files = [];
      let count = 0;
      for (const file of walkRust(join(root, crate.dir))) {
        const text = sourceOf(slash(relative(root, file)));
        const inside = slash(relative(join(root, crate.dir), file));
        const split = TEST_ONLY.test(inside) ? { product: '', tests: text } : splitCfgTest(text);
        product.push(withoutCommentLines(split.product));
        tests.push(withoutCommentLines(split.tests));
        if (split.product) files.push({ path: slash(relative(root, file)), text: split.product });
        count += (text.match(/#\[\s*(?:[A-Za-z0-9_]+::)*(?:test|rstest|test_case)\b/g) ?? []).length;
      }
      texts.set(crate.name, { product: product.join('\n'), tests: tests.join('\n'), files, count });
    }
    return texts.get(crate.name);
  };
}

// A crate names a path when its sources spell a prefix of it two or more segments deep (`fixtures/agent`) or join its first
// two segments one after the other (`.join("fixtures").join("agent")`), or spell a crate's folder as a path segment.
function pathNames(path) {
  const parts = path.split('/');
  const forms = [parts];
  if (path.startsWith('native/core/')) forms.push(parts.slice(2));
  if (path.startsWith('native/core/crates/')) forms.push(parts.slice(3));
  const plain = new Set();
  const joined = [];
  for (const form of forms) {
    const minimum = form[0] === 'native' && form[1] === 'core' ? 4 : 2;
    for (let end = form.length; end >= minimum; end -= 1) plain.add(form.slice(0, end).join('/'));
    // A crate's own name counts only as a path segment (`mixdog-store/src`, `.join("mixdog-store")`): prose names crates freely.
    if (form.length === 1) joined.push(new RegExp(`${escapeRegExp(form[0])}["'/\\\\]`));
    if (form.length >= 2 && minimum === 2)
      joined.push(new RegExp(`"${escapeRegExp(form[0])}"[\\s\\S]{0,160}?"${escapeRegExp(form[1])}"`));
  }
  return { plain: [...plain], joined };
}

export function crateReaders(root, crates, sourceOf = sourceTexts(root)) {
  const textOf = crateTexts(root, sourceOf);
  const readerCache = new Map();
  const readers = (path) => {
    if (readerCache.has(path)) return readerCache.get(path);
    const { plain, joined } = pathNames(path);
    const hit = (text) => plain.some((key) => text.includes(key)) || joined.some((re) => re.test(text));
    const product = [];
    const testOnly = [];
    for (const crate of crates) {
      if (crate.name === HACK) continue;
      const text = textOf(crate);
      if (hit(text.product)) product.push(crate.name);
      else if (hit(text.tests)) testOnly.push(crate.name);
    }
    const result = { product, testOnly };
    readerCache.set(path, result);
    return result;
  };
  // What a crate's product sources include (#[path], include_str! and the like): a test-only file among them is compiled
  // into the crate's dependents too.
  const includeCache = new Map();
  const included = (crate, path) => {
    if (!includeCache.has(crate.name))
      includeCache.set(
        crate.name,
        textOf(crate).files.flatMap((file) =>
          reachesOf(file.path, file.text, crate.dir).flatMap((reach) => (reach.path === undefined ? [] : [reach.path]))
        )
      );
    return includeCache.get(crate.name).some((reach) => path === reach || path.startsWith(`${reach}/`));
  };
  // A module file under src/ that the crate's tests alone compile: a `mod` line on its chain of declarations up to the crate
  // root stands under a plain #[cfg(test)] (splitCfgTest). Anything else is not proved and counts as product: a declaration
  // under another attribute (`#[cfg(any(test, feature = ...))]`), one made through #[path], one in a binary root as well as
  // the library's, one not found (a deleted or renamed file).
  const declarations = new Map();
  const declarationsIn = (parent) => {
    if (!declarations.has(parent)) {
      let text = null;
      try {
        text = sourceOf(parent);
      } catch {}
      // A `mod` line in a comment or a string declares nothing.
      declarations.set(parent, text === null ? null : splitCfgTest(codeOnly(text)));
    }
    return declarations.get(parent);
  };
  const testModules = new Map();
  const testModule = (crate, path) => {
    const key = `${crate.dir}\0${path}`;
    if (!testModules.has(key)) testModules.set(key, isTestModule(crate, path));
    return testModules.get(key);
  };
  const isTestModule = (crate, file) => {
    const src = `${crate.dir}/src`;
    const roots = ['lib.rs', 'main.rs'];
    if (!file.startsWith(`${src}/`)) return false;
    const dir = posix.dirname(file);
    const base = posix.basename(file);
    if (dir === src && roots.includes(base)) return false;
    const moduleDir = base === 'mod.rs' ? dir : null;
    const name = moduleDir ? posix.basename(moduleDir) : base.replace(/\.rs$/, '');
    const parentDir = moduleDir ? posix.dirname(moduleDir) : dir;
    const parents =
      parentDir === src ? roots.map((rootFile) => `${src}/${rootFile}`) : [`${parentDir}.rs`, `${parentDir}/mod.rs`];
    const declares = new RegExp(`(?:^|[^\\w])mod\\s+${escapeRegExp(name)}\\s*;`);
    const product = [];
    let test = false;
    for (const parent of parents) {
      const split = declarationsIn(parent);
      if (split === null) continue;
      if (declares.test(split.product)) product.push(parent);
      else if (declares.test(split.tests)) test = true;
    }
    if (product.length === 0) return test;
    if (test || product.length > 1) return false;
    return testModule(crate, product[0]);
  };
  return { textOf, readers, included, testModule };
}

// Test-only files that a feature of the crate links into its product build (DEV_LINKED_TESTS).
const devLinked = (path) =>
  path === 'native/core/crates/mixdog-core-session/src/session/tests.rs' ||
  path.startsWith(DEV_LINKED_TESTS) ||
  path === 'native/core/crates/mixdog-core-session/src/session/worktree_tests.rs';

function classifyChanges({ changed, all, byName, owner, readers, included, testModule }) {
  let whole = all;
  const direct = new Set();
  const propagate = new Set();
  const reasons = [];
  for (const raw of changed) {
    const path = slash(raw.trim());
    if (!path) continue;
    if (whole) break;
    // Only the standalone jobs load this file; workspace jobs use native/core/.config/nextest.toml.
    if (path === 'native/.config/nextest-standalone.toml') continue;
    if (NODE_TEST.test(path) && !owner(path)) continue;
    if (WHOLE.some((re) => re.test(path))) {
      whole = true;
      reasons.push(`${path}: reaches every crate`);
      continue;
    }
    const standalone = STANDALONE.exec(path);
    if (standalone) {
      direct.add(standalone[1]);
      propagate.add(standalone[1]);
      // Its native_mirrors holds the two manifests of each such library to one another.
      direct.add('mixdog-testkit');
      continue;
    }
    const crate = owner(path);
    if (crate) {
      if (crate.name === HACK) {
        whole = true;
        reasons.push(`${path}: the workspace hack changes every crate's features`);
        continue;
      }
      direct.add(crate.name);
      // A file of the crate's tests/, benches/ or examples/ targets, or a module its tests alone compile (testModule), is
      // compiled by no dependent: the crate alone is tested again, unless its product sources include the file or a feature
      // links it (DEV_LINKED_TESTS). A test-like name proves nothing: such a module may be compiled into the product. It is no
      // ownership proof either: other crates use #[path] to compile those very modules (app-server-daemon reads app-server
      // tests), and the readers below find them by the path. A reader propagates when its product sources read it.
      const testFile =
        (TARGET_ONLY.test(path.slice(crate.dir.length + 1)) || testModule(crate, path)) &&
        !devLinked(path) &&
        !included(crate, path);
      if (!testFile) propagate.add(crate.name);
      // Readers of the file by its path, and of the crate's folder by name (a test that walks the crate's sources); a test
      // file's change reaches the folder's readers' own tests alone.
      for (const [found, carries] of [
        [readers(path), true],
        [readers(crate.dir), !testFile],
      ]) {
        for (const name of found.product) {
          direct.add(name);
          if (carries) propagate.add(name);
        }
        for (const name of found.testOnly) direct.add(name);
      }
      continue;
    }
    // Outside the crates: a core input whose readers are listed (INPUT_READERS, held complete by the wiring test) reaches them,
    // any other core input every crate; any other path is read by no core job (scripts/ci/core-inputs.mjs: the wiring test
    // fails on a core source that reads outside that set). The sources' mention of a path is no reader proof here: README.md,
    // apps/desktop and the mobile workflows are named in comments and messages of crates that never read them.
    if (isCoreInput(path)) {
      const listed = inputReaders(path);
      if (listed && [...listed.product, ...listed.tests].every((name) => byName.has(name))) {
        for (const name of listed.product) {
          direct.add(name);
          propagate.add(name);
        }
        for (const name of listed.tests) direct.add(name);
        continue;
      }
      whole = true;
      reasons.push(`${path}: a core input outside the crates with no listed readers`);
    }
  }
  return { whole, direct, propagate, reasons };
}

function affectedPackages({ crates, byName, direct, propagate }) {
  // What compiles a changed or reading crate into its own build: reverse normal and build dependencies. A dev dependency
  // reaches only that crate's tests, so it is added once at the end and carries no further. Source readers are settled
  // by classifyChanges: a crate reached through a dependency has no changed file for another crate to read.
  const reached = new Set(propagate);
  for (let grew = true; grew; ) {
    grew = false;
    for (const crate of crates) {
      if (!reached.has(crate.name) && crate.buildDeps.some((dep) => reached.has(dep))) {
        reached.add(crate.name);
        grew = true;
      }
    }
  }
  const tested = crates.filter((crate) => crate.deps.some((dep) => reached.has(dep))).map((crate) => crate.name);
  const affected = new Set([...direct, ...reached, ...tested]);
  return withPrograms(affected, byName);
}

// The packages, with those whose programs their tests start.
function withPrograms(affected, byName) {
  // Core media replays spawn this binary beside deps; include its package so
  // nextest archives the non-test executable and its CARGO_BIN_EXE metadata.
  if (affected.size && byName.has('mixdog-exthost-worker')) affected.add('mixdog-exthost-worker');
  // The packages whose programs a selected crate's tests start; one of them may have such tests too.
  const programs = Object.entries(TEST_PROGRAMS);
  for (const name of affected)
    for (const [file, needed] of programs)
      if (byName.has(name) && file.startsWith(`${byName.get(name).dir}/`))
        for (const needs of needed.packages) affected.add(needs);
  affected.delete(HACK);
  return [...affected].filter((name) => byName.has(name)).sort();
}

// Code that differs by system: a file named for a system, the areas whose behaviour is the system's own whatever the code says,
// and a source or manifest that asks for the system in a `cfg`.
const NAMED_SYSTEMS = {
  macos: /(^|[/_.-])(macos|darwin|unix|posix)([/_.-]|$)/,
  windows: /(^|[/_.-])(windows|win32|win)([/_.-]|$)/,
};
const SYSTEM_AREA = /(^|[/_])(process|terminal|pty|paths?|install(er)?)([/_.]|$)/;

/** The systems beside Linux whose build of `text` a `cfg` in it changes. */
function cfgSystems(text) {
  const systems = new Set();
  for (const { index, 0: head } of text.matchAll(/\bcfg(?:_attr\b|\b!?)\s*\(/g)) {
    let end = index + head.length;
    for (let depth = 1; depth > 0 && end < text.length; end += 1) {
      if (text[end] === '(') depth += 1;
      else if (text[end] === ')') depth -= 1;
    }
    const predicate = text.slice(index, end);
    if (!/\b(windows|unix|target_(os|family|vendor))\b/.test(predicate)) continue;
    const negated = /\bnot\s*\(/.test(predicate);
    if (negated || /\b(unix|macos|apple)\b/.test(predicate)) systems.add('macos');
    if (negated || /\bwindows\b/.test(predicate)) systems.add('windows');
  }
  return systems;
}

/**
 * The systems beside Linux that the declarations of a source under `dir` are gated for: the `cfg`s on each `mod` line from the file up
 * to its target's root, on the inline modules around them, and `#![cfg]` in the files that hold them. A name two folders answer to
 * counts for both.
 */
function moduleSystems(root, dir, sourceOf) {
  const files = new Set(walkRust(join(root, dir)).map((file) => slash(relative(root, file))));
  const parents = new Map();
  const inner = new Map();
  for (const file of files) {
    const raw = sourceOf(file);
    const code = codeOnly(raw);
    // The code's blanks hide a string's text, and `target_os = "macos"` needs it.
    const source = (start, end) => withoutCommentLines(raw.slice(start, end));
    inner.set(
      file,
      cfgSystems(
        [...code.matchAll(/#!\[\s*cfg\s*\([^\]]*\]/g)].map((m) => source(m.index, m.index + m[0].length)).join('\n')
      )
    );
    const folder = posix.dirname(file);
    const bases = [folder, file.replace(/\.rs$/, '')];
    const blocks = [];
    let from = 0;
    for (const { index, 0: mark } of code.matchAll(/[{};]/g)) {
      const head = source(from, index);
      const name = /\bmod\s+(?:r#)?(\w+)\s*$/.exec(code.slice(from, index))?.[1];
      if (mark === '{') blocks.push({ name, head });
      else if (mark === '}') blocks.pop();
      else if (name) {
        const inside = blocks.flatMap((block) => block.name ?? []);
        const paths = [...head.matchAll(/\bpath\s*=\s*"([^"]+)"/g)].map((match) => match[1]);
        const gates = cfgSystems([...blocks.map((block) => block.head), head].join('\n'));
        for (const base of bases)
          for (const child of [`${name}.rs`, `${name}/mod.rs`, ...paths]) {
            const target = posix.join(base, ...inside, child);
            if (files.has(target) && target !== file)
              parents.set(target, [...(parents.get(target) ?? []), { file, gates }]);
          }
      }
      from = index + 1;
    }
  }
  return (path) => {
    const systems = new Set();
    const seen = new Set([path]);
    for (const file of seen)
      for (const parent of parents.get(file) ?? []) {
        for (const system of [...parent.gates, ...inner.get(parent.file)]) systems.add(system);
        seen.add(parent.file);
      }
    return systems;
  };
}

/**
 * The crates that own the system-specific code among `changed`, the packages their tests need, and the systems it is for. A library
 * outside the workspace is tested here through the crates that link it.
 */
function systemCrates({ root, crates: members, changed, byName, owner, textOf, sourceOf }) {
  const systems = new Set();
  const crates = new Set();
  const modules = new Map();
  const gatesOf = (dir, path) => {
    if (!modules.has(dir)) modules.set(dir, moduleSystems(root, dir, sourceOf));
    return modules.get(dir)(path);
  };
  for (const raw of changed) {
    const path = slash(raw.trim());
    const standalone = STANDALONE.exec(path)?.[1];
    const name = standalone ?? owner(path)?.name;
    if (!name || name === HACK) continue;
    let found = Object.keys(NAMED_SYSTEMS).filter((system) => NAMED_SYSTEMS[system].test(path));
    if (!found.length && /(\.rs|\/Cargo\.toml)$/.test(path)) {
      const text = SYSTEM_AREA.test(path) ? null : textOf(path);
      const dir = standalone ? `native/${standalone}` : byName.get(name).dir;
      found = text === null ? Object.keys(NAMED_SYSTEMS) : [...new Set([...cfgSystems(text), ...gatesOf(dir, path)])];
    }
    if (!found.length) continue;
    if (byName.has(name)) crates.add(name);
    else for (const crate of members) if (crate.buildDeps.includes(name)) crates.add(crate.name);
    for (const system of found) systems.add(system);
  }
  return { systems: [...systems], crates: [...crates].sort(), packages: withPrograms(new Set(crates), byName) };
}

/**
 * The text of each Rust source and manifest under native/ that differs between `base` and HEAD, both sides of it: a `cfg` the change
 * removes made the file as system-specific as one it adds. One diff, because git fetches the contents a blobless base lacks once for
 * it. Null for a path it does not hold, and for every path when git cannot tell.
 */
function changedTexts(root, base) {
  const texts = new Map();
  try {
    const diff = execFileSync(
      'git',
      [
        'diff',
        '--no-renames',
        '--no-ext-diff',
        '--no-textconv',
        '--no-color',
        '--text',
        '-U1000000',
        base,
        'HEAD',
        '--',
        ':(glob)native/**/*.rs',
        ':(glob)native/**/Cargo.toml',
      ],
      { cwd: root, encoding: 'utf8', maxBuffer: 1 << 30 }
    );
    for (const part of diff.split(/^(?=diff --git )/m)) {
      const path = /^diff --git a\/(.+) b\/\1\n/.exec(part)?.[1];
      if (path) texts.set(path, part);
    }
  } catch (error) {
    console.error(`[core-select] every changed source counts as system-specific: ${error.message}`);
  }
  return (path) => texts.get(path) ?? null;
}

// The #[ignore]d tests that need a Postgres runtime run from the same build; a profile whose package is not in the build
// has nothing to run, and `--no-tests=fail` would fail it. Linux always, one leg per profile; macOS in the full gate (`all`),
// both profiles inside `core-tests-macos`.
function pgProfilesOf(selected) {
  return PG_PROFILES.filter((profile) => selected.some((crate) => crate.name === profile.package)).map(
    (profile) => profile.name
  );
}

// The manifest folders of the packages whose rustdoc blocks a doctest leg runs (coverage/plan.json `rust.doctests`).
const DOCTEST_DIRS = JSON.parse(
  readFileSync(new URL('./coverage/plan.json', import.meta.url), 'utf8')
).rust.doctests.map((entry) => entry.manifestDir);

// Where the macOS jobs outside the core's single-job build/test run while the project's own Mac is on (GitHub's macOS runners
// are few: a job waiting for one was cancelled unacquired, run 46456221656, and a release failed for it).
// `mixdog-m4-gate` is reserved for signing and packaging, except non-release `core-real (macos)` below.
const OWN_MACS = { macos_side: 'mixdog-m4-build2' };

// A busy machine is still chosen: waiting for it ends sooner than a hosted runner that builds from nothing (the M4's core job
// was at most 23 minutes, a hosted Mac's 59, run 53062310239). Pushes supersede each other, so one push's job at most stands
// before a release's. A job whose machine goes offline waits until GitHub fails it (24 hours).
// The signing Mac is the exception: a push takes it only while it is idle and no release runs or waits.
export function gateRunners(runners, { event, releasing } = {}) {
  const held = (r) => event === 'push' && r.name === 'mixdog-m4-gate' && (r.busy || releasing);
  return runners.filter((r) => r.status === 'online' && !held(r)).map((r) => r.name);
}

// core-real's systems, with the target of the shipped mixdogd the release's call boots.
const REAL = {
  linux: { runner: 'ubuntu-22.04', unix: true, target: 'x86_64-unknown-linux-gnu' },
  // mixdog-m4-gate handles macOS core-real, but not on a release's call: signing and packaging take that runner. The release's
  // runs on mixdog-m4-build2, which has built the arm64 mixdogd by then: release.yml calls the gate once that build has ended, and
  // no build, signing or packaging of the release takes that runner after it.
  macos: {
    runner: 'macos-15',
    ownRunner: 'mixdog-m4-gate',
    releaseRunner: 'mixdog-m4-build2',
    unix: true,
    target: 'aarch64-apple-darwin',
  },
  windows: { runner: 'windows-2022', unix: false, target: 'x86_64-pc-windows-msvc' },
};
function jobMatrices({
  scope,
  tests,
  entry,
  mixdogdDev,
  mixdogdWindows,
  windowsDaemonStored,
  systems,
  tested,
  ownMachines,
  release,
  linuxShippingDone,
}) {
  // One test job per system, each needing only its own system's archive.
  const test = {};
  const build = {};
  for (const { maxLegs, testsPerLeg = TESTS_PER_LEG, buildRunner, testRunner, daemonRunner, ...system } of SYSTEMS) {
    const on = scope !== 'none' && tested.includes(system.os);
    // release.yml waits for mixdogd-linux-x64 before calling this gate. An unnamed caller gives no such guarantee.
    const buildReserved = release && !linuxShippingDone && buildRunner === 'mixdog-pc-linux';
    const buildOwn = Boolean(buildRunner) && !buildReserved && ownMachines.includes(buildRunner);
    // One build of the selection per system, on one runner.
    const runner = buildOwn ? buildRunner : system.runner;
    build[system.os] = on ? [{ os: system.os, runner }] : [];
    // An own test runner runs every test of its system in one leg: it is one runner, so more legs would only queue.
    // On full gates where Windows builds on `mixdog-pc` (the same PC that hosts `mixdog-pc-linux` in WSL), keep Linux
    // tests on hosted `ubuntu-22.04` legs: run in WSL they take up to 19 GB of the PC's memory during Windows' peak
    // compile wave and stall its big compiles.
    const linuxSharesPcWithWindows =
      system.os === 'linux' && systems.includes('windows') && ownMachines.includes('mixdog-pc');
    const testReserved = release && testRunner === 'mixdog-pc-linux';
    const testOwn =
      Boolean(testRunner) && !testReserved && ownMachines.includes(testRunner) && !linuxSharesPcWithWindows;
    const needed = scope === 'all' ? maxLegs : Math.min(maxLegs, Math.max(1, Math.ceil(tests / testsPerLeg)));
    let legs = 0;
    if (on && maxLegs) legs = testOwn ? 1 : needed;
    test[system.os] = Array.from({ length: legs }, (_, index) => ({
      ...system,
      runner: testOwn ? testRunner : system.runner,
      part: index + 1,
      of: legs,
    }));
  }
  // The dev daemon is its own job per system (`mixdogd-linux`, `mixdogd-windows`), beside the archive build rather than after it. The Linux entry scenarios
  // (core-entry) drive it even when no Node lane needs it. The Windows hidden-window app boot (desktop-computer-boot) starts the
  // app against this run's Windows dev daemon; the desktop-computer shards take no daemon.
  // When core-build-<os> already takes the project's own machine, keep mixdogd-<os> on the hosted runner so the two jobs run
  // in parallel instead of queueing behind each other on the one machine. On release calls, keep the dev builds off
  // the PC while it builds the Windows release and Linux test archive. A Windows daemon whose programs
  // the store already holds builds nothing: its hand-off is a download and an upload, 21 s on a hosted runner (149142370413)
  // against 249 s on the PC (48353916801), where core-lint (windows) queued behind it (12:47 in 48550744143).
  const daemonMatrixFor = (os, wanted) => {
    if (!wanted) return [];
    const system = SYSTEMS.find((entry) => entry.os === os);
    const archiveOnOwn = build[os].some((entry) => entry.runner === system.daemonRunner);
    const reservedForRelease =
      release && (system.daemonRunner === 'mixdog-pc2' || system.daemonRunner === 'mixdog-pc-linux');
    const handoffOnly = os === 'windows' && windowsDaemonStored;
    return [
      {
        os: system.os,
        runner:
          !archiveOnOwn &&
          !reservedForRelease &&
          !handoffOnly &&
          system.daemonRunner &&
          ownMachines.includes(system.daemonRunner)
            ? system.daemonRunner
            : system.runner,
        exe: system.exe,
      },
    ];
  };
  const mixdogdLinuxMatrix = daemonMatrixFor('linux', mixdogdDev || entry);
  const mixdogdWindowsMatrix = daemonMatrixFor('windows', mixdogdWindows);
  return { mixdogdLinuxMatrix, mixdogdWindowsMatrix, test, build };
}

// The crate that owns a path: the one with the deepest directory containing it.
const ownerOf = (crates) => {
  const byDir = new Map();
  for (const crate of crates) if (!byDir.has(crate.dir)) byDir.set(crate.dir, crate);
  return (path) => {
    for (let end = path.length; end > 0; end = path.lastIndexOf('/', end - 1)) {
      const crate = byDir.get(path.slice(0, end));
      if (crate) return crate;
    }
    return undefined;
  };
};

// The programs a job keeps in a store keyed by their inputs instead of building them again (release-gate.yml): the development
// mixdogd with the two programs built beside it (jobs mixdogd-<os>), the release mixdogd and the non-shipping one (core-real),
// the relay (relay-rust). Each key hashes its build spec: what the job's `cargo build` is given (the cargo profile, the
// features, extra RUSTFLAGS, the target, and the rustc wrapper: `rustc-threads` is the action's RUSTC_WORKSPACE_WRAPPER). The
// wiring test holds every build step of release-gate.yml to its spec, so the static labels of the keys never stand for a build
// that changed. `windowsSelfHostedFeatures` is the PC's `codegen` of mixdogd-windows (no behaviour, a shared compile cache).
export const STORE_BUILDS = {
  mixdogd_dev: {
    packages: ['mixdog-cli', 'mixdog-entry', 'mixdog-askpass'],
    bins: ['mixdogd', 'mixdog', 'mixdog-askpass'],
    profile: 'dev',
    features: ['dev-controls'],
    windowsSelfHostedFeatures: ['mixdog-protocol/codegen', 'mixdog-app-protocol/codegen'],
    rustflags: '',
    target: 'host',
    wrapper: 'rustc-threads',
  },
  mixdogd: {
    packages: ['mixdog-cli'],
    bins: ['mixdogd'],
    profile: 'release',
    features: [],
    rustflags: '',
    target: 'host',
    wrapper: 'none',
  },
  mixdogd_nonshipping: {
    packages: ['mixdog-cli'],
    bins: ['mixdogd'],
    profile: 'dev',
    features: [],
    rustflags: '',
    target: 'host',
    wrapper: 'rustc-threads',
  },
  relay: {
    packages: ['mixdog-relay'],
    bins: [],
    profile: 'release-relay',
    features: [],
    rustflags: '',
    target: 'host',
    wrapper: 'none',
  },
};
export const STORES = Object.fromEntries(Object.entries(STORE_BUILDS).map(([name, spec]) => [name, spec.packages]));
// Only a hosted-compatible entry can turn the Windows daemon build into a hand-off.
export const WINDOWS_DEV_STORE = 'mixdogd-dev-windows-X64-zstd-dev-controls-';

/**
 * The inputs of a program built from `packages`, as indexes into `paths`: every tracked file of the crates its build compiles, the
 * workspace manifest, lockfile, cargo config, vendor crates and toolchain pin (WORKSPACE_INPUTS), and the paths outside the crates
 * that its compiled sources and build scripts read (the folder of a module file read through #[path]). Not this gate, its scripts,
 * nor the rest of the core inputs. A crate is compiled when it is a normal or build dependency of one
 * compiled (optional ones included, whatever the features), or when a source the build compiles (any but a crate's tests/,
 * benches/ and examples/, and every file a compiled one includes) reaches into it (core-inputs.mjs reachesOf:
 * include_str!, include_bytes!, include!, #[path], the fixture macros, the CARGO_MANIFEST_DIR climbs; a reach to the repository
 * root counts what REVIEWED says it reads, and a reach the scan cannot resolve counts every crate).
 * The gate uses paths in index order; a local source scan can supply the working tree instead. `scans` holds what each source
 * reads, for the programs that share sources.
 */
export function storeInputs({
  root,
  crates,
  stage,
  paths = stagePaths(stage),
  packages,
  sourceOf = sourceTexts(root),
  scans = new Map(),
}) {
  const byName = new Map(crates.map((crate) => [crate.name, crate]));
  const owner = ownerOf(crates);
  const tracked = new Set(paths);
  // A program's build compiles no file of a crate's tests/, benches/ or examples/ unless a compiled source includes it.
  const sources = new Map();
  for (const path of paths) {
    const crate = path.endsWith('.rs') && !path.includes('/vendor/') && owner(path);
    if (crate && !TARGET_ONLY.test(path.slice(crate.dir.length + 1)))
      sources.set(crate.name, [...(sources.get(crate.name) ?? []), path]);
  }
  const built = new Set();
  const reads = new Set();
  const scanned = new Set();
  const pending = [...packages];
  const files = [];
  const add = (name) => {
    if (name && !built.has(name)) pending.push(name);
  };
  // A manifest's `path = "../..."` (a [lib] path, a path dependency) reaches beyond its crate.
  const manifests = new Set();
  const scanManifest = (dir) => {
    if (manifests.has(dir) || !tracked.has(`${dir}/Cargo.toml`)) return;
    manifests.add(dir);
    const manifest = readFileSync(join(root, dir, 'Cargo.toml'), 'utf8');
    for (const match of manifest.matchAll(/\bpath\s*=\s*"([^"]+)"/g)) read(posix.normalize(posix.join(dir, match[1])));
    // `name.workspace = true` takes the path the workspace manifest gives the dependency.
    for (const match of manifest.matchAll(
      /^([\w-]+)(?:\.workspace\s*=\s*true|\s*=\s*\{[^}\n]*\bworkspace\s*=\s*true)/gm
    ))
      if (workspacePaths.has(match[1])) read(posix.normalize(posix.join('native/core', workspacePaths.get(match[1]))));
  };
  const workspacePaths = new Map();
  if (tracked.has('native/core/Cargo.toml'))
    for (const match of readFileSync(join(root, 'native/core/Cargo.toml'), 'utf8').matchAll(
      /^([\w-]+)\s*=\s*\{[^}\n]*\bpath\s*=\s*"([^"]+)"/gm
    ))
      workspacePaths.set(match[1], match[2]);
  // A crate outside the workspace (the core's build of native/mixdog-spawn and the three like it, which `cargo metadata` of the
  // workspace does not list) and a standalone native tool are read whole: manifest, build script and every source, each scanned.
  const readTree = (dir) => {
    if (reads.has(dir)) return;
    reads.add(dir);
    for (const file of paths) if (file.startsWith(`${dir}/`) && file.endsWith('.rs')) files.push(file);
    scanManifest(dir);
  };
  function read(path) {
    const crate = owner(path);
    add(crate?.name);
    if (crate) return;
    const tree = /^native\/(?:mixdog-[^/]+|core\/crates\/[^/]+)/.exec(path)?.[0];
    // otherwise a module file brings its siblings: the folder of a Rust source is read
    if (tree) readTree(tree);
    else reads.add(path.endsWith('.rs') ? posix.dirname(path) : path);
  }
  while (pending.length || files.length) {
    if (pending.length) {
      const name = pending.pop();
      if (built.has(name)) continue;
      const crate = byName.get(name);
      if (!crate) continue;
      built.add(name);
      for (const dep of crate.buildDeps) add(dep);
      files.push(...(sources.get(name) ?? []));
      scanManifest(crate.dir);
      continue;
    }
    const file = files.pop();
    if (scanned.has(file)) continue;
    scanned.add(file);
    const base = owner(file)?.dir ?? file.slice(0, file.lastIndexOf('/'));
    if (!scans.has(file)) {
      const text = sourceOf(file);
      scans.set(file, {
        reaches: reachesOf(file, text, base),
        watched: file.endsWith('/build.rs') ? buildScriptReads(text, base) : [],
      });
    }
    const { reaches, watched } = scans.get(file);
    for (const reach of reaches) {
      if (reach.path !== undefined) {
        read(reach.path);
        if (reach.path.endsWith('.rs') && tracked.has(reach.path)) files.push(reach.path);
      } else if (reach.review === 'root') for (const path of REVIEWED[file]?.reads ?? []) read(path);
      else for (const other of crates) add(other.name);
    }
    for (const path of watched) read(path);
  }
  // A path a compiled source reads that no crate owns: itself and what is under it, else (a file no one tracks, such as a
  // generated one a build script watches through its folder) the nearest folder that holds a tracked file.
  const roots = [...reads].map((read) => {
    let root = read;
    while (root && root !== '.' && !paths.some((path) => path === root || path.startsWith(`${root}/`)))
      root = posix.dirname(root);
    return root;
  });
  const inputs = [];
  paths.forEach((path, index) => {
    const crate = owner(path);
    if (
      crate
        ? built.has(crate.name)
        : WORKSPACE_INPUTS.test(path) || roots.some((root) => path === root || path.startsWith(`${root}/`))
    )
      inputs.push(index);
  });
  return { built, inputs };
}

// dev-controls links session::tests (with its submodules in session/tests/) and worktree_tests through test-support, so
// their contents stay in the dev key. For every other candidate, dev-store.mjs must prove absence from Cargo's dep-info before
// the job may save under the reduced key.
const DEV_LINKED_TESTS = 'native/core/crates/mixdog-core-session/src/session/tests/';
// The sources the dev keys leave out: a test-named file, or a module its crate's tests alone compile (testModule) on the
// conditions classifyChanges sets for one. A file no crate owns is not proved and stays in the key. dev-store.mjs refuses a
// build that compiled any of them.
export function devTestSources({ root, crates, metadata }) {
  const all = crates ?? readWorkspace({ root, metadata });
  return testSources({ owner: ownerOf(all), ...crateReaders(root, all) });
}

function testSources({ owner, included, testModule }) {
  return (path) => {
    if (!path.startsWith('native/core/crates/') || !path.endsWith('.rs') || devLinked(path)) return false;
    const crate = owner(path);
    if (!crate) return false;
    return TEST_ONLY.test(path) || (testModule(crate, path) && !included(crate, path));
  };
}

const stagePaths = (stage) => stage.map((entry) => entry.slice(entry.indexOf('\t') + 1));

function programKeys({ root, crates, stage, sourceOf, devTestSource }) {
  const keys = {};
  const paths = stagePaths(stage);
  const scans = new Map();
  for (const [name, spec] of Object.entries(STORE_BUILDS)) {
    const { inputs } = storeInputs({ root, crates, paths, packages: spec.packages, sourceOf, scans });
    const key = (dev) => {
      const hash = createHash('sha256').update(`${canonical(spec)}\n`);
      for (const index of inputs) {
        const entry = stage[index];
        const path = paths[index];
        // Keep the file set and modes: adding a module or replacing it with a link still invalidates the build.
        hash.update(`${dev && devTestSource(path) ? entry.replace(/^(100\d+) [a-f0-9]+ /, '$1 - ') : entry}\n`);
      }
      return hash.digest('hex').slice(0, 40);
    };
    // Every key but relay's leaves test sources out: dev-store.mjs refuses to save a build whose dep-info names one.
    keys[`store_key_${name}`] = key(name !== 'relay');
  }
  return keys;
}

/**
 * @param {object} options
 * @param {boolean} [options.all] the full gate: every crate on the three systems, whatever changed (otherwise a push or a pull
 *   request: the crates the change can affect, on Linux)
 * @param {boolean} [options.shipped] a release commit whose base passed the full gate: no crate is selected, and core-real
 *   runs on the three systems, on the release's own build
 * @param {string[]} [options.stage] the tracked files (`git ls-files -s`), for the store keys
 * @param {string[]} [options.ownMachines] the project's own runners that are online now (SYSTEMS `buildRunner`): a system
 *   whose machine is among them builds its archive (and its dev daemon when core-build-<os> is not using that machine)
 *   there, any other on its hosted runner. None for a pull request from a fork.
 * @param {(path: string) => string | null} [options.systemText] a push's: the text of a changed Rust source or manifest, both sides
 *   of the change, or null when it cannot be read (systemCrates)
 */
export function selectCore({
  root,
  changed,
  all = false,
  shipped = false,
  release = false,
  gate = '',
  ownMachines = [],
  mixdogdDev = false,
  mixdogdWindows = false,
  storedKeys = new Set(),
  systemText,
  metadata,
  stage,
}) {
  const crates = readWorkspace({ root, metadata });
  const byName = new Map(crates.map((crate) => [crate.name, crate]));
  const owner = ownerOf(crates);

  const sourceOf = sourceTexts(root);
  const { textOf, readers, included, testModule } = crateReaders(root, crates, sourceOf);
  const { whole, direct, propagate, reasons } = classifyChanges({
    changed,
    all,
    byName,
    owner,
    readers,
    included,
    testModule,
  });

  let scope = 'none';
  let packages = [];
  if (whole) {
    scope = 'all';
    packages = crates.map((crate) => crate.name).sort();
  } else {
    packages = affectedPackages({ crates, byName, direct, propagate });
    if (packages.length) scope = 'packages';
  }

  const selected =
    scope === 'all' ? crates.filter((crate) => crate.name !== HACK) : packages.map((name) => byName.get(name));
  const tests = selected.reduce((sum, crate) => sum + textOf(crate).count, 0);

  const argsOf = (names) => names.map((name) => `-p ${name}`).join(' ');
  const filterOf = (names) => names.map((name) => `package(=${name})`).join(' | ');
  const archiveArgs = scope === 'all' ? '--workspace' : argsOf(packages);
  const filter = scope === 'all' ? 'all()' : filterOf(packages);
  // A partial build may not include the dependents that enable the crate's own test features in the full workspace.
  const featuresOf = (list, partial) =>
    list
      .flatMap((crate) => {
        const enabled = new Set(crate.requiredFeatures);
        if (partial) for (const feature of crate.testFeatures) enabled.add(feature);
        return [...enabled].map((feature) => `${crate.name}/${feature}`);
      })
      .join(',');
  const features = featuresOf(selected, scope === 'packages');
  const pgProfiles = pgProfilesOf(selected);
  const [linuxSystem] = SYSTEMS.filter((system) => system.os === 'linux').map(
    ({ maxLegs, buildRunner, testRunner, daemonRunner, ...system }) => system
  );
  const pgMatrix = pgProfiles.map((profile) => ({ ...linuxSystem, profile }));
  // The full gate tests on the three systems; a push and a pull request on Linux, and a push the crates whose system-specific code
  // it changed on that code's systems too.
  const systems = all ? SYSTEMS.map((system) => system.os) : ['linux'];
  const touched = systemCrates({
    root,
    crates,
    changed: all || !systemText ? [] : changed,
    byName,
    owner,
    textOf: systemText,
    sourceOf,
  });
  const tested = [...systems, ...touched.systems];
  const pgMacos = all ? pgProfiles : [];
  const entry = selected.some((crate) => crate.name === 'mixdog-entry');
  // Only release.yml (`gate: release`) runs `mixdogd-build.yml` beside the gate; other workflow_call callers
  // (`refresh-runtime-manifest.yml` -> `runtime-refresh`, `tidy-engines-mirror.yml` -> `mirror`) never build mixdogd.
  const reserveForMixdogd = (release || shipped) && (!gate || gate === 'release');
  const storeKeys = stage
    ? programKeys({ root, crates, stage, sourceOf, devTestSource: testSources({ owner, included, testModule }) })
    : {};
  const { mixdogdLinuxMatrix, mixdogdWindowsMatrix, test, build } = jobMatrices({
    scope,
    tests,
    entry,
    mixdogdDev,
    mixdogdWindows,
    windowsDaemonStored:
      storeKeys.store_key_mixdogd_dev !== undefined &&
      storedKeys.has(`${WINDOWS_DEV_STORE}${storeKeys.store_key_mixdogd_dev}`),
    systems,
    tested,
    ownMachines,
    release: reserveForMixdogd,
    linuxShippingDone: gate === 'release',
  });
  const daemonOnPc2 = mixdogdWindowsMatrix.some((entry) => entry.runner === 'mixdog-pc2');
  // Only the call named `release` starts after the release's arm64 mixdogd build: a reserved call without a name stays hosted.
  const real = (shipped ? SYSTEMS.map((system) => system.os) : systems).map((os) => {
    const { ownRunner, releaseRunner, ...system } = REAL[os];
    const releaseOwn = gate === 'release' ? releaseRunner : undefined;
    const own = reserveForMixdogd ? releaseOwn : ownRunner;
    // Without its own machine (offline, or held back from a push), the release's Mac takes it.
    const chosen = [own, own && releaseRunner].find((name) => ownMachines.includes(name));
    return { os, ...system, runner: chosen ?? system.runner };
  });
  // `mixdog-pc-linux2` is WSL on the PC that builds core-tests (windows), the full gate's longest job (median 894 s, ending
  // at 972 s in 15 runs): lint there was the fourth Rust build on that PC. On a hosted runner it took the same time (median
  // 367 s against 364 s, ending at 497 s against 429 s, 5 and 12 runs), far inside the Windows job.
  const windowsOnPc = all && build.windows.some(({ runner }) => runner === 'mixdog-pc');
  // Clippy and the plain stable compile on the systems the core is built for (the full gate's three, Linux otherwise).
  const lint =
    scope === 'none'
      ? []
      : // macOS lint never runs on `mixdog-m4-build`, so it never delays core-tests-macos (below: `mixdog-m4-build2`).
        // Windows lint runs on `mixdog-pc2` when online on non-release runs so a 4-vCPU hosted
        // runner does not recompile workspace crates, unless the dev daemon builds there: queued behind that build it ended
        // the run (48550744143: 12:47 queued, 12:35 run), and on a hosted runner it ends (613-973 s on release calls) before
        // desktop-computer, which waits for that build. Linux lint uses `mixdog-pc-linux2` (keeping `mixdog-pc-linux` free for
        // `core-build-linux` and `mixdogd-linux`). On release calls, both stay on their hosted runners so `mixdog-pc2` and
        // `mixdog-pc-linux2` stay free for `mixdogd-build.yml`.
        // macOS lint stays off `mixdog-m4-gate`: run 50726876715 linted there (532 s) while core-real (macos) queued behind it
        // (ending at 945 s); on `mixdog-m4-build2` the lint and the side jobs (227 s), which only the final gate needs, end before
        // core-tests on both systems.
        SYSTEMS.filter((system) => systems.includes(system.os)).map(({ os, runner }) => ({
          os,
          runner:
            os === 'macos' && ownMachines.includes(OWN_MACS.macos_side)
              ? OWN_MACS.macos_side
              : os === 'windows' && !reserveForMixdogd && !daemonOnPc2 && ownMachines.includes('mixdog-pc2')
                ? 'mixdog-pc2'
                : os === 'linux' && !reserveForMixdogd && !windowsOnPc && ownMachines.includes('mixdog-pc-linux2')
                  ? 'mixdog-pc-linux2'
                  : runner,
        }));
  // The doctest packages (coverage/plan.json rust.doctests) the selection holds.
  const doctests = selected.filter((crate) => DOCTEST_DIRS.includes(crate.dir)).map((crate) => crate.name);
  return {
    core: scope !== 'none',
    core_systems: JSON.stringify(scope === 'none' ? [] : systems),
    core_macos: scope !== 'none' && tested.includes('macos'),
    core_windows: scope !== 'none' && tested.includes('windows'),
    build_matrix_linux: JSON.stringify({ include: build.linux }),
    core_real_matrix: JSON.stringify({ include: real }),
    lint_matrix: JSON.stringify({ include: lint }),
    core_doctests: JSON.stringify(doctests),
    // Clippy lints the daemon, so it runs when the selection holds it.
    core_daemon: selected.some((crate) => crate.name === 'mixdog-app-server-daemon'),
    core_scope: scope,
    core_packages: scope === 'all' ? '' : packages.join(' '),
    core_archive_args: archiveArgs,
    core_filter: filter,
    core_features: features,
    // What macOS and Windows build and test.
    core_system_args: all ? archiveArgs : argsOf(touched.packages),
    core_system_filter: all ? filter : filterOf(touched.crates),
    core_system_features: all
      ? features
      : featuresOf(
          touched.packages.map((name) => byName.get(name)),
          true
        ),
    core_pg: pgMatrix.length > 0,
    core_pg_matrix: JSON.stringify({ include: pgMatrix }),
    core_pg_macos_profiles: JSON.stringify(pgMacos),
    core_entry: entry,
    core_tests: tests,
    core_build: scope !== 'none',
    mixdogd_linux: mixdogdLinuxMatrix.length > 0,
    mixdogd_windows: mixdogdWindowsMatrix.length > 0,
    mixdogd_matrix_linux: JSON.stringify({ include: mixdogdLinuxMatrix }),
    mixdogd_matrix_windows: JSON.stringify({ include: mixdogdWindowsMatrix }),
    test_matrix_linux: JSON.stringify({ include: test.linux }),
    // Also when lint runs there: the side jobs queue behind it, but a push's hosted macOS job went unacquired for 15 minutes
    // ("not acquired by Runner of type hosted even after multiple attempts") and failed the gate.
    macos_side: ownMachines.includes(OWN_MACS.macos_side) ? OWN_MACS.macos_side : 'macos-15',
    // Where macOS builds and tests (core-tests-macos): the M4 while it is on.
    macos_build: build.macos[0]?.runner ?? SYSTEMS.find((system) => system.os === 'macos').runner,
    // Where Windows builds and tests (core-tests-windows): the PC while it is on.
    windows_build: build.windows[0]?.runner ?? SYSTEMS.find((system) => system.os === 'windows').runner,
    ...storeKeys,
    reasons,
  };
}

function parseArgs(argv) {
  const out = { all: false, release: false, mixdogdDev: false };
  for (let i = 0; i < argv.length; i += 1) {
    const arg = argv[i];
    if (arg === '--all') out.all = true;
    else if (arg === '--shipped') out.shipped = true;
    else if (arg === '--release') out.release = true;
    else if (arg === '--gate') out.gate = argv[++i];
    else if (arg === '--own-machines') out.ownMachines = argv[++i].split(',').filter(Boolean);
    else if (arg === '--changed') out.changed = argv[++i];
    else if (arg === '--mixdogd-dev') out.mixdogdDev = argv[++i] === 'true';
    else if (arg === '--mixdogd-windows') out.mixdogdWindows = argv[++i] === 'true';
    else if (arg === '--stored-keys') out.storedKeys = argv[++i];
    else if (arg === '--system-base') out.systemBase = argv[++i];
    else if (arg === '--metadata') out.metadata = argv[++i];
    else if (arg === '--root') out.root = argv[++i];
    else throw new Error(`unknown argument ${arg}`);
  }
  return out;
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  const args = parseArgs(process.argv.slice(2));
  const root = resolve(args.root ?? fileURLToPath(new URL('../..', import.meta.url)));
  const changed = args.changed ? readFileSync(args.changed, 'utf8').split(/\r?\n/).filter(Boolean) : [];
  const result = selectCore({
    root,
    changed,
    all: args.all,
    shipped: args.shipped,
    release: args.release,
    gate: args.gate ?? process.env.GATE_NAME ?? '',
    ownMachines: args.ownMachines,
    mixdogdDev: args.mixdogdDev,
    mixdogdWindows: args.mixdogdWindows,
    storedKeys: new Set(args.storedKeys ? readFileSync(args.storedKeys, 'utf8').split(/\r?\n/).filter(Boolean) : []),
    systemText: args.systemBase && !args.all ? changedTexts(root, args.systemBase) : undefined,
    metadata: args.metadata ? JSON.parse(readFileSync(args.metadata, 'utf8')) : undefined,
    stage: execFileSync('git', ['ls-files', '-s', '-z'], { cwd: root, encoding: 'utf8', maxBuffer: 1 << 28 })
      .split('\0')
      .filter(Boolean),
  });
  const { reasons, ...outputs } = result;
  for (const reason of reasons) console.error(`[core-select] ${reason}`);
  console.error(
    `[core-select] scope ${result.core_scope}: ${result.core_packages || '(every crate)'}; ${result.core_tests} tests, legs ${SYSTEMS.filter(
      (system) => system.maxLegs
    )
      .map((system) => `${system.os} ${JSON.parse(result[`test_matrix_${system.os}`]).include.length}`)
      .join(', ')}`
  );
  for (const [name, value] of Object.entries(outputs)) console.log(`${name}=${value}`);
}
