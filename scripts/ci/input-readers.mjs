// Holds INPUT_READERS (core-inputs.mjs) to what the core's sources read: core-select.mjs tests only the crates it names for an
// input outside the crates, so a crate that reads one and is not listed would go untested.
import { posix } from 'node:path';

import {
  buildScriptReads,
  codeMap,
  INPUT_READERS,
  inputReaders,
  reachesOf,
  REPO_LITERAL,
  REVIEWED,
  TEST_PROGRAMS,
} from './core-inputs.mjs';
import { crateReaders, splitCfgTest, TEST_ONLY } from './core-select.mjs';
import { withImports } from './lane-core-reads.mjs';

const CODE = /\.(?:[cm]?js|ts)$/;

// The crates of the core: `names` by folder, the folder of a source's crate, and a source split into what a build of the crate
// compiles and what its tests alone do.
function coreCrates(tracked, read) {
  const manifests = tracked.filter(
    (path) => /^native\/core\/.*\/Cargo\.toml$/.test(path) && !path.includes('/vendor/')
  );
  const names = new Map(
    manifests.map((path) => [posix.dirname(path), /^\s*name\s*=\s*"([^"]+)"/m.exec(read(path))?.[1]])
  );
  const dirOf = (file) => {
    let dir = posix.dirname(file);
    while (dir !== '.' && !names.has(dir)) dir = posix.dirname(dir);
    return dir;
  };
  // testModule finds no module declared through #[path]; those are test sources by their name.
  const { testModule } = crateReaders('', [], read);
  const split = (file, dir, text) =>
    TEST_ONLY.test(file.slice(dir.length + 1)) || testModule({ dir }, file)
      ? { product: '', tests: text }
      : splitCfgTest(text);
  const sources = tracked.filter(
    (file) => file.startsWith('native/core/') && file.endsWith('.rs') && !file.includes('/vendor/')
  );
  return { names, dirOf, split, sources };
}

/**
 * What each crate reads beyond native/core: the reaches of its sources and build script, what REVIEWED says of a reach the scan
 * cannot resolve, and the reads of a source of another crate it compiles (#[path], include!, with that source's modules).
 * @returns {{crate: string, product: boolean, file: string, path: string}[]}
 */
function crateReads(tracked, read) {
  const known = new Set(tracked);
  const { names, dirOf, split, sources } = coreCrates(tracked, read);
  const reads = [];
  const compiled = [];
  for (const file of sources) {
    const text = read(file);
    const dir = dirOf(file);
    const crate = names.get(dir);
    const { product } = split(file, dir, text);
    const named = (source) =>
      reachesOf(file, source, dir).flatMap((reach) => {
        if (reach.path !== undefined) return [reach.path];
        // From the repository root: what REVIEWED says, and each tracked file the source spells by a folder path (`package.json`
        // alone is mostly a fixture's name).
        const literals = [...source.matchAll(REPO_LITERAL)]
          .map((match) => match[1])
          .filter((path) => path.includes('/') && known.has(path));
        return [...(REVIEWED[file]?.reads ?? []).map((path) => path.replace(/\/$/, '')), ...literals];
      });
    const inProduct = new Set(product ? named(product) : []);
    for (const path of new Set(named(text)))
      if (!path.startsWith('native/core/')) reads.push({ crate, product: inProduct.has(path), file, path });
      else if (path.endsWith('.rs') && dirOf(path) !== dir)
        compiled.push({ crate, product: inProduct.has(path), path });
    if (posix.basename(file) === 'build.rs')
      for (const path of buildScriptReads(text, dir)) reads.push({ crate, product: true, file, path });
  }
  for (const { crate, product, path } of compiled) {
    const modules = /\/(?:mod|lib|main)\.rs$/.test(path) ? posix.dirname(path) : path.replace(/\.rs$/, '');
    for (const site of [...reads])
      if (site.file === path || site.file.startsWith(`${modules}/`))
        reads.push({ ...site, crate, product: product && site.product });
  }
  return reads;
}

