import assert from 'node:assert/strict';
import test from 'node:test';
import { TerminalWritePump } from './terminal-write-pump.ts';

function harness(limit = 65536) {
  const writes = [];
  const acknowledgements = [];
  const clock = { time: 0 };
  const pump = new TerminalWritePump(
    (data, complete) => writes.push({ data, complete, at: clock.time }),
    (id, count) => acknowledgements.push([id, count]),
    () => clock.time,
    limit
  );
  return { pump, writes, acknowledgements, clock };
}

test('large bursts are bounded, preserve text, and report queue delay separately from parse time', () => {
  const { pump, writes, acknowledgements, clock } = harness(4);
  pump.push('term', '1234');
  clock.time = 2;
  pump.push('term', '가나');
  pump.push('term', '다라');
  assert.equal(writes.length, 1);
  assert.equal(pump.timingStats.inFlightChars, 4);
  clock.time = 12;
  writes[0].complete();
  assert.deepEqual(
    writes.map((write) => write.data),
    ['1234', '가나다라']
  );
  clock.time = 16;
  writes[1].complete();
  assert.equal(pump.timingStats.maxQueueMs, 10);
  assert.deepEqual(acknowledgements, [
    ['term', 4],
    ['term', 4],
  ]);
  pump.dispose();
});

test('synchronous write failure does not strand later output', () => {
  const acknowledged = [];
  const pump = new TerminalWritePump(
    () => {
      throw new Error('disposed terminal');
    },
    (id, count) => acknowledged.push([id, count])
  );
  pump.push('term', 'a');
  pump.push('term', 'b');
  assert.deepEqual(acknowledged, [
    ['term', 1],
    ['term', 1],
  ]);
  assert.equal(pump.hasQueuedOutput, false);
  pump.dispose();
});
