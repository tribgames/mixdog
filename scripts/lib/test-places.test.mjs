import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { once } from 'node:events';
import { mkdir, mkdtemp, readdir, rm, writeFile } from 'node:fs/promises';
import { createServer } from 'node:net';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import test from 'node:test';
import { setImmediate as turn, setTimeout as delay } from 'node:timers/promises';
import { hasRoom, IN_PLACE_ENV, openPlaces, pipeOf, placeKind, placeLimits, sharesMachine } from './test-places.mjs';

const PLACES_URL = new URL('./test-places.mjs', import.meta.url).href;

const GiB = 2 ** 30;
const fixed = (count) => ({ heavy: { least: count, most: count } });

async function sharedFolder(t) {
  const dir = await mkdtemp(join(tmpdir(), 'mixdog-places-'));
  t.after(() => rm(dir, { recursive: true, force: true }));
  return async (limits, say = () => {}, sample) => {
    const places = await openPlaces({ dir, limits, say, sample });
    t.after(() => places.close());
    return Object.assign(places, {
      dir,
      tickets: async () => (await readdir(join(dir, 'heavy'))).filter((name) => !name.includes('.')),
    });
  };
}

test('CI and a runner inside a test file do not share; a developer run does', () => {
  assert.equal(sharesMachine({}), true);
  assert.equal(sharesMachine({ CI: 'false' }), true);
  assert.equal(sharesMachine({ CI: 'true' }), false);
  assert.equal(sharesMachine({ [IN_PLACE_ENV]: '1' }), false);
});

test('the places follow the threads and memory of the PC, and the environment overrides them', () => {
  const all = (least, most = least) => ({ least, most });
  assert.deepEqual(placeLimits({}, { threads: 20, memory: 64 * GiB }), { heavy: all(4, 12), fast: all(8, 19) });
  assert.deepEqual(placeLimits({}, { threads: 20, memory: 8 * GiB }), { heavy: all(2), fast: all(8) });
  assert.deepEqual(placeLimits({}, { threads: 2, memory: 2 * GiB }), { heavy: all(1), fast: all(1) });
  assert.deepEqual(
    placeLimits({ MIXDOG_TEST_HEAVY_PLACES: '7', MIXDOG_TEST_FAST_PLACES: 'x' }, { threads: 20, memory: 64 * GiB }),
    { heavy: all(7), fast: all(8, 19) }
  );
});

test('there is room for one more when the idle threads and free memory cover it and the files that just started', () => {
  // A second in which `idle` of 20 threads did nothing.
  const room = (idle, starts = [], { kind = 'heavy', free = 20 * GiB } = {}) =>
    hasRoom(
      kind,
      { at: 100_000, threads: 20, idle: 0, total: 0, free },
      { at: 101_000, threads: 20, idle: idle * 1000, total: 20_000, free },
      starts.map(([startKind, at]) => ({ kind: startKind, at }))
    );
  assert.equal(room(1.4), false);
  assert.equal(room(1.5), true);
  assert.equal(room(1, [], { kind: 'fast' }), true);
  assert.equal(room(20, [], { free: 0.9 * GiB }), false);
  const justNow = (count) => Array.from({ length: count }, () => ['heavy', 100_500]);
  assert.equal(room(20, justNow(12)), true);
  assert.equal(room(20, justNow(13)), false, 'a burst fills the PC before it shows');
  assert.equal(room(20, justNow(4), { free: 4.9 * GiB }), false);
  assert.equal(room(3, [['heavy', 97_000]]), true, 'its use is in the samples by now');
  assert.equal(room(2.9, [['heavy', 100_500]]), false);
  assert.equal(room(2.4, [['fast', 100_500]]), false, 'the fast lane uses the same room');
});

test('slow, electron and live files are heavy', () => {
  for (const file of ['a.slow.test.mjs', 'b.electron.test.mjs', 'c.live.test.ts'])
    assert.equal(placeKind([file]), 'heavy');
  assert.equal(placeKind(['a.test.mjs', 'slow.test.mjs']), 'fast');
});

