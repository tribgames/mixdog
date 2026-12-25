import assert from 'node:assert/strict';
import { mkdirSync, mkdtempSync, readdirSync, rmSync, statSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import test from 'node:test';
import {
  buildSlowdownLines,
  LIMITS,
  parseCompiles,
  readRuns,
  recordRun,
  slowerCrates,
  slowerFiles,
  slowerSuite,
  testSlowdownLines,
} from './duration-history.mjs';

const FILES = Array.from({ length: 12 }, (_, index) => `f${index}.test.mjs`);
// One run of the twelve files, 10 s elapsed and 5 s of CPU each, on a machine `elapsed`/`cpu` times slower.
const run = ({ elapsed = 1, cpu = 1, changed = {}, suite } = {}) => ({
  suite,
  files: {
    ...Object.fromEntries(FILES.map((file) => [file, [10_000 * elapsed, 5_000 * cpu]])),
    ...changed,
  },
});
const usual = Array.from({ length: 6 }, () => run({ suite: 'fast' }));

test('a file over its CPU limit twice running is named with what it was; once is not', () => {
  const slow = run({ changed: { 'f3.test.mjs': [20_000, 15_000] } });
  assert.deepEqual(slowerFiles([...usual, slow]), []);
  assert.deepEqual(testSlowdownLines([...usual, slow, slow]), [
    '[slowdown] tests: f3.test.mjs 15.0 s CPU, normally 5.0 (x3.0)',
  ]);
});

test('a busy machine slows every file and names none, and does not hide the one that grew', () => {
  const busy = { elapsed: 3, cpu: 1.5 };
  assert.deepEqual(slowerFiles([...usual, run(busy), run(busy)]), []);
  const grew = run({ ...busy, changed: { 'f3.test.mjs': [30_000, 22_500] } });
  assert.deepEqual(
    slowerFiles([...usual, grew, grew]).map(({ name, now }) => [name, now]),
    [['f3.test.mjs', 15_000]]
  );
});

test('a file that waits longer without using more CPU is named by its elapsed time, only where a run can tell', () => {
  const waits = run({ changed: { 'f3.test.mjs': [40_000, 5_000] } });
  assert.deepEqual(
    slowerFiles([...usual, waits, waits]).map(({ name, unit }) => [name, unit]),
    [['f3.test.mjs', 's']]
  );
  const alone = { files: { 'f3.test.mjs': [40_000, 5_000] } };
  assert.deepEqual(slowerFiles([...usual, alone, alone]), []);
});

test('new files do not count towards the known ones elapsed time is judged against', () => {
  const few = (ms) => ({ files: Object.fromEntries(FILES.slice(0, 3).map((file) => [file, [ms, 5_000]])) });
  const known = [...usual, run({ elapsed: 3 }), run({ elapsed: 3, changed: { 'f0.test.mjs': [90_000, 5_000] } })];
  const added = Object.fromEntries(Array.from({ length: 9 }, (_, index) => [`new${index}.test.mjs`, [1_000, 500]]));
  const current = few(30_000);
  Object.assign(current.files, added);
  assert.deepEqual(slowerFiles([...known, run({ changed: { 'f0.test.mjs': [90_000, 5_000] } }), current]), []);
});

test('runs recorded at once while the history is being shortened are all kept, with nothing left behind', async (t) => {
  const dir = mkdtempSync(join(tmpdir(), 'duration-history-test-'));
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  const cache = join(dir, 'node_modules', '.cache');
  mkdirSync(cache, { recursive: true });
  const line = `${JSON.stringify({ run: 'old', files: { 'x.test.mjs': [1, 1] }, pad: 'p'.repeat(1_000) })}\n`;
  writeFileSync(
    join(cache, 'mixdog-test-history.jsonl'),
    line.repeat(Math.ceil(LIMITS.historyBytes / line.length) + 1)
  );
  const ids = Array.from({ length: 40 }, (_, index) => `run-${index}`);
  await Promise.all(ids.map((id, index) => recordRun({ run: id, files: { [`${id}.test.mjs`]: [index + 1, 1] } }, dir)));
  for (const id of ids) assert.equal((await readRuns(id, dir)).length, 41, id);
  assert.deepEqual(
    readdirSync(cache).filter((name) => !/^mixdog-test-history(\.\d+)?\.jsonl$/.test(name)),
    []
  );
});

test('the history stays bounded', async (t) => {
  const dir = mkdtempSync(join(tmpdir(), 'duration-history-test-'));
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  mkdirSync(join(dir, 'node_modules'));
  const pad = 'p'.repeat(LIMITS.historyBytes / 10);
  for (let index = 0; index < 40; index += 1) await recordRun({ run: `r${index}`, pad, files: { x: [1, 1] } }, dir);
  const cache = join(dir, 'node_modules', '.cache');
  const bytes = readdirSync(cache).reduce((sum, name) => sum + statSync(join(cache, name)).size, 0);
  assert.ok(bytes < LIMITS.historyBytes * 1.5, `${bytes}`);
  const runs = await readRuns('r39', dir);
  assert.ok(runs.length >= 5, `${runs.length}`);
});

test('too short a history names nothing', () => {
  const slow = run({ suite: 'fast', changed: { 'f3.test.mjs': [90_000, 90_000] } });
  assert.deepEqual(testSlowdownLines([...usual.slice(0, LIMITS.file.minRuns - 1), slow, slow]), []);
  assert.deepEqual(testSlowdownLines([]), []);
});

test('a lane that grew by added files is named with them, against runs of the same lane only', () => {
  const added = { 'new.test.mjs': [40_000, 40_000] };
  const grown = run({ suite: 'fast', changed: added });
  assert.equal(slowerSuite([...usual, grown, run({ suite: 'slow', changed: added })]), null);
  const found = slowerSuite([...usual, grown, grown]);
  assert.deepEqual([found.normal, found.now, found.added], [60_000, 100_000, 1]);
  assert.equal(found.grew[0].name, 'new.test.mjs');
});

test('the shards of one gate run are one run, and a package without node_modules keeps no history', async (t) => {
  const dir = mkdtempSync(join(tmpdir(), 'duration-history-test-'));
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  await recordRun({ run: 'a', files: { 'x.test.mjs': [1, 1] } }, dir);
  assert.deepEqual(await readRuns('a', dir), []);
  mkdirSync(join(dir, 'node_modules'));
  await recordRun({ run: 'a', files: { 'x.test.mjs': [1, 1] } }, dir);
  await recordRun({ run: 'b', files: { 'x.test.mjs': [2, 2] } }, dir);
  await recordRun({ run: 'a', suite: 'gate:local', files: { 'y.test.mjs': [3, 3] } }, dir);
  assert.deepEqual(await readRuns('a', dir), [
    { files: { 'x.test.mjs': [2, 2] } },
    { suite: 'gate:local', files: { 'x.test.mjs': [1, 1], 'y.test.mjs': [3, 3] } },
  ]);
});

const TARGET = 'D:\\pool\\a-target';
const compile = (end, cpu, { crate = 'mixdog_core', code = 0, target = TARGET } = {}) =>
  `${end}\t9.9\t${crate}\tlib\t${code}\t${target}\t${cpu}\t512`;

test('a crate is slower when its recent compiles are, and only a run that compiled it says so', () => {
  const { minRuns, recent } = LIMITS.crate;
  const rows = [
    ...Array.from({ length: minRuns }, (_, index) => compile(index, index % 2 ? 40 : 8)),
    ...Array.from({ length: recent }, (_, index) => compile(1_000 + index, index % 2 ? 80 : 8)),
    `${'\0'.repeat(40)}${compile(1_000 + recent, 80)}`,
    compile(1_000 + recent, 900, { code: 101 }),
  ];
  const log = rows.join('\n');
  const since = 1_000 + recent;
  assert.deepEqual(buildSlowdownLines(log, '', { since, target: TARGET }), [
    `[slowdown] build (upper quartile of the last ${recent} compiles): mixdog_core lib 80.0 s CPU, normally 40.0 (x2.0)`,
  ]);
  assert.deepEqual(slowerCrates(parseCompiles(log), { since, target: 'D:\\pool\\b-target' }), []);
  assert.deepEqual(slowerCrates(parseCompiles(log), { since: since + 1, target: TARGET }), []);
});

test('a proc macro unknown to the shared cache is named with the libraries and CPU time it cost this run', () => {
  const refused = (at, crate, { event = 'store-skipped', macro = 'new_derive-1.0.0', target = TARGET } = {}) =>
    `${at}.5\t${crate}\t${event}\tproc macro ${macro} is not known to read only its input\t9\t${target}`;
  const log = [
    refused(10, 'mixdog_ai'),
    refused(20, 'mixdog_ai'),
    refused(21, 'user_of_new', { event: 'skip' }),
    refused(22, 'rav1e', { event: 'skip', macro: 'paste-1.0.15' }),
    refused(23, 'mixdog_core', { target: 'D:\\pool\\b-target' }),
  ].join('\n');
  const compiles = [
    compile(10, 500, { crate: 'mixdog_ai' }),
    compile(20, 40, { crate: 'mixdog_ai' }),
    compile(21, 2, { crate: 'user_of_new' }),
    compile(24, 90),
  ].join('\n');
  assert.deepEqual(buildSlowdownLines(compiles, log, { since: 20, target: TARGET, table: 'src/cache.rs' }), [
    "[slowdown] BUILD CACHE REFUSED 2 libraries (42 s CPU in this build, again in every checkout): proc macro new_derive-1.0.0 is unknown to it. Read the macro's source; if it reads only its input, add it to PROC_MACROS in src/cache.rs",
  ]);
  const known = refused(22, 'mixdog_ai', { macro: 'paste-1.0.15' });
  assert.match(
    buildSlowdownLines('', known, { since: 20, target: TARGET })[0],
    /REFUSED 1 libraries .* paste-1\.0\.15/
  );
});
