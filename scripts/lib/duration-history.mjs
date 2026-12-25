// Says when a test file, a test suite or a crate's compile has become clearly slower than its own recent normal.
// Tests: run-node-tests.mjs appends one line per run (gate:local: one per shard, under one run id) to HISTORY_FILE of the
// invoking package. Builds: the build gate's own compile log already is the history (scripts/build-slowdown.mjs).
// A busy machine is told apart twice: CPU time is judged before elapsed time, and a file's times are divided by how much
// slower the run's middle file was. Nothing here ever fails a run.
import { appendFile, mkdir, readdir, readFile, rm, stat } from 'node:fs/promises';
import { dirname, join } from 'node:path';

// The one place to change what counts as slower. `ratio`: times its normal; `floor`: and at least this much more.
export const LIMITS = {
  // A file: over the limit in this run and in its run before.
  file: { cpu: { ratio: 1.6, floor: 1_500 }, elapsed: { ratio: 2, floor: 3_000 }, confirm: 2, minRuns: 5, window: 20 },
  // Files a run needs before its middle file says how busy the machine was.
  peers: 8,
  // CPU time of a whole lane, added files included.
  suite: { ratio: 1.3, floor: 30_000, confirm: 2, minRuns: 5, window: 20 },
  // CPU seconds of a crate's compiles: the upper quartile of the latest against that of those before, because one compile
  // costs from a fifth to the whole of the crate depending on what was edited.
  crate: { ratio: 1.6, floor: 15, recent: 20, minRuns: 60, window: 200 },
  named: 3,
  historyBytes: 6_000_000,
};

const HISTORY_FILE = join('node_modules', '.cache', 'mixdog-test-history.jsonl');
const HISTORY_PARTS = 3;
// Set by gate:local: its shards record under this run, and the gate reports once for all of them.
export const RUN_ENV = 'MIXDOG_TEST_RUN_ID';

const quantile = (values, share) => [...values].sort((a, b) => a - b)[Math.floor(values.length * share)];
const median = (values) => quantile(values, 0.5);
const over = (now, normal, { ratio, floor }) => now >= normal * ratio && now - normal >= floor;

// The history is a few numbered parts, the first without a number. Runs that record at once only ever append, and a full
// part is followed by a new one: nothing is rewritten, so no line is lost and nothing is left behind.
const partFile = (dir, part) => join(dir, part === 0 ? HISTORY_FILE : HISTORY_FILE.replace(/jsonl$/, `${part}.jsonl`));
const PART_NAME = /^mixdog-test-history(?:\.(\d+))?\.jsonl$/;

async function historyParts(dir) {
  const names = await readdir(dirname(join(dir, HISTORY_FILE))).catch(() => []);
  return names
    .map((name) => PART_NAME.exec(name))
    .filter(Boolean)
    .map((match) => Number(match[1] ?? 0))
    .sort((a, b) => a - b);
}

// `files`: { file: [elapsed ms, CPU ms or null] }. A package (`dir`) without node_modules keeps none.
export async function recordRun(record, dir = '.') {
  if (!record.suite && Object.keys(record.files).length === 0) return;
  if (!(await stat(join(dir, 'node_modules')).catch(() => null))) return;
  await mkdir(dirname(join(dir, HISTORY_FILE)), { recursive: true });
  const parts = await historyParts(dir);
  let latest = parts.at(-1) ?? 0;
  const size = (await stat(partFile(dir, latest)).catch(() => null))?.size ?? 0;
  if (size > LIMITS.historyBytes / HISTORY_PARTS) latest += 1;
  await appendFile(partFile(dir, latest), `${JSON.stringify(record)}\n`);
  for (const part of parts) {
    // One another process still holds open goes with a later run.
    if (part <= latest - HISTORY_PARTS) await rm(partFile(dir, part), { force: true }).catch(() => {});
  }
}

// The recorded runs, oldest first, with the lines of one run id merged and the run `id` last.
export async function readRuns(id, dir = '.') {
  const runs = new Map();
  const parts = await historyParts(dir);
  const texts = await Promise.all(parts.map((part) => readFile(partFile(dir, part), 'utf8').catch(() => '')));
  for (const line of texts.join('\n').split('\n')) {
    let entry;
    try {
      entry = JSON.parse(line);
    } catch {
      continue;
    }
    if (!entry?.run || !entry.files) continue;
    const run = runs.get(entry.run) ?? { files: {} };
    if (entry.suite) run.suite = entry.suite;
    Object.assign(run.files, entry.files);
    runs.set(entry.run, run);
  }
  const current = runs.get(id);
  runs.delete(id);
  return current ? [...runs.values(), current] : [];
}