test('two runs keep to one number of places, served in the order they asked, and the waiting one says so once', async (t) => {
  const open = await sharedFolder(t);
  const said = [];
  const waiting = Promise.withResolvers();
  const first = await open(fixed(1));
  const second = await open(fixed(1), (text) => {
    said.push(text);
    waiting.resolve();
  });
  const order = [];
  const served = (name) => (give) => {
    order.push(name);
    return give;
  };
  const giveBack = await first.take('heavy');
  const asked = second.take('heavy').then(served('second'));
  await waiting.promise;
  const again = first.take('heavy').then(served('first'));
  while ((await first.tickets()).length < 3) await turn();
  assert.deepEqual(order, []);
  await giveBack();
  await (await asked)();
  await (await again)();
  assert.deepEqual(order, ['second', 'first']);
  assert.equal(said.length, 1);
  assert.match(
    said[0],
    /^Waiting for a free place: this PC runs 1 browser .* at once, and 1 of other test runs are ahead/
  );
  assert.deepEqual(await first.tickets(), []);
});

test('many runs asking at the same moment never hold more places than there are', async (t) => {
  const open = await sharedFolder(t);
  const runs = await Promise.all(Array.from({ length: 5 }, () => open(fixed(2))));
  let held = 0;
  let most = 0;
  let served = 0;
  const file = async (places) => {
    const giveBack = await places.take('heavy');
    held += 1;
    most = Math.max(most, held);
    for (let count = 0; count < 5; count += 1) await turn();
    held -= 1;
    served += 1;
    await giveBack();
  };
  await Promise.all(runs.flatMap((places) => Array.from({ length: 6 }, () => file(places))));
  assert.equal(served, 30);
  assert.ok(most <= 2, `${most} held at once`);
});

test('a run killed while it holds the only place frees it for the one that waits', async (t) => {
  const open = await sharedFolder(t);
  const waiting = Promise.withResolvers();
  const places = await open(fixed(1), waiting.resolve);
  const holder = spawn(
    process.execPath,
    [
      '--input-type=module',
      '-e',
      `import { openPlaces } from ${JSON.stringify(PLACES_URL)};
       const places = await openPlaces({ dir: ${JSON.stringify(places.dir)}, limits: { heavy: { least: 1, most: 1 } } });
       await places.take('heavy');
       console.log('held');`,
    ],
    { stdio: ['ignore', 'pipe', 'inherit'] }
  );
  t.after(() => holder.kill('SIGKILL'));
  await once(holder.stdout, 'data');
  const asked = places.take('heavy');
  await waiting.promise;
  holder.kill('SIGKILL');
  const giveBack = await asked;
  assert.equal((await places.tickets()).length, 1, 'the dead run left no ticket');
  await giveBack();
});

test('a run that is stopped while it waits gets no place and leaves the line', async (t) => {
  const open = await sharedFolder(t);
  const waiting = Promise.withResolvers();
  const first = await open(fixed(1));
  const second = await open(fixed(1), waiting.resolve);
  await first.take('heavy');
  const asked = second.take('heavy');
  await waiting.promise;
  second.stop();
  assert.equal(await asked, null);
  assert.equal(await second.take('heavy'), null);
  assert.equal((await first.tickets()).length, 1);
});

test('further files start one a look while the PC has room, and none once it is gone', async (t) => {
  const open = await sharedFolder(t);
  // A PC of 20 threads whose load the test sets.
  let busy = 0;
  let looks = 0;
  const last = { at: Date.now(), idle: 0, total: 0 };
  const sample = () => {
    const at = Date.now();
    last.idle += (at - last.at) * (20 - busy);
    last.total += (at - last.at) * 20;
    last.at = at;
    looks += 1;
    return { ...last, threads: 20, free: 32 * GiB };
  };
  const limits = { heavy: { least: 1, most: 3 } };
  const runs = [await open(limits, undefined, sample), await open(limits, undefined, sample)];
  const starts = [];
  const giveBacks = [];
  let changed = Promise.withResolvers();
  const until = async (done) => {
    while (!done()) await changed.promise;
  };
  for (const places of [...runs, ...runs, ...runs]) {
    void places.take('heavy').then((giveBack) => {
      if (!giveBack) return;
      starts.push(Date.now());
      giveBacks.push(giveBack);
      changed.resolve();
      changed = Promise.withResolvers();
    });
  }
  await until(() => starts.length === 3);
  assert.ok(starts[1] - starts[0] >= 900 && starts[2] - starts[1] >= 900, `started at ${starts}`);

  busy = 20;
  await giveBacks.shift()();
  const seen = looks;
  while (looks < seen + 3) await delay(50);
  assert.equal(starts.length, 3, 'two still run, and nothing joins them');
  await giveBacks.shift()();
  await giveBacks.shift()();
  await until(() => starts.length === 4);
  assert.equal(giveBacks.length, 1, 'the least goes on however busy the PC is');
});

