import assert from 'node:assert/strict';
import test from 'node:test';
import { LinkWindow } from '../../../../packages/protocol-client/src/index.ts';
import { adapter } from './remote-protocol-files.ts';

/** A core holding one read of `text` and answering it a window at a time, as readwindow.rs does: once all of it was served the read
 *  is released, and a window asked for after that is refused. `total`: the PC states where the text ends (one that does not releases
 *  the read with the window that reaches it). */
function windowedHost(text, total = false) {
  const sent = [];
  const out = { now: 0, most: 0 };
  let left = text.length;
  const bulkReads = new LinkWindow(4 * 1024 * 1024);
  bulkReads.carriedBy(() => 'relay');
  const client = {
    bulkReads,
    call: async (method, params) => {
      assert.equal(method, 'projectFs/readText');
      sent.push(params);
      const from = params.fromChar ?? 0;
      const end = Math.min(text.length, from + params.maxChars);
      out.now += 1;
      out.most = Math.max(out.most, out.now);
      await new Promise((resolve) => setImmediate(resolve));
      out.now -= 1;
      assert.ok(left > 0, 'the read is still held');
      left = end === text.length && !total ? 0 : left - (end - from);
      return {
        content: text.slice(from, end),
        mtimeMs: 7,
        binary: false,
        tooLarge: false,
        encoding: 'utf8',
        ...(end < text.length ? { readId: 'r1', nextChar: end, ...(total ? { totalChars: text.length } : {}) } : {}),
      };
    },
  };
  return { host: { ctx: {}, client: () => client, declareLane() {} }, sent, out };
}

test('a 10 MB text opens in 27 windows of the one read, not 175, and joins whole', async () => {
  const text = 'abcdefghij'.repeat(1_048_576);
  const { host, sent } = windowedHost(text);
  const file = await adapter.calls.readProjectFile(['C:/p', 'big.txt', null], host);
  assert.equal(file.content, text);
  assert.equal('readId' in file || 'nextChar' in file, false);
  assert.equal(sent.length, 27);
  assert.deepEqual(
    sent.slice(1).map((params) => params.readId),
    Array(26).fill('r1'),
    'every later window names the first read, so the join is one version'
  );
  // Worst case six bytes per code point on the wire (a control character's escape).
  assert.ok(sent.every((params) => params.maxChars * 6 <= 2.5 * 1024 * 1024));
});
