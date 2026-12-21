#!/usr/bin/env node
// Runs `cargo nextest run` and leaves the receipt of the invocation (scripts/ci/receipt.mjs) from nextest's own structured report:
// one record per terminal testcase of its JUnit file, identified by binary (package, target kind, target name) and the full libtest
// path. No output text and no listing is read. An ignored test is skip evidence only when nextest itself reported it skipped in this
// invocation's report (`junit.report-skipped = "ignored"` of the `ci` profile, native/core/.config/nextest.toml): in a default run that
// is exactly a selected test whose #[ignore] kept it from running. Under `--run-ignored only|all` a skipped element would be a test the
// mode deselected, not an ignore disposition, so a report that holds one fails the invocation.
//
//   MIXDOG_RECEIPT=<file> node scripts/ci/run-nextest.mjs --junit <junit.xml> [--list] [--parallel-partitions <N>] -- <scope args> [-- <run-only args>]
//
// `--list` (a standalone crate, which has no build-variant listing of its own) also records nextest's own listing of the run's scope in
// the receipt: which binaries it has and how many tests each holds, so a target that vanished, or one that never ran, is visible.
//
// `--parallel-partitions <N>` runs N concurrent nextest processes over the parallelizable subset (`slice:1/N..N/N`, total active test
// threads capped to the host's CPU count) alongside a single-process `groups` pass for `test-group` overrides (so group `max-threads`
// limits hold without waiting for all partitions to end; on the full 20-core Windows `ci` run with 4 partitions, `groups` starts
// when the first slice finishes instead of reserving 2 cores up front), then runs any `threads-required != 1` overrides in a final
// exclusive `serial` pass, merging every pass's JUnit report into `options.junit` and the one receipt.
//
// <scope args> (--manifest-path, --archive-file, --workspace-remap, --config-file, --profile, --features, -E ...) and <run-only args>
// (--partition, --no-tests, --run-ignored, --status-level ...) both go to the run. Retries are not allowed: a JUnit retry element is a
// failed record. Without MIXDOG_RECEIPT the run is plain nextest.
import { spawn, spawnSync } from 'node:child_process';
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { availableParallelism, tmpdir } from 'node:os';
import { basename, dirname, extname, join } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';

import { junitRecords, packagesByName, parseJunit, suiteNames } from './coverage/adapters.mjs';
import { parseToml } from './coverage/toml-lite.mjs';
import { beginReceipt, finishReceipt, receiptPath } from './receipt.mjs';

const ROOT = fileURLToPath(new URL('../../', import.meta.url));

export function splitArgs(argv) {
  const options = { junit: null, list: false, parallelPartitions: 1 };
  let at = 0;
  for (; at < argv.length && argv[at] !== '--'; at += 1) {
    if (argv[at] === '--junit') options.junit = argv[++at];
    else if (argv[at] === '--list') options.list = true;
    else if (argv[at] === '--parallel-partitions') {
      const value = Number.parseInt(argv[++at], 10);
      if (!Number.isInteger(value) || value < 1)
        throw new Error(`--parallel-partitions requires a positive integer (got ${argv[at]})`);
      options.parallelPartitions = value;
    } else throw new Error(`unknown option ${argv[at]}`);
  }
  const rest = argv.slice(at + 1);
  const second = rest.indexOf('--');
  return { options, scope: second < 0 ? rest : rest.slice(0, second), extra: second < 0 ? [] : rest.slice(second + 1) };
}

/** The invocation's `--run-ignored` mode: `default` (ignored tests are skipped), `only` or `all`. */
export function runIgnoredMode(args) {
  for (const [index, arg] of args.entries()) {
    if (arg === '--run-ignored') return args[index + 1];
    if (arg.startsWith('--run-ignored=')) return arg.slice('--run-ignored='.length);
  }
  return 'default';
}

/** The records of one invocation's JUnit report, and why the report cannot be evidence of it. */
export function invocationRecords(xml, byName, args) {
  const records = junitRecords(xml, byName);
  const mode = runIgnoredMode(args);
  const problems =
    mode === 'default'
      ? []
      : records
          .filter((record) => record.status === 'ignored')
          .map(
            (record) =>
              `${JSON.stringify(record.id)} is reported skipped under --run-ignored ${mode}: that is the mode's deselection, not an ignore disposition`
          );
  return { records, problems };
}

export const WINDOWS_CMD_PATH_LIMIT = 8191;

const normalizeWinDir = (dir) => {
  const slash = String(dir ?? '')
    .trim()
    .replaceAll('/', '\\');
  if (/^[A-Za-z]:\\*$/.test(slash)) return `${slash.slice(0, 2)}\\`;
  return slash.replace(/\\+$/, '');
};

const isUnderWinDir = (dirLower, rootLower) =>
  Boolean(rootLower) && (dirLower === rootLower || dirLower.startsWith(`${rootLower}\\`));

