// The places test files run in on a developer's PC, shared by every run of this user from any worktree or session. A run
// puts one ticket file per test file (or group of fast ones) into the user's folder. They start in the order of their
// tickets: the oldest few at once, each further one when the PC has room for it. A ticket is worth something only while
// its run answers on its pipe, which the system closes with the process: a run that was killed holds nothing, and
// whoever waits is woken by the same close.
import { randomBytes } from 'node:crypto';
import { mkdir, readdir, rm, writeFile } from 'node:fs/promises';
import { connect, createServer } from 'node:net';
import { availableParallelism, cpus, freemem, totalmem, userInfo } from 'node:os';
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

const GiB = 2 ** 30;
// What one more of each kind uses, in processor threads and bytes. Measured on a 20-thread PC: a page redrawn without
// pause takes 1.8 threads while Chrome starts, then about 0.9, and 0.5 GiB; a fast file 0.7 threads and 0.13 GiB.
const USE = { heavy: { threads: 1.5, memory: GiB }, fast: { threads: 1, memory: GiB / 4 } };
// All processes of a browser file run, and count as busy, by then.
const SETTLED_MS = 3000;
// Different, so that two runs which look for a different kind at the same moment do not meet again at the next look.
const LOOK_EVERY_MS = { heavy: 1000, fast: 1300 };

/** How many of each kind run at once on this PC: `least` however busy it is, up to `most` while it has room. */
export function placeLimits(env = process.env, { threads = availableParallelism(), memory = totalmem() } = {}) {
  const chosen = (name, fallback) => {
    const value = Number(env[name]);
    if (Number.isInteger(value) && value > 0) return { least: value, most: value };
    const least = Math.max(1, fallback.least);
    return { least, most: Math.max(least, fallback.most) };
  };
  const byMemory = Math.floor(memory / GiB / 4);
  return {
    heavy: chosen(HEAVY_PLACES_ENV, {
      least: Math.min(Math.floor(threads / 5), byMemory),
      most: Math.min(Math.floor((threads * 3) / 5), byMemory),
    }),
    fast: chosen(FAST_PLACES_ENV, { least: Math.floor((threads * 2) / 5), most: Math.min(threads - 1, byMemory * 4) }),
  };
}

/** The processor time of all threads so far and the free memory now. */
export function sampleMachine() {
  let idle = 0;
  let total = 0;
  const threads = cpus();
  for (const { times } of threads) {
    idle += times.idle;
    total += times.user + times.nice + times.sys + times.irq + times.idle;
  }
  return { at: Date.now(), threads: threads.length, idle, total, free: freemem() };
}

/** Whether what the PC left unused between two samples covers one more of `kind`. `starts` ({ kind, at }) are the files
 *  that run: one that started too late to show its use in the samples is counted at its known use. */
export function hasRoom(kind, before, now, starts) {
  let threads = (now.threads * (now.idle - before.idle)) / (now.total - before.total) - USE[kind].threads;
  let memory = now.free - USE[kind].memory;
  for (const start of starts) {
    if (start.at + SETTLED_MS <= before.at) continue;
    threads -= USE[start.kind].threads;
    memory -= USE[start.kind].memory;
  }
  return threads >= 0 && memory >= 0;
}

// Not from HOME or TEMP: sessions set their own.
const placesDir = (env = process.env) =>
  env[PLACES_DIR_ENV] || join(userInfo().homedir, '.cache', 'mixdog-test-places');

// A socket path is limited to about 100 characters, so it does not lie in the places folder.
export const pipeOf = (run) => (isWindows ? `\\\\.\\pipe\\mixdog-test-${run}` : `/tmp/mixdog-test-${run}.sock`);

// <order>-<run>-<number>: tickets sort by age, and by run where two were numbered at once.
const TICKET = /^\d{12}-([0-9a-f]{16})-\d+$/;
const runOf = (ticket) => TICKET.exec(ticket)[1];
// Beside the ticket of a file that started: <ticket>.<when>, and whether it is one the room of the PC let in.
const START = /^(\d{12}-[0-9a-f]{16}-\d+)\.(\d+)(\+?)$/;

const NOBODY_THERE = new Set(['ENOENT', 'ECONNREFUSED']);
const ENDED_MEANWHILE = new Set(['ECONNRESET', 'EPIPE']);
// A run answers from its event loop, which only starts processes and reads small files: milliseconds, and seconds where
// Windows lets a starved process on. A run silent for this long hangs. Runs ahead are asked again as often.
const ANSWERS_WITHIN_MS = 30_000;

