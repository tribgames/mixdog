import assert from 'node:assert/strict';
import test from 'node:test';
import { waitUntil } from '../bounded-wait.mjs';

import { EventEmitter } from 'node:events';
import { mkdtempSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';

import { createScreenInputHost, formatScreenHostCommand } from './screen-input-host.ts';

/** A mixdog-computer --screen-input stand-in: says `ready`, then answers only when told to. */
function fakeSpawn(greeting = ['ready']) {
  const children = [];
  const spawn = (command, args, options) => {
    const child = new EventEmitter();
    child.spawned = { command, args, options };
    child.writes = [];
    child.killed = false;
    child.stdout = new EventEmitter();
    child.stdout.setEncoding = () => {};
    child.stderr = new EventEmitter();
    child.stdin = Object.assign(new EventEmitter(), {
      writable: true,
      write: (line) => child.writes.push(line),
      end: () => {},
    });
    child.kill = () => {
      child.killed = true;
      setImmediate(() => child.emit('exit', null, 'SIGTERM'));
    };
    child.say = (line) => child.stdout.emit('data', `${line}\n`);
    setImmediate(() =>
      greeting.forEach((line) => {
        child.say(line);
      })
    );
    children.push(child);
    return child;
  };
  return { spawn, children };
}

test('a command the helper never acknowledges fails at the deadline and the helper is killed', async () => {
  const dir = mkdtempSync(join(tmpdir(), 'mixdog-screen-host-'));
  try {
    const fake = fakeSpawn();
    const host = createScreenInputHost({
      binary: () => 'C:/mixdog/mixdog-computer.exe',
      spawn: fake.spawn,
      commandTimeoutMs: 20,
    });
    const exits = [];
    host.onExit(() => exits.push('exit'));
    await host.start();
    const first = assert.rejects(
      host.command({ op: 'move', x: 1, y: 1 }),
      (error) => error.code === 'host_unresponsive'
    );
    const second = assert.rejects(
      host.command({ op: 'key', vk: 0x41, scan: 0x1e, extended: false, down: true }),
      (error) => error.code === 'host_unresponsive' || error.code === 'host_exited'
    );
    await first;
    await second;
    await new Promise((resolve) => setImmediate(resolve));
    assert.equal(fake.children[0].killed, true);
    assert.deepEqual(exits, ['exit'], 'an unrequested exit, so the session stops');
    assert.equal(host.alive(), false);
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});

test('text is base64 so Unicode and spaces survive the line protocol', () => {
  const line = formatScreenHostCommand(7, { op: 'text', text: 'a b\néllo' });
  const [, id, encoded] = line.split(' ');
  assert.equal(id, '7');
  assert.equal(Buffer.from(encoded, 'base64').toString('utf8'), 'a b\néllo');
});

test('non-integer coordinates are refused before dispatch', () => {
  assert.throws(() => formatScreenHostCommand(1, { op: 'move', x: 1.5, y: 0 }));
});

/** A fake spawn that tells the helper's children from the abort cleanup's. */
function cleanupSpawn() {
  const fake = fakeSpawn();
  const cleanups = [];
  const spawn = (command, args, options) => {
    if (args[0] !== '--abort-cleanup') return fake.spawn(command, args, options);
    const child = new EventEmitter();
    child.spawned = { command, args, options };
    child.kill = () => {
      child.killed = true;
    };
    cleanups.push(child);
    return child;
  };
  return { spawn, children: fake.children, cleanups };
}

test('a killed helper is followed by --abort-cleanup with the same marker, and stop waits for it', async () => {
  const fake = cleanupSpawn();
  const host = createScreenInputHost({ binary: () => 'C:/m/mixdog-computer.exe', spawn: fake.spawn, marker: 91 });
  await host.start();
  host.kill();
  await new Promise((resolve) => setTimeout(resolve, 20));
  assert.equal(fake.cleanups.length, 1);
  assert.deepEqual(fake.cleanups[0].spawned.args, ['--abort-cleanup']);
  assert.equal(fake.cleanups[0].spawned.options.env.MIXDOG_COMPUTER_INPUT_MARKER, '91');
  let stopped = false;
  const stopping = host.stop().then(() => (stopped = true));
  await new Promise((resolve) => setTimeout(resolve, 20));
  assert.equal(stopped, false);
  fake.cleanups[0].emit('exit', 0);
  await stopping;
});

test('an unresponsive helper is cleaned up after its kill, and a hung cleanup is cut at its bound', async () => {
  const fake = cleanupSpawn();
  const host = createScreenInputHost({
    binary: () => 'C:/m/mixdog-computer.exe',
    spawn: fake.spawn,
    commandTimeoutMs: 20,
    abortCleanupTimeoutMs: 30,
  });
  await host.start();
  await assert.rejects(host.command({ op: 'cursor' }), (error) => error.code === 'host_unresponsive');
  await new Promise((resolve) => setTimeout(resolve, 20));
  assert.equal(fake.cleanups.length, 1);
  await waitUntil(() => fake.cleanups[0].killed, 'the cut of the hung cleanup');
  assert.equal(fake.cleanups[0].killed, true);
});

test('a helper that exits without saying it released is cleaned up; one that released is not', async () => {
  const fake = cleanupSpawn();
  const host = createScreenInputHost({ binary: () => 'C:/m/mixdog-computer.exe', spawn: fake.spawn, marker: 7 });
  await host.start();
  fake.children[0].emit('exit', 3, null);
  await new Promise((resolve) => setTimeout(resolve, 20));
  assert.equal(fake.cleanups.length, 1, 'a crashed helper gets the abort cleanup');
  assert.equal(fake.cleanups[0].spawned.options.env.MIXDOG_COMPUTER_INPUT_MARKER, '7');
  fake.cleanups[0].emit('exit', 0);
  await new Promise((resolve) => setTimeout(resolve, 5));
  await host.start();
  fake.children[1].say('released');
  fake.children[1].emit('exit', 0, null);
  await new Promise((resolve) => setTimeout(resolve, 20));
  assert.equal(fake.cleanups.length, 1, 'a helper that released needs no cleanup');
});

test('a restart waits for the cleanup of the helper before it', async () => {
  const fake = cleanupSpawn();
  const host = createScreenInputHost({ binary: () => 'C:/m/mixdog-computer.exe', spawn: fake.spawn, marker: 8 });
  await host.start();
  void host.kill();
  await new Promise((resolve) => setTimeout(resolve, 20));
  assert.equal(fake.cleanups.length, 1);
  const restarted = host.start();
  await new Promise((resolve) => setTimeout(resolve, 20));
  assert.equal(fake.children.length, 1, 'no new helper while the cleanup runs');
  fake.cleanups[0].emit('exit', 0);
  await restarted;
  assert.equal(fake.children.length, 2);
});