const optionValue = (args, flag) => {
  for (let i = 0; i < args.length; i += 1) {
    if (args[i] === flag) return args[i + 1] ?? null;
    if (args[i].startsWith(`${flag}=`)) return args[i].slice(flag.length + 1);
  }
  return null;
};

/**
 * Compacts Windows PATH before cargo-nextest prepends target/debug, target/debug/deps, and build-script out dirs:
 * cmd.exe fails to resolve any executable on PATH once PATH reaches 8192 characters.
 */
export function compactWindowsPath(
  rawPath,
  { cargoHome = '', rustupHome = '', isolatedFrom = '', exists = existsSync } = {}
) {
  const hostRoot = normalizeWinDir(isolatedFrom).toLowerCase();
  const keptUnderHost = [cargoHome, rustupHome].map((dir) => normalizeWinDir(dir).toLowerCase()).filter(Boolean);
  const seen = new Set();
  const kept = [];
  for (const raw of String(rawPath ?? '').split(';')) {
    const dir = normalizeWinDir(raw);
    if (!dir) continue;
    const lower = dir.toLowerCase();
    if (seen.has(lower)) continue;
    seen.add(lower);
    if (!exists(dir)) continue;
    if (hostRoot && isUnderWinDir(lower, hostRoot)) {
      const keep = keptUnderHost.some((root) => isUnderWinDir(lower, root)) || /\\python(?:\\|$)/.test(lower);
      if (!keep) continue;
    }
    kept.push(dir);
  }
  return kept.join(';');
}

export function applyWindowsPath(env, options = {}) {
  const pathKeys = Object.keys(env).filter((key) => key.toLowerCase() === 'path');
  const raw = pathKeys.map((key) => env[key]).find((value) => typeof value === 'string') ?? '';
  const isolatedFrom = options.isolatedFrom ?? env.MIXDOG_ISOLATED_FROM_USERPROFILE ?? '';
  delete env.MIXDOG_ISOLATED_FROM_USERPROFILE;
  if (!raw) return env;
  const compacted = compactWindowsPath(raw, {
    cargoHome: env.CARGO_HOME ?? '',
    rustupHome: env.RUSTUP_HOME ?? '',
    isolatedFrom,
    exists: options.exists,
  });
  for (const key of pathKeys) delete env[key];
  env.PATH = compacted;
  return env;
}

/** Directories cargo-nextest and the Rust toolchain add to a test process's Windows PATH. */
export function nextestWindowsPathAdditions(binariesMeta, { targetDirRemap = '', sysroot = '', hostTriple = '' } = {}) {
  const prepended = [];
  const meta = binariesMeta?.['rust-build-meta'];
  const base = targetDirRemap || meta?.['build-directory'] || meta?.['target-directory'] || '';
  if (base) {
    for (const rel of meta?.['linked-paths'] ?? []) {
      prepended.push(`${base}\\${String(rel).replaceAll('/', '\\')}`);
    }
    for (const rel of meta?.['base-output-directories'] ?? []) {
      const out = `${base}\\${String(rel).replaceAll('/', '\\')}`;
      prepended.push(out, `${out}\\deps`);
    }
  }
  if (sysroot && hostTriple) {
    prepended.push(`${normalizeWinDir(sysroot)}\\lib\\rustlib\\${hostTriple}\\lib`);
  }
  const appended = sysroot ? [`${normalizeWinDir(sysroot)}\\bin`] : [];
  return { prepended, appended };
}

export function checkWindowsTestPath(basePath, { prepended = [], appended = [] } = {}) {
  const base = String(basePath ?? '');
  const baseLower = new Set(
    base
      .split(';')
      .map((dir) => normalizeWinDir(dir).toLowerCase())
      .filter(Boolean)
  );
  const extraAppended = appended.filter((dir) => !baseLower.has(normalizeWinDir(dir).toLowerCase()));
  const effective = [...prepended, ...(base ? [base] : []), ...extraAppended].join(';');
  const length = effective.length;
  const addedEntries = prepended.length + extraAppended.length;
  const addedLength = Math.max(0, length - base.length);
  if (length > WINDOWS_CMD_PATH_LIMIT) {
    return {
      ok: false,
      length,
      limit: WINDOWS_CMD_PATH_LIMIT,
      baseLength: base.length,
      addedLength,
      addedEntries,
      message: `Windows test PATH length ${length} exceeds cmd.exe's ${WINDOWS_CMD_PATH_LIMIT}-character limit (base=${base.length}, nextest=${addedLength} across ${addedEntries} entries); cmd.exe will fail to resolve external commands`,
    };
  }
  return { ok: true, length, limit: WINDOWS_CMD_PATH_LIMIT, baseLength: base.length, addedLength, addedEntries };
}

