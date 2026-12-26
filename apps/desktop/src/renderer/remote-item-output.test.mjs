// "Show full output" of a tool row the core sent cut to what the phone shows: the rest is read from the core, and only for such a row.
import assert from 'node:assert/strict';
import test from 'node:test';

import { outputCutByCore, readWholeToolOutput } from './remote-item-output.ts';

const whole = 'a line of output\n'.repeat(300);
const wireItem = {
  type: 'toolCall',
  id: 'i1',
  name: 'read',
  input: { path: 'a' },
  output: whole,
  run: { result: whole, rawResult: `${whole}[exit code: 0]`, callId: 'c1' },
  meta: { status: 'completed', at: 1 },
};

test("only a row the core cut says so: the phone's own cut of a whole fold is not one", () => {
  const cutRow = { kind: 'tool', id: 'i1', result: 'a line', remoteOutputTruncated: whole.length };
  const wholeRow = { kind: 'tool', id: 'i2', result: whole };
  const cutThought = { kind: 'thought', id: 'r1', text: 'One more look', remoteOutputTruncated: 9_000 };
  const state = { items: [cutRow, wholeRow, cutThought, { kind: 'thought', id: 'r2', text: 'Short.' }] };
  assert.equal(outputCutByCore(state, 'i1'), true);
  assert.equal(outputCutByCore(state, 'i2'), false);
  assert.equal(outputCutByCore(state, 'r1'), true);
  assert.equal(outputCutByCore(state, 'r2'), false);
});

test('the whole output is fetched from the core by item id, and a stored large field is read as its blob', async () => {
  const calls = [];
  const reader = {
    call: async (method, params) => {
      calls.push([method, params]);
      return {
        items: [
          {
            ...wireItem,
            run: { ...wireItem.run, rawResult: { blob: { digest: 'd1', bytes: 8, mediaType: 'text/plain' } } },
          },
        ],
      };
    },
    readBlob: async (ref) => {
      assert.equal(ref.blob.digest, 'd1', 'the client reads a BlobRef: the stub with its descriptor');
      return new TextEncoder().encode('raw body');
    },
  };
  const output = await readWholeToolOutput(reader, 't1', 'i1');
  assert.deepEqual(calls, [['thread/items/read', { threadId: 't1', itemIds: ['i1'] }]]);
  assert.equal(output.id, 'i1');
  assert.equal(output.result, whole);
  assert.equal(output.rawResult, 'raw body');
});

test('a thought the core cut is read whole the same way', async () => {
  const words = 'One more look at the list. '.repeat(400);
  const reader = {
    call: async () => ({ items: [{ type: 'reasoning', id: 'r1', summary: [], content: [words], meta: { at: 1 } }] }),
    readBlob: async () => assert.fail('no blob is named'),
  };
  assert.deepEqual(await readWholeToolOutput(reader, 't1', 'r1'), { id: 'r1', result: words });
});

for (const [what, rawDigest, reads] of [
  ['the same stored text', 'd1', 1],
  ['different stored texts', 'd2', 2],
]) {
  test(`result and rawResult stored as ${what} take ${reads} blob read(s)`, async () => {
    const stub = (digest) => ({ blob: { digest, bytes: 8, mediaType: 'text/plain' } });
    let count = 0;
    const reader = {
      call: async () => ({
        items: [
          { ...wireItem, output: stub('d1'), run: { ...wireItem.run, result: stub('d1'), rawResult: stub(rawDigest) } },
        ],
      }),
      readBlob: async (ref) => {
        count += 1;
        return new TextEncoder().encode(`body ${ref.blob.digest}`);
      },
    };
    const output = await readWholeToolOutput(reader, 't1', 'i1');
    assert.equal(count, reads);
    assert.equal(output.result, 'body d1');
    assert.equal(output.rawResult, `body ${rawDigest}`);
  });
}

test('a row the core no longer has reads as nothing', async () => {
  assert.equal(await readWholeToolOutput({ call: async () => ({ items: [] }) }, 't1', 'i1'), null);
});
