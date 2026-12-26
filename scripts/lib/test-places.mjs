// The places test files run in on a developer's PC, shared by every run of this user from any worktree or session. A run
// puts one ticket file per test file (or group of fast ones) into the user's folder; the oldest tickets, as many as
// there are places, run. A ticket is worth something only while its run answers on its pipe, which the system closes
// with the process: a run that was killed holds nothing, and whoever waits is woken by the same close.
import { randomBytes } from 'node:crypto';
import { mkdir, readdir, rm, writeFile } from 'node:fs/promises';
import { connect, createServer } from 'node:net';
import { availableParallelism, totalmem, userInfo } from 'node:os';
import { join } from 'node:path';
import { RUN_PIPE_ENV } from './test-failure-records.mjs';

export const HEAVY_PLACES_ENV = 'MIXDOG_TEST_HEAVY_PLACES';
export const FAST_PLACES_ENV = 'MIXDOG_TEST_FAST_PLACES';
export const PLACES_DIR_ENV = 'MIXDOG_TEST_PLACES_DIR';
// Set for everything a placed test file starts: a runner inside it would otherwise wait for the place it runs in.
export const IN_PLACE_ENV = 'MIXDOG_TEST_IN_PLACE';

const isWindows = process.platform === 'win32';
const HEAVY_FILE = /\.(slow|electron|live)\.test\.[cm]?[jt]s$/;
const RUNS_AT_ONCE = { heavy: 'browser and other slow test files', fast: 'groups of fast test files' };
const LIMIT_ENV = { heavy: HEAVY_PLACES_ENV, fast: FAST_PLACES_ENV };

export const placeKind = (files) => (files.some((file) => HEAVY_FILE.test(file)) ? 'heavy' : 'fast');

/** Whether this run shares the machine: not on CI, which has it alone, nor inside a test file that holds a place. */
export function sharesMachine(env = process.env) {
  const ci = Boolean(env.CI) && env.CI !== 'false' && env.CI !== '0';
  return !ci && !env[IN_PLACE_ENV];
}

/** How many of each kind run at once on this PC. */
export function placeLimits(env = process.env, { threads = availableParallelism(), memory = totalmem() } = {}) {
  const chosen = (name, fallback) => {
    const value = Number(env[name]);
    return Number.isInteger(value) && value > 0 ? value : Math.max(1, fallback);
  };
  return {
    heavy: chosen(HEAVY_PLACES_ENV, Math.min(Math.floor(threads / 5), Math.floor(memory / 2 ** 30 / 4))),
    fast: chosen(FAST_PLACES_ENV, Math.floor((threads * 2) / 5)),
  };
}

// Not from HOME or TEMP: sessions set their own.
const placesDir = (env = process.env) =>
  env[PLACES_DIR_ENV] || join(userInfo().homedir, '.cache', 'mixdog-test-places');

// A socket path is limited to about 100 characters, so it does not lie in the places folder.
const pipeOf = (run) => (isWindows ? `\\\\.\\pipe\\mixdog-test-${run}` : `/tmp/mixdog-test-${run}.sock`);

// <order>-<run>-<number>: tickets sort by age, and by run where two were numbered at once.
const TICKET = /^\d{12}-([0-9a-f]{16})-\d+$/;
const runOf = (ticket) => TICKET.exec(ticket)[1];

const NOBODY_THERE = new Set(['ENOENT', 'ECONNREFUSED']);
const ENDED_MEANWHILE = new Set(['ECONNRESET', 'EPIPE']);

/** Joins the runs that share `dir`. `take(kind)` resolves to the function that gives the place back, or to null once
 *  `stop()` was called. */