function rustcToolchainInfo(env) {
  const sysrootRun = spawnSync('rustc', ['--print', 'sysroot'], { env, encoding: 'utf8' });
  const versionRun = spawnSync('rustc', ['-vV'], { env, encoding: 'utf8' });
  const sysroot = sysrootRun.status === 0 ? sysrootRun.stdout.trim() : '';
  const hostMatch = versionRun.status === 0 ? /^host:\s*(\S+)/m.exec(versionRun.stdout) : null;
  return { sysroot, hostTriple: hostMatch ? hostMatch[1] : '' };
}

export function verifyWindowsTestPath(env, scope, toolchain) {
  const metaPath = optionValue(scope, '--binaries-metadata');
  const binariesMeta = metaPath && existsSync(metaPath) ? JSON.parse(readFileSync(metaPath, 'utf8')) : null;
  const targetDirRemap = optionValue(scope, '--target-dir-remap') ?? '';
  const additions = nextestWindowsPathAdditions(binariesMeta, {
    targetDirRemap,
    ...toolchain,
  });
  return checkWindowsTestPath(env.PATH ?? '', additions);
}

const normalizeFilter = (filter) =>
  String(filter ?? '')
    .replace(/\r?\n\s*/g, ' ')
    .trim();

function profileOf(args) {
  return optionValue(args, '--profile') ?? optionValue(args, '-P') ?? 'default';
}

function stripOption(args, flags) {
  const out = [];
  const values = [];
  for (let i = 0; i < args.length; i += 1) {
    const arg = args[i];
    const eq = flags.find((flag) => arg.startsWith(`${flag}=`));
    if (eq) {
      values.push(arg.slice(eq.length + 1));
      continue;
    }
    if (flags.includes(arg)) {
      if (i + 1 < args.length) values.push(args[++i]);
      continue;
    }
    out.push(arg);
  }
  return { args: out, values };
}

const unionFilters = (items) => {
  if (items.length === 0) return null;
  if (items.some((ov) => ov.filter === null)) return 'all()';
  return items.map((ov) => `(${ov.filter})`).join(' | ');
};

// Terms narrowing a filter: an absent (null) filter, or `all()` where it is the one a test must match, adds none.
const within = (filter) => (filter === null || filter === 'all()' ? [] : [`(${filter})`]);
const outside = (filter) => (filter === null ? [] : [`not (${filter})`]);
const conjoin = (base, terms) => (terms.length ? [`(${base})`, ...terms].join(' & ') : base);

/**
 * Extracts overrides from nextest.toml that assume single-process coordination:
 * - `groupFilter`: `test-group` overrides (without `threads-required != 1`), which only require one nextest process so the
 *   group's `max-threads` cap holds, and can overlap with the parallel partitions.
 * - `exclusiveFilter`: `threads-required != 1` overrides (e.g. `num-test-threads`), which require exclusive host execution
 *   in a final serial pass after the parallel wave finishes.
 */
export function extractProcessScopedOverrides(tomlText, profile = 'default') {
  const cfg = parseToml(tomlText);
  const profiles = cfg.profile ?? {};
  const names = profile && profile !== 'default' ? ['default', profile] : ['default'];

  const overrides = [];
  for (const name of names) {
    for (const ov of profiles[name]?.overrides ?? []) {
      const testGroup = typeof ov['test-group'] === 'string' && ov['test-group'] ? ov['test-group'] : null;
      const threadsRequired =
        ov['threads-required'] !== undefined && ov['threads-required'] !== 1 ? ov['threads-required'] : null;
      if (!testGroup && threadsRequired === null) continue;
      const filter = typeof ov.filter === 'string' && ov.filter.trim() ? normalizeFilter(ov.filter) : null;
      overrides.push({ profile: name, filter, testGroup, threadsRequired });
    }
  }
  const exclusiveOverrides = overrides.filter((ov) => ov.threadsRequired !== null);
  const groupOverrides = overrides.filter((ov) => ov.testGroup !== null && ov.threadsRequired === null);
  return {
    overrides,
    filter: unionFilters(overrides),
    groupFilter: unionFilters(groupOverrides),
    exclusiveFilter: unionFilters(exclusiveOverrides),
  };
}

/** Rewrites `[profile.<profile>.junit] path` so concurrent nextest processes write distinct JUnit files. */
export function rewriteConfigJunitPath(tomlText, profile, junitPath) {
  const escapedProfile = profile.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
  const headerRe = new RegExp(`^([ \\t]*\\[profile\\.${escapedProfile}\\.junit\\][ \\t]*(?:#[^\\r\\n]*)?\\r?\\n)`, 'm');
  const match = headerRe.exec(tomlText);
  if (!match) throw new Error(`nextest config is missing [profile.${profile}.junit]`);
  const sectionStart = match.index + match[0].length;
  const rest = tomlText.slice(sectionStart);
  const nextTable = /^[ \t]*\[/m.exec(rest);
  const sectionEnd = nextTable ? sectionStart + nextTable.index : tomlText.length;
  const section = tomlText.slice(sectionStart, sectionEnd);
  const pathRe = /^([ \t]*path[ \t]*=[ \t]*)(?:"(?:\\.|[^"\\])*"|'[^']*')([ \t]*(?:#[^\r\n]*)?)$/m;
  if (!pathRe.test(section)) throw new Error(`[profile.${profile}.junit] is missing a path setting`);
  const updatedSection = section.replace(pathRe, `$1${JSON.stringify(junitPath)}$2`);
  const updated = `${tomlText.slice(0, sectionStart)}${updatedSection}${tomlText.slice(sectionEnd)}`;
  const parsed = parseToml(updated);
  if (parsed.profile?.[profile]?.junit?.path !== junitPath) {
    throw new Error(`failed to rewrite [profile.${profile}.junit].path to ${junitPath}`);
  }
  return updated;
}