/** Joins the runs that share `dir`. `take(kind)` resolves to the function that gives the place back, or to null once
 *  `stop()` was called. A run that cannot use the folder keeps to the least number of places by itself. */
export async function openPlaces({
  dir = placesDir(),
  limits = placeLimits(),
  say = (text) => console.error(text),
  sample = sampleMachine,
  answersWithin = ANSWERS_WITHIN_MS,
} = {}) {
  const run = randomBytes(8).toString('hex');
  const mine = new Set();
  const listeners = new Set();
  const links = new Map();
  let change = Promise.withResolvers();
  const waiting = { heavy: 0, fast: 0 };
  const running = { heavy: 0, fast: 0 };
  const samples = { heavy: null, fast: null };
  let numbered = 0;
  const numbering = { heavy: Promise.resolve(), fast: Promise.resolve() };
  let stopped = false;
  let said = false;
  let alone = null;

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

  // The tickets of a kind in their order, and the starts of those that run by ticket.
  async function line(kind) {
    const names = await readdir(join(dir, kind)).catch((error) => {
      if (error.code === 'ENOENT') return [];
      throw error;
    });
    const tickets = names.filter((name) => TICKET.test(name)).sort();
    const starts = new Map();
    for (const name of names) {
      const [, ticket, at, added] = START.exec(name) ?? [];
      if (ticket && tickets.includes(ticket)) starts.set(ticket, { kind, name, at: Number(at), added: added !== '' });
    }
    return { tickets, starts };
  }

  function announce() {
    for (const socket of listeners) socket.write('.');
    look();
  }

  async function remove(kind, name) {
    await rm(join(dir, kind, name), { force: true, maxRetries: 5 });
    mine.delete(`${kind}/${name}`);
  }

  async function put(kind, name) {
    mine.add(`${kind}/${name}`);
    await writeFile(join(dir, kind, name), '');
  }

  async function withdraw(kind, ticket) {
    await remove(kind, ticket);
    announce();
  }

  async function draw(kind) {
    await mkdir(join(dir, kind), { recursive: true });
    for (;;) {
      const last = (await line(kind)).tickets.at(-1);
      const order = last ? Number(last.slice(0, 12)) + 1 : 1;
      numbered += 1;
      const ticket = `${String(order).padStart(12, '0')}-${run}-${numbered}`;
      await put(kind, ticket);
      // A later ticket may already run without having seen this one, so only the newest ticket stands.
      if ((await line(kind)).tickets.at(-1) === ticket) return ticket;
      await withdraw(kind, ticket);
    }
  }

  // Resolves once `other` answered (true), is known to have ended or to hang (false), or ended while answering
  // (undefined).
  function reach(other) {
    if (stopped) return undefined;
    const known = links.get(other);
    if (known) return known.answer;
    const link = { greeted: false };
    links.set(other, link);
    link.answer = new Promise((resolve, reject) => {
      const socket = connect(pipeOf(other));
      let code;
      link.socket = socket;
      const timer = setTimeout(() => {
        resolve(false);
        socket.destroy();
      }, answersWithin);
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
        clearTimeout(timer);
        links.delete(other);
        if (!isWindows && NOBODY_THERE.has(code)) void rm(pipeOf(other), { force: true });
        resolve(NOBODY_THERE.has(code) ? false : undefined);
        look();
      });
    });
    return link.answer;
  }

  // One at a time, and past the places every PC has only one in line: a run that hopes for room would otherwise keep
  // others behind all the files it could start if there were any.
  function queue(kind) {
    const next = numbering[kind].then(async () => {
      while (!stopped && !alone && waiting[kind] >= Math.max(1, limits[kind].least - running[kind]))
        await change.promise;
      if (alone) throw alone;
      if (stopped) return null;
      waiting[kind] += 1;
      return draw(kind);
    });
    numbering[kind] = next.catch(() => {});
    return next;
  }

  async function start(kind, ticket, added) {
    const name = `${ticket}.${Date.now()}${added ? '+' : ''}`;
    await put(kind, name);
    return name;
  }

  function started(kind, ticket, name) {
    waiting[kind] -= 1;
    running[kind] += 1;
    announce();
    return async () => {
      running[kind] -= 1;
      try {
        await remove(kind, name);
        await withdraw(kind, ticket);
      } catch (error) {
        await goAlone(error);
      }
    };
  }

  async function goAlone(error) {
    if (!alone) {
      alone = error;
      say(
        `Test places cannot be shared with other runs (${error.message}): this run alone keeps to ${limits.heavy?.least} heavy and ${limits.fast?.least} fast at once`
      );
      for (const name of mine) await rm(join(dir, name), { force: true }).catch(() => {});
    }
    look();
  }

  // Only the first ticket in line that does not run yet comes here, so of each kind one run at a time looks for room,
  // with samples taken since the last file was added. Resolves to the start's name, or null after waiting for a look or
  // a change.
  async function startInRoom(kind, ticket, { starts }, changed) {
    const added = Math.max(0, ...[...starts.values()].filter((other) => other.added).map((other) => other.at));
    const every = LOOK_EVERY_MS[kind];
    const now = sample();
    const before = samples[kind];
    const usable = before && before.at >= added && now.at >= before.at && now.at - before.at < 3 * every;
    if (usable && now.at - before.at >= every) {
      samples[kind] = now;
      const otherKind = kind === 'heavy' ? 'fast' : 'heavy';
      const others = (await line(otherKind)).starts;
      if (hasRoom(kind, before, now, [...starts.values(), ...others.values()])) {
        const name = await start(kind, ticket, true);
        // A file of the other kind may have started into the same room meanwhile; seen by either side, it is left.
        const since = (await line(otherKind)).starts;
        if ([...since.keys()].every((other) => others.has(other))) return name;
        await remove(kind, name);
      }
    } else if (!usable) samples[kind] = now;
    const timer = setTimeout(look, Math.min(every, Math.max(1, samples[kind].at + every - Date.now())));
    await changed;
    clearTimeout(timer);
    return null;
  }

  async function take(kind) {
    if (!alone) {
      try {
        return await takeShared(kind);
      } catch (error) {
        await goAlone(error);
      }
    }
    while (!stopped && running[kind] >= limits[kind].least) await change.promise;
    if (stopped) return null;
    running[kind] += 1;
    return async () => {
      running[kind] -= 1;
      look();
    };
  }

  async function takeShared(kind) {
    let ticket = await queue(kind);
    while (ticket) {
      const changed = change.promise;
      if (alone) throw alone;
      if (stopped) {
        await withdraw(kind, ticket);
        return null;
      }
      const now = await line(kind);
      const all = now.tickets;
      if (!all.includes(ticket)) {
        // Somebody emptied the folder.
        waiting[kind] -= 1;
        ticket = await queue(kind);
        continue;
      }
      const ahead = all.slice(0, all.indexOf(ticket));
      const { least, most } = limits[kind];
      if (ahead.length < least) return started(kind, ticket, await start(kind, ticket, false));
      const others = [...new Set(ahead.map(runOf))].filter((other) => other !== run);
      const unheard = others.filter((other) => !links.get(other)?.greeted);
      if (unheard.length > 0) {
        const answers = await Promise.all(unheard.map(reach));
        const lost = unheard.filter((_, index) => answers[index] === false);
        for (const dead of ahead.filter((name) => lost.includes(runOf(name)))) {
          const itsStart = now.starts.get(dead)?.name;
          if (itsStart) await remove(kind, itsStart);
          await remove(kind, dead);
        }
        // What changed before a run was listening to it is seen only by looking again.
        continue;
      }
      const foreign = ahead.filter((name) => runOf(name) !== run).length;
      if (foreign > 0 && !said) {
        said = true;
        say(
          `Waiting for a free place: this PC runs ${least} ${RUNS_AT_ONCE[kind]} at once${most > least ? `, up to ${most} while it has room` : ''}, and ${foreign} of other test runs are ahead (${LIMIT_ENV[kind]} sets the number).`
        );
      }
      if (ahead.length < most && ahead.every((name) => now.starts.has(name))) {
        const name = await startInRoom(kind, ticket, now, changed);
        if (name) return started(kind, ticket, name);
      } else await changed;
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
      await Promise.all(Object.values(numbering));
      // Nobody counts what cannot be removed once the pipe is closed.
      for (const name of mine) await rm(join(dir, name), { force: true, maxRetries: 5 }).catch(() => {});
      server.close();
      for (const socket of listeners) socket.destroy();
    },
  };
}