// Each file's value of one measure (0 elapsed, 1 CPU) in each run, divided by how much slower that run's middle file was.
// With too few files to tell, CPU time stands as measured and elapsed time is left out.
function adjusted(runs, measure) {
  const raw = new Map();
  for (const { files } of runs.slice(0, -1)) {
    for (const [file, times] of Object.entries(files)) {
      if (times[measure] > 0) raw.set(file, [...(raw.get(file) ?? []), times[measure]]);
    }
  }
  const normal = new Map([...raw].map(([file, values]) => [file, median(values)]));
  const series = new Map();
  let latestLoad = null;
  for (const { files } of runs) {
    const known = Object.entries(files).filter(([file, times]) => times[measure] > 0 && normal.has(file));
    latestLoad =
      known.length >= LIMITS.peers ? median(known.map(([file, times]) => times[measure] / normal.get(file))) : null;
    if (latestLoad === null && measure === 0) continue;
    for (const [file, times] of known) {
      series.set(file, [...(series.get(file) ?? []), times[measure] / (latestLoad ?? 1)]);
    }
  }
  return { series, latestLoad };
}

// The latest `confirm` values are all over the limit of the values before them: { now, normal }, else null.
function grown(values, limit, { confirm, minRuns, window }) {
  const before = values.slice(0, -confirm).slice(-window);
  if (before.length < minRuns) return null;
  const normal = median(before);
  return values.slice(-confirm).every((value) => over(value, normal, limit)) ? { now: values.at(-1), normal } : null;
}

export function slowerFiles(runs) {
  if (runs.length === 0) return [];
  const { file: limits } = LIMITS;
  const elapsed = adjusted(runs, 0);
  const cpu = adjusted(runs, 1);
  return Object.entries(runs.at(-1).files)
    .flatMap(([name, times]) => {
      const byCpu = times[1] > 0 && grown(cpu.series.get(name) ?? [], limits.cpu, limits);
      if (byCpu) return [{ name, unit: 's CPU', ...byCpu }];
      // Without this run's own value the series ends with an earlier run's.
      const judged = elapsed.latestLoad !== null && times[0] > 0;
      const byElapsed = judged && grown(elapsed.series.get(name) ?? [], limits.elapsed, limits);
      return byElapsed ? [{ name, unit: 's', ...byElapsed }] : [];
    })
    .sort((a, b) => b.now - b.normal - (a.now - a.normal));
}

export function slowerSuite(runs) {
  const current = runs.at(-1);
  if (!current?.suite) return null;
  const same = runs.filter((run) => run.suite === current.suite);
  const total = ({ files }) => Object.values(files).reduce((sum, [, cpu]) => sum + (cpu ?? 0), 0);
  const found = grown(same.map(total), LIMITS.suite, LIMITS.suite);
  if (!found) return null;
  const before = same.slice(0, -LIMITS.suite.confirm);
  const grew = Object.entries(current.files)
    .map(([name, [, cpu]]) => {
      const earlier = before.map((run) => run.files[name]?.[1]).filter((value) => value > 0);
      return { name, more: (cpu ?? 0) - (earlier.length ? median(earlier) : 0), added: earlier.length === 0 };
    })
    .sort((a, b) => b.more - a.more);
  return { name: current.suite, unit: 's CPU', ...found, grew, added: grew.filter((file) => file.added).length };
}

const seconds = (ms) => (ms / 1000).toFixed(1);
const growth = ({ name, now, normal, unit }) =>
  `${name} ${seconds(now)} ${unit}, normally ${seconds(normal)} (x${(now / normal).toFixed(1)})`;

function listed(found) {
  const rest = found.length - LIMITS.named;
  return `${found.slice(0, LIMITS.named).map(growth).join('; ')}${rest > 0 ? `; and ${rest} more` : ''}`;
}

