#!/usr/bin/env node
// The build gate (cargo-gate.ps1) calls this after a cargo run: what the run compiled that has become slower than its own
// recent normal, from the logs the gate's compiler wrapper keeps. Limits: scripts/lib/duration-history.mjs.
// Usage: node scripts/build-slowdown.mjs --logs <folder> --target <target folder> --since <epoch seconds>
import { closeSync, fstatSync, openSync, readSync } from 'node:fs';
import { join } from 'node:path';
import { parseArgs } from 'node:util';
import { buildSlowdownLines } from './lib/duration-history.mjs';

const { values } = parseArgs({
  options: { logs: { type: 'string' }, target: { type: 'string' }, since: { type: 'string' } },
});

function tail(file, bytes) {
  let fd;
  try {
    fd = openSync(file, 'r');
  } catch (error) {
    if (error.code === 'ENOENT') return '';
    throw error;
  }
  try {
    const { size } = fstatSync(fd);
    const buffer = Buffer.alloc(Math.min(size, bytes));
    return buffer.toString('utf8', 0, readSync(fd, buffer, 0, buffer.length, size - buffer.length));
  } finally {
    closeSync(fd);
  }
}

// About five weeks of compiles; the cache log is only read for the run that has just ended.
const lines = buildSlowdownLines(
  tail(join(values.logs, 'compile-times.log'), 9_000_000),
  tail(join(values.logs, 'slot-cache.log'), 1_000_000),
  {
    since: Number(values.since),
    target: values.target,
    table: join(values.logs, '..', 'tools', 'rustc-slot-next', 'src', 'cache.rs'),
  }
);
for (const line of lines) console.log(line);