/** What is wrong with INPUT_READERS against the core's sources: an empty list when every reader is listed. */
export function readerProblems(tracked, read, entries = INPUT_READERS) {
  const known = new Set(tracked);
  const outside = tracked.filter((path) => !path.startsWith('native/core/'));
  const problems = new Set();
  const seen = new Map(entries.map((entry) => [entry, new Set()]));
  for (const { crate, product, file, path } of crateReads(tracked, read)) {
    // A module the crate starts brings the modules it imports; a folder is read file by file.
    let files = known.has(path) ? [path] : outside.filter((entry) => entry.startsWith(`${path}/`));
    if (!files.length) files = [path];
    else if (known.has(path) && CODE.test(path)) files = withImports(known, read, files);
    for (const input of files) {
      for (const entry of entries) if (entry.inputs.test(input)) seen.get(entry).add(crate);
      const listed = inputReaders(input, entries);
      if (!listed || listed.product.includes(crate)) continue;
      if (product) problems.add(`${file}: the build of ${crate} reads ${input}: list it as a product reader`);
      else if (!listed.tests.includes(crate)) problems.add(`${file}: ${crate} reads ${input}: list it as a reader`);
    }
  }
  for (const [entry, crates] of seen)
    for (const name of [...(entry.product ?? []), ...(entry.tests ?? [])])
      if (!crates.has(name))
        problems.add(`INPUT_READERS ${entry.inputs} lists ${name}, which reads none of it: remove it`);
  return [...problems];
}

// How a test finds a program: its own path, a program of the build, a variable that names one, a start by name.
const FINDS =
  /current_exe\(\)|bin_exe!|CARGO_BIN_EXE_|with_file_name\(|target_tmpdir!|"[A-Z_]+_BIN"|MIXDOGD?_[A-Z_]*MIXDOGD|Command::new/;
// The folder above the test's own, where a build leaves its programs.
const BESIDE = /current_exe\(\)[\s\S]{0,160}?(?:\.parent\(\)[\s\S]{0,60}?parent\b|\.ancestors\(\))/;

/**
 * What is wrong with TEST_PROGRAMS against the core's sources: a test that climbs to the build's programs, or that spells the
 * program of another package where it finds one, and is not listed; a listed one that no longer does; a listed package that
 * builds no program the source spells, or that has no integration test (cargo builds a package's programs for those).
 */
export function programProblems(tracked, read, listed = TEST_PROGRAMS) {
  const { names, dirOf, split, sources } = coreCrates(tracked, read);
  const programs = new Map();
  const integration = new Set();
  for (const [dir, name] of names) {
    const manifest = read(`${dir}/Cargo.toml`);
    if (/^\[\[test\]\]/m.test(manifest)) integration.add(name);
    const bins = [...manifest.matchAll(/^\[\[bin\]\]\s*name\s*=\s*"([^"]+)"/gm)].map((match) => match[1]);
    if (!bins.length && tracked.includes(`${dir}/src/main.rs`)) bins.push(name);
    for (const bin of bins) programs.set(bin, name);
  }
  const problems = [];
  const found = new Set();
  for (const file of sources) {
    const dir = dirOf(file);
    const { tests } = split(file, dir, read(file));
    if (!FINDS.test(tests)) continue;
    const code = codeMap(tests);
    const spelled = [...tests.matchAll(/"([\w.-]+)"/g)]
      .filter((match) => code[match.index])
      .map((match) => programs.get(match[1].replace(/\.exe$/, '')));
    const others = [...new Set(spelled.filter((name) => name && name !== names.get(dir)))];
    if (!others.length && !BESIDE.test(tests)) continue;
    found.add(file);
    const entry = listed[file];
    if (!entry) {
      const what = others.length ? `a program of ${others.join(', ')}` : 'a program beside the test';
      problems.push(`${file} looks for ${what}: list it in TEST_PROGRAMS with the packages that build it`);
      continue;
    }
    for (const name of entry.packages) {
      if (!others.includes(name)) problems.push(`TEST_PROGRAMS ${file}: it spells no program of ${name}`);
      if (!integration.has(name))
        problems.push(`TEST_PROGRAMS ${file}: ${name} has no [[test]], so no build of it holds its program`);
    }
  }
  for (const file of Object.keys(listed))
    if (!found.has(file)) problems.push(`TEST_PROGRAMS names ${file}, which looks for no program: remove it`);
  return problems;
}