export function testSlowdownLines(runs) {
  const lines = [];
  const files = slowerFiles(runs);
  if (files.length > 0) lines.push(`[slowdown] tests: ${listed(files)}`);
  const suite = slowerSuite(runs);
  if (suite) {
    const most = suite.grew.slice(0, LIMITS.named).map(({ name, more }) => `${name} +${seconds(more)}`);
    lines.push(`[slowdown] suite: ${growth(suite)}; ${suite.added} files added; most from ${most.join(', ')}`);
  }
  return lines;
}

// A row of the build wrapper's compile log: end (epoch s), elapsed s, crate, kind, exit code, target folder, CPU s, peak MB.
// The log keeps a run of NUL bytes where the machine once stopped in the middle of a write.
export function parseCompiles(text) {
  return text.split('\n').flatMap((line) => {
    const [end, , crate, kind, code, target, cpu] = line.replaceAll('\0', '').split('\t');
    if (code !== '0' || !(Number(cpu) >= 0)) return [];
    return [{ end: Number(end), target, cpu: Number(cpu), crate, kind, checks: target.includes('-check-') }];
  });
}

export function slowerCrates(compiles, { since, target }) {
  const { crate: limits } = LIMITS;
  // Integration test targets share names such as `it` between crates.
  const built = compiles.filter((row) => row.end >= since && row.target === target && row.crate.startsWith('mixdog'));
  const keyOf = ({ crate, kind, checks }) => `${crate} ${kind}${checks ? ' (check)' : ''}`;
  const groups = new Map(built.map((row) => [keyOf(row), []]));
  for (const row of compiles) groups.get(keyOf(row))?.push(row);
  return [...groups.values()]
    .flatMap((rows) => {
      const values = rows.map((row) => row.cpu * 1000);
      const before = values.slice(0, -limits.recent).slice(-limits.window);
      if (before.length < limits.minRuns) return [];
      const now = quantile(values.slice(-limits.recent), 0.75);
      const normal = quantile(before, 0.75);
      const limit = { ratio: limits.ratio, floor: limits.floor * 1000 };
      return over(now, normal, limit) ? [{ name: keyOf(rows[0]), unit: 's CPU', now, normal }] : [];
    })
    .sort((a, b) => b.now - b.normal - (a.now - a.normal));
}

// Proc macros the cache's own table refuses for the libraries that name them (LOADED_NOT_CALLABLE beside its PROC_MACROS): known,
// and nothing above them is refused.
const KNOWN_REFUSALS = new Set(['document-features-0.2.12', 'paste-1.0.15', 'pastey-0.1.1']);

// Libraries of this build that the shared cache refused because they load a proc macro it does not list, so every checkout
// compiles them again: [{ macro, libraries, cpu }], CPU in seconds.
export function unsharedLibraries(cacheLog, compiles, { since, target }) {
  const refused = new Map();
  for (const line of cacheLog.split('\n')) {
    const [at, crate, event, reason, , folder] = line.replaceAll('\0', '').split('\t');
    const macro = /^proc macro (\S+) is not known/.exec(reason ?? '')?.[1];
    if (!macro || Number(at) < since || folder?.trim() !== target) continue;
    if (event !== 'store-skipped' && (event !== 'skip' || KNOWN_REFUSALS.has(macro))) continue;
    refused.set(macro, (refused.get(macro) ?? new Set()).add(crate));
  }
  return [...refused].map(([macro, crates]) => {
    const compiled = compiles.filter((row) => row.end >= since && row.target === target && row.kind === 'lib');
    const cpu = compiled.filter((row) => crates.has(row.crate)).reduce((sum, row) => sum + row.cpu, 0);
    return { macro, libraries: crates.size, cpu };
  });
}

// `run.table`: the source file of the cache that lists the proc macros it knows.
export function buildSlowdownLines(compileLog, cacheLog, run) {
  const lines = [];
  const compiles = parseCompiles(compileLog);
  const crates = slowerCrates(compiles, run);
  if (crates.length > 0) {
    lines.push(`[slowdown] build (upper quartile of the last ${LIMITS.crate.recent} compiles): ${listed(crates)}`);
  }
  for (const { macro, libraries, cpu } of unsharedLibraries(cacheLog, compiles, run)) {
    lines.push(
      `[slowdown] BUILD CACHE REFUSED ${libraries} libraries (${Math.round(cpu)} s CPU in this build, again in every checkout): proc macro ${macro} is unknown to it. Read the macro's source; if it reads only its input, add it to PROC_MACROS in ${run.table}`
    );
  }
  return lines;
}