test('a run ahead that stops answering no longer counts', async (t) => {
  const open = await sharedFolder(t);
  const { dir } = await open(fixed(1));
  const hung = '0123456789abcdef';
  let asked = 0;
  // Answers once, as a run that hangs later does.
  const server = createServer((socket) => {
    socket.on('error', () => {});
    asked += 1;
    if (asked === 1) socket.write('.');
  });
  server.listen(pipeOf(hung));
  await once(server, 'listening');
  t.after(() => server.close());
  await mkdir(join(dir, 'heavy'), { recursive: true });
  await writeFile(join(dir, 'heavy', `000000000001-${hung}-1`), '');
  await writeFile(join(dir, 'heavy', `000000000001-${hung}-1.${Date.now()}`), '');
  const places = await openPlaces({ dir, limits: fixed(1), say: () => {}, answersWithin: 200 });
  t.after(() => places.close());
  const giveBack = await places.take('heavy');
  assert.equal(asked, 2);
  assert.equal((await readdir(join(dir, 'heavy'))).filter((name) => name.includes(hung)).length, 0);
  await giveBack();
});

test('a run that cannot take a ticket keeps to the least places by itself and says so once', async (t) => {
  const open = await sharedFolder(t);
  const { dir } = await open(fixed(1));
  const notAFolder = join(dir, 'file');
  await writeFile(notAFolder, '');
  const said = [];
  const places = await openPlaces({
    dir: notAFolder,
    limits: { heavy: { least: 2, most: 5 }, fast: { least: 3, most: 5 } },
    say: (text) => said.push(text),
  });
  t.after(() => places.close());
  let running = 0;
  let most = 0;
  await Promise.all(
    Array.from({ length: 6 }, async () => {
      const giveBack = await places.take('heavy');
      running += 1;
      most = Math.max(most, running);
      for (let count = 0; count < 5; count += 1) await turn();
      running -= 1;
      await giveBack();
    })
  );
  assert.equal(most, 2);
  assert.equal(said.length, 1);
  assert.match(said[0], /^Test places cannot be shared .*: this run alone keeps to 2 heavy and 3 fast at once$/);
});

test('a folder that becomes unusable while a file runs ends neither that file nor the run', async (t) => {
  const open = await sharedFolder(t);
  const places = await open({ heavy: { least: 1, most: 1 }, fast: { least: 1, most: 1 } });
  const giveBack = await places.take('heavy');
  await rm(join(places.dir, 'heavy'), { recursive: true });
  await writeFile(join(places.dir, 'heavy'), '');
  const next = places.take('heavy');
  await giveBack();
  await (await next)();
});

test('a clock set back does not hold up the next look', async (t) => {
  const open = await sharedFolder(t);
  const realNow = Date.now;
  let step = 0;
  t.mock.method(Date, 'now', () => realNow() + step);
  let idle = 0;
  let looks = 0;
  const sample = () => {
    looks += 1;
    const total = performance.now() * 20;
    return { at: Date.now(), threads: 20, idle: idle * total, total, free: 32 * GiB };
  };
  const places = await open({ heavy: { least: 1, most: 2 } }, undefined, sample);
  await places.take('heavy');
  const next = places.take('heavy');
  while (looks < 2) await delay(20);
  step = -3_600_000;
  idle = 1;
  const before = performance.now();
  await next;
  assert.ok(performance.now() - before < 60_000);
});
