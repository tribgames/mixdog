import assert from 'node:assert/strict';
import { mkdtempSync, readdirSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import test from 'node:test';
import { main } from './update-credits.mjs';

const answering =
  (body, status = 200) =>
  async () =>
    new Response(body, { status });

async function run(t, get) {
  const directory = mkdtempSync(join(tmpdir(), 'mixdog-credits-'));
  t.after(() => rmSync(directory, { recursive: true, force: true }));
  t.mock.method(console, 'log', () => {});
  t.mock.method(console, 'warn', () => {});
  const file = join(directory, 'credits.json');
  writeFileSync(file, 'the previous file');
  await main({ get, file });
  return { text: readFileSync(file, 'utf8'), files: readdirSync(directory) };
}

test('the published list is written, with logins alone', async (t) => {
  const body = { v: 1, sponsors: ['a-1', 'A-1', '-x', 'x/y', '', 'b'], contributors: ['c[bot]', 'd'] };
  const { text } = await run(t, answering(JSON.stringify(body)));
  assert.deepEqual(JSON.parse(text), { sponsors: ['a-1', 'b'], contributors: ['d'] });
});

test('a bad answer or none leaves the file as it was', async (t) => {
  const good = { v: 1, sponsors: [], contributors: [] };
  const cases = {
    offline: async () => {
      throw new Error('fetch failed');
    },
    'not found': answering('Not found', 404),
    'another version': answering(JSON.stringify({ ...good, v: 2 })),
    'a list is missing': answering(JSON.stringify({ v: 1, sponsors: [] })),
    'no JSON': answering('<html>'),
    'too large': answering(JSON.stringify({ ...good, x: 'x'.repeat(64 * 1024) })),
  };
  for (const [name, get] of Object.entries(cases)) {
    await t.test(name, async (t) => {
      assert.deepEqual(await run(t, get), { text: 'the previous file', files: ['credits.json'] });
    });
  }
});