export async function openPlaces({
  dir = placesDir(),
  limits = placeLimits(),
  say = (text) => console.error(text),
} = {}) {
  const run = randomBytes(8).toString('hex');
  const mine = new Set();
  const listeners = new Set();
  const links = new Map();
  let change = Promise.withResolvers();
  let numbered = 0;
  let numbering = Promise.resolve();
  let stopped = false;
  let said = false;

  const look = () => {
    const { resolve } = change;
    change = Promise.withResolvers();
    resolve();
  };

  const server = createServer((socket) => {
    listeners.add(socket);
    socket.on('error', () => {});
    socket.on('close', () => listeners.delete(socket));
    socket.resume();
    socket.write('.');
  });
  await new Promise((resolve, reject) => {
    server.once('error', reject);
    // An elevated run's pipe is otherwise closed to the user's other runs.
    server.listen({ path: pipeOf(run), readableAll: isWindows, writableAll: isWindows }, resolve);
  });

  async function tickets(kind) {
    const names = await readdir(join(dir, kind)).catch((error) => {
      if (error.code === 'ENOENT') return [];
      throw error;
    });
    return names.filter((name) => TICKET.test(name)).sort();
  }

  async function withdraw(kind, ticket) {
    await rm(join(dir, kind, ticket), { force: true, maxRetries: 5 });
    mine.delete(`${kind}/${ticket}`);
    for (const socket of listeners) socket.write('.');
    look();
  }

  async function draw(kind) {
    await mkdir(join(dir, kind), { recursive: true });
    for (;;) {
      const last = (await tickets(kind)).at(-1);
      const order = last ? Number(last.slice(0, 12)) + 1 : 1;
      numbered += 1;
      const ticket = `${String(order).padStart(12, '0')}-${run}-${numbered}`;
      mine.add(`${kind}/${ticket}`);
      await writeFile(join(dir, kind, ticket), '');
      // A later ticket may already run without having seen this one, so only the newest ticket stands.
      if ((await tickets(kind)).at(-1) === ticket) return ticket;
      await withdraw(kind, ticket);
    }
  }

  // Resolves once `other` answered (true), is known to have ended (false), or ended while answering (undefined).
  function reach(other) {
    const known = links.get(other);
    if (known) return known.answer;
    const link = { greeted: false };
    links.set(other, link);
    link.answer = new Promise((resolve, reject) => {
      const socket = connect(pipeOf(other));
      let code;
      link.socket = socket;
      socket.on('data', () => {
        link.greeted = true;
        resolve(true);
        look();
      });
      socket.on('error', (error) => {
        code = error.code;
        if (!NOBODY_THERE.has(code) && !ENDED_MEANWHILE.has(code)) reject(error);
      });
      socket.on('close', () => {
        links.delete(other);
        resolve(NOBODY_THERE.has(code) ? false : undefined);
        look();
      });
    });
    return link.answer;
  }

  // One at a time: a run's own tickets would otherwise outnumber each other.
  function queue(kind) {
    const next = numbering.then(() => (stopped ? null : draw(kind)));
    numbering = next.catch(() => {});
    return next;
  }

  async function take(kind) {
    let ticket = await queue(kind);
    while (ticket) {
      const changed = change.promise;
      if (stopped) {
        await withdraw(kind, ticket);
        return null;
      }
      const all = await tickets(kind);
      if (!all.includes(ticket)) {
        // Somebody emptied the folder.
        ticket = await queue(kind);
        continue;
      }
      const ahead = all.slice(0, all.indexOf(ticket));
      if (ahead.length < limits[kind]) return () => withdraw(kind, ticket);
      const others = [...new Set(ahead.map(runOf))].filter((other) => other !== run);
      const unheard = others.filter((other) => !links.get(other)?.greeted);
      if (unheard.length > 0) {
        for (const other of unheard) {
          if (stopped) break;
          if ((await reach(other)) !== false) continue;
          for (const dead of ahead.filter((name) => runOf(name) === other)) {
            await rm(join(dir, kind, dead), { force: true, maxRetries: 5 });
          }
          if (!isWindows) await rm(pipeOf(other), { force: true });
        }
        // What changed before a run was listening to it is seen only by looking again.
        continue;
      }
      const foreign = ahead.filter((name) => runOf(name) !== run).length;
      if (foreign > 0 && !said) {
        said = true;
        say(
          `Waiting for a free place: this PC runs ${limits[kind]} ${RUNS_AT_ONCE[kind]} at once, and ${foreign} of other test runs are ahead (${LIMIT_ENV[kind]} sets the number).`
        );
      }
      await changed;
    }
    return null;
  }

  function stop() {
    stopped = true;
    for (const { socket } of links.values()) socket.destroy();
    look();
  }

  return {
    limits,
    env: { [IN_PLACE_ENV]: '1', [RUN_PIPE_ENV]: pipeOf(run) },
    take,
    stop,
    async close() {
      stop();
      await numbering;
      for (const ticket of mine) await rm(join(dir, ticket), { force: true, maxRetries: 5 });
      server.close();
      for (const socket of listeners) socket.destroy();
    },
  };
}
