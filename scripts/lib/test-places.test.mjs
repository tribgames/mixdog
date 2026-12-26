import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { once } from 'node:events';
import { mkdtemp, readdir, rm } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import test from 'node:test';
import { setImmediate as turn } from 'node:timers/promises';
import { IN_PLACE_ENV, openPlaces, placeKind, placeLimits, sharesMachine } from './test-places.mjs';

const PLACES_URL = new URL('./test-places.mjs', import.meta.url).href;

async function sharedFolder(t) {
  const dir = await mkdtemp(join(tmpdir(), 'mixdog-places-'));
  t.after(() => rm(dir, { recursive: true, force: true }));
  return async (limits, say = () => {}) => {
    const places = await openPlaces({ dir, limits, say });
    t.after(() => places.close());
    return Object.assign(places, { dir, tickets: () => readdir(join(dir, 'heavy')) });
  };
}

test('CI and a runner inside a test file do not share; a developer run does', () => {
  assert.equal(sharesMachine({}), true);
  assert.equal(sharesMachine({ CI: 'false' }), true);
  assert.equal(sharesMachine({ CI: 'true' }), false);
  assert.equal(sharesMachine({ [IN_PLACE_ENV]: '1' }), false);
});

test('the places follow the threads and memory of the PC, and the environment overrides them', () => {
  const GiB = 2 ** 30;
  assert.deepEqual(placeLimits({}, { threads: 20, memory: 64 * GiB }), { heavy: 4, fast: 8 });
  assert.deepEqual(placeLimits({}, { threads: 20, memory: 8 * GiB }), { heavy: 2, fast: 8 });
  assert.deepEqual(placeLimits({}, { threads: 2, memory: 2 * GiB }), { heavy: 1, fast: 1 });
  assert.deepEqual(
    placeLimits({ MIXDOG_TEST_HEAVY_PLACES: '7', MIXDOG_TEST_FAST_PLACES: 'x' }, { threads: 20, memory: 64 * GiB }),
    { heavy: 7, fast: 8 }
  );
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
  const first = await open({ heavy: 1 });
  const second = await open({ heavy: 1 }, (text) => {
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
  const runs = await Promise.all(Array.from({ length: 5 }, () => open({ heavy: 2 })));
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
  const places = await open({ heavy: 1 }, waiting.resolve);
  const holder = spawn(
    process.execPath,
    [
      '--input-type=module',
      '-e',
      `import { openPlaces } from ${JSON.stringify(PLACES_URL)};
       const places = await openPlaces({ dir: ${JSON.stringify(places.dir)}, limits: { heavy: 1 } });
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
  const first = await open({ heavy: 1 });
  const second = await open({ heavy: 1 }, waiting.resolve);
  await first.take('heavy');
  const asked = second.take('heavy');
  await waiting.promise;
  second.stop();
  assert.equal(await asked, null);
  assert.equal(await second.take('heavy'), null);
  assert.equal((await first.tickets()).length, 1);
});