/** Budgets per-partition `--test-threads` so total threads across all concurrent processes never exceed machine cores. */
export function planPartitionThreads(requestedPartitions, totalCores) {
  const cores = Math.max(1, Number.isInteger(totalCores) ? totalCores : 1);
  const count = Math.max(1, Math.min(requestedPartitions, cores));
  const base = Math.floor(cores / count);
  const remainder = cores % count;
  return Array.from({ length: count }, (_, index) => base + (index < remainder ? 1 : 0));
}

function xmlAttrMap(tag) {
  const out = {};
  for (const match of tag.matchAll(/([\w:-]+)\s*=\s*(?:"([^"]*)"|'([^']*)')/g)) out[match[1]] = match[2] ?? match[3];
  return out;
}

function setXmlAttr(openTag, name, value) {
  const re = new RegExp(`(\\b${name}\\s*=\\s*)(?:"[^"]*"|'[^']*')`);
  if (re.test(openTag)) return openTag.replace(re, `$1"${value}"`);
  return openTag.replace(/(\/?>)$/, ` ${name}="${value}"$1`);
}

function skipIgnoredXml(xml, index) {
  if (xml.startsWith('<![CDATA[', index)) {
    const end = xml.indexOf(']]>', index + 9);
    if (end < 0) throw new Error('unterminated CDATA section in JUnit XML');
    return end + 3;
  }
  if (xml.startsWith('<!--', index)) {
    const end = xml.indexOf('-->', index + 4);
    if (end < 0) throw new Error('unterminated comment in JUnit XML');
    return end + 3;
  }
  return -1;
}

function findTagEnd(xml, start, limit) {
  let quote = '';
  for (let i = start; i < limit; i += 1) {
    const ch = xml[i];
    if (quote) {
      if (ch === quote) quote = '';
    } else if (ch === '"' || ch === "'") {
      quote = ch;
    } else if (ch === '>') {
      return i;
    }
  }
  throw new Error('unterminated XML tag in JUnit XML');
}

/** The closing tag of an element whose body starts at `from`: where it starts and the index after it, or null. */
function findCloseTag(xml, closePrefix, from, end) {
  let j = from;
  while (j < end) {
    const nextLt = xml.indexOf('<', j);
    if (nextLt < 0 || nextLt >= end) return null;
    const innerSkip = skipIgnoredXml(xml, nextLt);
    if (innerSkip >= 0) {
      j = innerSkip;
      continue;
    }
    if (xml.startsWith(closePrefix, nextLt)) {
      const cEnd = findTagEnd(xml, nextLt + closePrefix.length, end);
      if (xml.slice(nextLt + closePrefix.length, cEnd).trim() === '') return { start: nextLt, end: cEnd + 1 };
    }
    j = nextLt + 1;
  }
  return null;
}

function extractXmlElements(xml, tagName, start, end) {
  const out = [];
  const openPrefix = `<${tagName}`;
  const closePrefix = `</${tagName}`;
  let i = start;
  while (i < end) {
    const lt = xml.indexOf('<', i);
    if (lt < 0 || lt >= end) break;
    const skipped = skipIgnoredXml(xml, lt);
    if (skipped >= 0) {
      i = skipped;
      continue;
    }
    if (!xml.startsWith(openPrefix, lt) || !' \t\r\n>/'.includes(xml[lt + openPrefix.length])) {
      i = lt + 1;
      continue;
    }
    const gt = findTagEnd(xml, lt + openPrefix.length, end);
    const openTag = xml.slice(lt, gt + 1);
    if (xml[gt - 1] === '/') {
      out.push({ raw: openTag, openTag, bodyStart: gt + 1, bodyEnd: gt + 1 });
      i = gt + 1;
      continue;
    }
    const close = findCloseTag(xml, closePrefix, gt + 1, end);
    if (!close) throw new Error(`unterminated <${tagName}> in JUnit XML`);
    out.push({ raw: xml.slice(lt, close.end), openTag, bodyStart: gt + 1, bodyEnd: close.start });
    i = close.end;
  }
  return out;
}

/**
 * Merges nextest JUnit XML reports into one document, preserving every kept `<testcase>` payload verbatim.
 * Nextest emits `<skipped>` for every `#[ignore]` test in every pass (`report-skipped = "ignored"` evaluates ignore mismatch
 * before `-E` and `--partition`): ignored-only duplicates collapse to one `<testcase>`, and an ignored record whose `(binaryId, name)`
 * actually ran in another pass resolves to the executed `<testcase>`. Executed records are never dropped here.
 */
export function mergeJunitReports(xmlStrings) {
  let totalTime = 0;
  const parsedReports = [];
  const executedKeys = new Set();

  for (const xml of xmlStrings) {
    const openMatch = /<testsuites\b([^>]*?)(\/?)>/.exec(xml);
    if (!openMatch) throw new Error('JUnit XML is missing a <testsuites> root element');
    const attrs = xmlAttrMap(openMatch[1]);
    totalTime += Number.parseFloat(attrs.time ?? '0') || 0;
    if (openMatch[2] === '/') continue;
    const bodyStart = openMatch.index + openMatch[0].length;
    const bodyEnd = xml.lastIndexOf('</testsuites>');
    if (bodyEnd < bodyStart) throw new Error('JUnit XML is missing closing </testsuites>');

    const suites = extractXmlElements(xml, 'testsuite', bodyStart, bodyEnd).map((suite) => {
      const elements = extractXmlElements(xml, 'testcase', suite.bodyStart, suite.bodyEnd);
      const parsedCases = parseJunit(suite.raw);
      if (parsedCases.length !== elements.length) {
        throw new Error(`JUnit testsuite parsed ${parsedCases.length} testcases but scanned ${elements.length}`);
      }
      const cases = elements.map((el, index) => {
        const parsed = parsedCases[index];
        const key = `${parsed.binaryId}\0${parsed.name}`;
        if (parsed.status !== 'ignored') executedKeys.add(key);
        return { raw: el.raw, parsed, key };
      });
      return { openTag: suite.openTag, cases };
    });
    parsedReports.push(suites);
  }

  const emittedIgnored = new Set();
  const renderedSuites = [];
  let totalTests = 0;
  let totalFailures = 0;

  for (const suites of parsedReports) {
    for (const suite of suites) {
      const kept = [];
      for (const tc of suite.cases) {
        if (tc.parsed.status === 'ignored') {
          if (executedKeys.has(tc.key) || emittedIgnored.has(tc.key)) continue;
          emittedIgnored.add(tc.key);
        }
        kept.push(tc);
      }
      if (kept.length === 0) continue;
      const suiteTests = kept.length;
      const suiteDisabled = kept.filter((tc) => tc.parsed.status === 'ignored').length;
      const suiteFailures = kept.filter((tc) => tc.parsed.status === 'fail' || tc.parsed.status === 'retried').length;
      totalTests += suiteTests;
      totalFailures += suiteFailures;

      let openTag = setXmlAttr(suite.openTag, 'tests', suiteTests);
      openTag = setXmlAttr(openTag, 'failures', suiteFailures);
      if (/\berrors\s*=/.test(openTag)) openTag = setXmlAttr(openTag, 'errors', 0);
      if (/\bdisabled\s*=/.test(openTag) || suiteDisabled > 0) openTag = setXmlAttr(openTag, 'disabled', suiteDisabled);
      renderedSuites.push(`${openTag}\n${kept.map((tc) => tc.raw).join('\n')}\n</testsuite>`);
    }
  }

  const header = `<?xml version="1.0" encoding="UTF-8"?>\n<testsuites name="nextest-run" tests="${totalTests}" failures="${totalFailures}" errors="0" time="${totalTime.toFixed(3)}">`;
  return renderedSuites.length
    ? `${header}\n${renderedSuites.join('\n')}\n</testsuites>\n`
    : `${header}\n</testsuites>\n`;
}

// The full-gate core-tests runners (release-gate.yml): Windows on the 20-core PC, macOS on the 10-core M4. Few wide slices: a
// slice's threads take its next test as each one ends, where ten narrow ones left part 6/10 alone 14-20 s at the end. Every
// slice holds as many tests, so the count divides the cores: with four on the M4's ten, the two slices of two threads ended
// 26-55 s after the two of three (seven runs, 50777904636 to 50875836956).
const DEFERRED_GROUP_RUNNERS = {
  win32: { totalCores: 20, parallelPartitions: 4 },
  darwin: { totalCores: 10, parallelPartitions: 2 },
};

export function buildParallelPlan({
  scope,
  extra,
  junitPath,
  configText,
  parallelPartitions,
  totalCores,
  platform = process.platform,
}) {
  if (optionValue(scope, '--partition') !== null || optionValue(extra, '--partition') !== null) {
    throw new Error('--parallel-partitions cannot be combined with an explicit --partition');
  }
  const profile = profileOf(scope);
  const { args: scopeNoFilter, values: filterValues } = stripOption(scope, ['-E', '--filterset']);
  const { args: extraNoNoTests, values: noTestsValues } = stripOption(extra, ['--no-tests']);

  const noTestsMode = noTestsValues.at(-1) ?? 'auto';
  const cleanFilters = filterValues.map((expr) => normalizeFilter(expr)).filter(Boolean);
  if (cleanFilters.length > 1) throw new Error('--parallel-partitions supports at most one -E/--filterset');
  const baseFilter = cleanFilters[0] ?? 'all()';

  const {
    overrides,
    filter: scopedFilter,
    groupFilter,
    exclusiveFilter,
  } = extractProcessScopedOverrides(configText, profile);
  const parallelFilter = scopedFilter === 'all()' ? null : conjoin(baseFilter, outside(scopedFilter));
  const groupRunFilter =
    groupFilter === null || exclusiveFilter === 'all()'
      ? null
      : conjoin(baseFilter, [...within(groupFilter), ...outside(exclusiveFilter)]);
  const serialRunFilter = exclusiveFilter === null ? null : conjoin(baseFilter, within(exclusiveFilter));

  const ext = extname(junitPath) || '.xml';
  const stem = basename(junitPath, ext);
  const junitDir = dirname(junitPath);
  const passOf = (suffix, runFilter, fields) => {
    const filename = `${stem}.${suffix}${ext}`;
    return {
      ...fields,
      junitPath: join(junitDir, filename),
      configText: rewriteConfigJunitPath(configText, profile, filename),
      scope: [...scopeNoFilter, '-E', runFilter],
    };
  };

  // On the Windows runner the 17 grouped tests took 15–20s, leaving two cores idle for over 9 minutes; on the M4 (10 cores)
  // the reserved two idled for 355 s.
  const groupConcurrent = groupRunFilter !== null && parallelFilter !== null && totalCores > 1;
  const groupThreads = groupConcurrent ? Math.min(2, Math.max(1, totalCores - parallelPartitions)) : totalCores;
  const deferredShape = DEFERRED_GROUP_RUNNERS[platform];
  const deferGroup =
    groupConcurrent &&
    deferredShape !== undefined &&
    profile === 'ci' &&
    baseFilter === 'all()' &&
    runIgnoredMode([...scope, ...extra]) === 'default' &&
    totalCores === deferredShape.totalCores &&
    parallelPartitions === deferredShape.parallelPartitions;
  const reserved = groupConcurrent && !deferGroup ? groupThreads : 0;
  const shares = planPartitionThreads(parallelPartitions, totalCores - reserved);
  const parallelPasses =
    parallelFilter === null
      ? []
      : shares.map((testThreads, index) => {
          const partNum = index + 1;
          return passOf(`part-${partNum}`, parallelFilter, {
            label: `part ${partNum}/${shares.length}`,
            partition: `slice:${partNum}/${shares.length}`,
            testThreads,
            extra: [
              ...extraNoNoTests,
              '--no-tests=pass',
              '--partition',
              `slice:${partNum}/${shares.length}`,
              '--test-threads',
              String(testThreads),
            ],
          });
        });

  const groupPass =
    groupRunFilter === null
      ? null
      : passOf('groups', groupRunFilter, {
          label: 'groups',
          partition: null,
          testThreads: groupThreads,
          concurrent: groupConcurrent,
          deferred: deferGroup,
          extra: [...extraNoNoTests, '--no-tests=pass', '--test-threads', String(groupThreads)],
        });

  const serialPass =
    serialRunFilter === null
      ? null
      : passOf('serial', serialRunFilter, {
          label: 'serial',
          partition: null,
          testThreads: totalCores,
          extra: [...extraNoNoTests, '--no-tests=pass'],
        });

  return { profile, noTestsMode, overrides, parallelPasses, groupPass, serialPass };
}

function pipePrefixed(stream, prefix, writer) {
  if (!stream) return;
  let pending = '';
  stream.on('data', (chunk) => {
    pending += chunk.toString('utf8');
    let nl = pending.indexOf('\n');
    while (nl >= 0) {
      writer(`${prefix}${pending.slice(0, nl + 1)}`);
      pending = pending.slice(nl + 1);
      nl = pending.indexOf('\n');
    }
  });
  stream.on('end', () => {
    if (pending.length > 0) {
      writer(`${prefix}${pending}\n`);
      pending = '';
    }
  });
}

function spawnNextestPass(pass, { env, command = 'cargo', spawnImpl = spawn, stdoutWrite, stderrWrite }) {
  return new Promise((resolve) => {
    const child = spawnImpl(command, ['nextest', 'run', ...pass.scope, ...pass.extra], {
      env,
      stdio: ['ignore', 'pipe', 'pipe'],
    });
    const prefix = `[${pass.label}] `;
    pipePrefixed(child.stdout, prefix, stdoutWrite);
    pipePrefixed(child.stderr, prefix, stderrWrite);
    let settled = false;
    child.on('error', (error) => {
      if (settled) return;
      settled = true;
      stderrWrite(`${prefix}failed to spawn ${command}: ${error.message}\n`);
      resolve({ pass, status: 1 });
    });
    child.on('close', (code, signal) => {
      if (settled) return;
      settled = true;
      if (signal) stderrWrite(`${prefix}terminated by signal ${signal}\n`);
      resolve({ pass, status: code ?? 1 });
    });
  });
}

/**
 * The status the passes' reports give the run (the first failed pass's, or 1 when a case ran in two passes or a pass that
 * succeeded left no report), the reports, and how many cases they executed; prints each pass's tally and every failed case.
 */
function judgePassReports(results, { stdoutWrite, stderrWrite }) {
  let status = 0;
  const xmlStrings = [];
  const executedByCase = new Map();
  const failedCases = [];
  let totalExecuted = 0;

  for (const result of results) {
    if (result.status !== 0 && status === 0) status = result.status;
    if (existsSync(result.pass.junitPath)) {
      const xml = readFileSync(result.pass.junitPath, 'utf8');
      xmlStrings.push(xml);
      const parsed = parseJunit(xml);
      let executedCount = 0;
      let failedCount = 0;
      for (const tc of parsed) {
        if (tc.status === 'ignored') continue;
        executedCount += 1;
        totalExecuted += 1;
        const key = `${tc.binaryId}\0${tc.name}`;
        const prev = executedByCase.get(key);
        if (prev) {
          stderrWrite(
            `duplicate executed testcase ${tc.binaryId} ${tc.name} reported by both ${prev} and ${result.pass.label}\n`
          );
          status = 1;
        } else {
          executedByCase.set(key, result.pass.label);
        }
        if (tc.status === 'fail' || tc.status === 'retried') {
          failedCount += 1;
          failedCases.push({ label: result.pass.label, binaryId: tc.binaryId, name: tc.name });
        }
      }
      stdoutWrite(
        `[nextest] ${result.pass.label}: exit=${result.status} executed=${executedCount} failures=${failedCount}\n`
      );
    } else if (result.status === 0) {
      stderrWrite(`nextest (${result.pass.label}) left no JUnit report at ${result.pass.junitPath}\n`);
      status = 1;
    } else {
      stdoutWrite(`[nextest] ${result.pass.label}: exit=${result.status} (no JUnit report)\n`);
    }
  }
  for (const failed of failedCases) {
    stderrWrite(`[nextest] FAILED (${failed.label}): ${failed.binaryId} ${failed.name}\n`);
  }
  return { status, xmlStrings, totalExecuted };
}

export async function runParallelPlan({
  scope,
  extra,
  junitPath,
  configText,
  parallelPartitions,
  totalCores,
  env,
  platform = process.platform,
  toolchain = null,
  checkPath = platform === 'win32',
  command = 'cargo',
  spawnImpl = spawn,
  stdoutWrite = (text) => process.stdout.write(text),
  stderrWrite = (text) => process.stderr.write(text),
}) {
  const plan = buildParallelPlan({ scope, extra, junitPath, configText, parallelPartitions, totalCores, platform });
  if (checkPath) {
    const pathCheck = verifyWindowsTestPath(env, scope, toolchain ?? rustcToolchainInfo(env));
    if (!pathCheck.ok) {
      stderrWrite(`${pathCheck.message}\n`);
      return { status: 1, error: pathCheck.message, plan, results: [], mergedXml: null };
    }
  }

  const tempDir = mkdtempSync(join(tmpdir(), 'mixdog-nextest-'));
  // Each wave's passes share the cores (buildParallelPlan); a deferred `groups` pass starts once a slice that funds it finishes.
  const waves = [
    [...plan.parallelPasses, ...(plan.groupPass?.concurrent ? [plan.groupPass] : [])],
    plan.groupPass && !plan.groupPass.concurrent ? [plan.groupPass] : [],
    plan.serialPass ? [plan.serialPass] : [],
  ].filter((wave) => wave.length);
  let configIndex = 0;
  const preparedWaves = waves.map((wave) =>
    wave.map((pass) => {
      const cfgPath = join(tempDir, `nextest-${configIndex++}.toml`);
      writeFileSync(cfgPath, pass.configText, 'utf8');
      const { args: scopeNoCfg } = stripOption(pass.scope, ['--config-file']);
      return { ...pass, scope: [...scopeNoCfg, '--config-file', cfgPath] };
    })
  );

  try {
    for (const pass of preparedWaves.flat()) {
      if (existsSync(pass.junitPath)) rmSync(pass.junitPath);
    }

    const runPass = (pass) => spawnNextestPass(pass, { env, command, spawnImpl, stdoutWrite, stderrWrite });
    const results = [];
    for (const wave of preparedWaves) {
      const running = [];
      for (const pass of wave) {
        if (pass.deferred) await Promise.race(running);
        running.push(runPass(pass));
      }
      results.push(...(await Promise.all(running)));
    }

    let { status, xmlStrings, totalExecuted } = judgePassReports(results, { stdoutWrite, stderrWrite });

    let mergedXml = null;
    if (xmlStrings.length > 0) {
      mergedXml = mergeJunitReports(xmlStrings);
      mkdirSync(dirname(junitPath), { recursive: true });
      writeFileSync(junitPath, mergedXml, 'utf8');
    }

    const mode = runIgnoredMode([...scope, ...extra]);
    const ranCount = mode === 'default' ? totalExecuted : mergedXml ? parseJunit(mergedXml).length : 0;
    if (status === 0 && (plan.noTestsMode === 'fail' || plan.noTestsMode === 'auto') && ranCount === 0) {
      stderrWrite('error: no tests to run across parallel partitions\n');
      status = 4;
    }

    return { status, plan, results, mergedXml };
  } finally {
    for (const pass of preparedWaves.flat()) {
      if (existsSync(pass.junitPath)) rmSync(pass.junitPath, { force: true });
    }
    rmSync(tempDir, { recursive: true, force: true });
  }
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  const { options, scope, extra } = splitArgs(process.argv.slice(2));
  if (!options.junit || scope.length === 0) {
    console.error(
      'usage: run-nextest.mjs --junit <junit.xml> [--list] [--parallel-partitions <N>] -- <scope args> [-- <run-only args>]'
    );
    process.exit(2);
  }
  // Before anything can fail: the CI uploads this file whatever the run's end, and the folder outlives the run.
  rmSync(options.junit, { force: true });
  const env = { ...process.env };
  // The tests' physical flushes are skipped, as in the local merge check (mixdog-fsio elide.rs), and those of the git they
  // run: no test observes a power loss, and a test of the flush itself keeps its own.
  env.MIXDOG_TEST_ELIDE_SYNCS ??= '1';
  env.GIT_TEST_FSYNC ??= '0';
  const receipt = receiptPath(env);
  delete env.MIXDOG_RECEIPT;
  delete env.MIXDOG_CHILD_RECEIPTS;
  if (receipt) beginReceipt(receipt, 'nextest');

  if (process.platform === 'win32') {
    applyWindowsPath(env);
    const pathCheck = verifyWindowsTestPath(env, scope, rustcToolchainInfo(env));
    if (!pathCheck.ok) {
      console.error(pathCheck.message);
      if (receipt) finishReceipt(receipt, 1, { records: [], error: pathCheck.message });
      process.exit(1);
    }
  } else {
    delete env.MIXDOG_ISOLATED_FROM_USERPROFILE;
  }

  const read = (path) => readFileSync(join(ROOT, path), 'utf8');
  const tracked = receipt
    ? spawnSync('git', ['ls-files', '-z'], { cwd: ROOT, encoding: 'utf8', maxBuffer: 1 << 28 })
        .stdout.split('\0')
        .filter(Boolean)
    : [];
  const byName = receipt ? packagesByName(tracked, read).byName : null;
  let listing;
  if (receipt && options.list) {
    const listed = spawnSync('cargo', ['nextest', 'list', ...scope, '--message-format', 'json'], {
      env,
      encoding: 'utf8',
      maxBuffer: 1 << 28,
      stdio: ['ignore', 'pipe', 'inherit'],
    });
    if (listed.status !== 0) console.error('cargo nextest list failed: the receipt cannot say which targets exist');
    else listing = suiteNames(JSON.parse(listed.stdout));
  }

  let status;
  if (options.parallelPartitions > 1) {
    const configPath = optionValue(scope, '--config-file');
    if (!configPath || !existsSync(configPath)) {
      console.error('--parallel-partitions requires an existing --config-file');
      status = 2;
    } else {
      const outcome = await runParallelPlan({
        scope,
        extra,
        junitPath: options.junit,
        configText: readFileSync(configPath, 'utf8'),
        parallelPartitions: options.parallelPartitions,
        totalCores: Math.max(1, availableParallelism()),
        env,
        platform: process.platform,
        checkPath: false,
      });
      status = outcome.status;
    }
  } else {
    const run = spawnSync('cargo', ['nextest', 'run', ...scope, ...extra], { env, stdio: 'inherit' });
    status = run.status ?? 1;
  }

  if (receipt && options.list && listing === undefined) status = 1;
  if (receipt) {
    let records = [];
    if (existsSync(options.junit)) {
      const invocation = invocationRecords(readFileSync(options.junit, 'utf8'), byName, [...scope, ...extra]);
      records = invocation.records;
      for (const problem of invocation.problems) console.error(problem);
      if (invocation.problems.length) status = 1;
    } else if (status === 0) {
      console.error(`nextest left no JUnit report at ${options.junit}`);
      status = 1;
    }
    finishReceipt(receipt, status, { records, listing });
  }
  process.exit(status);
}
