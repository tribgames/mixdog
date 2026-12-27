import assert from 'node:assert/strict';
import test from 'node:test';
import { adapter } from './remote-protocol-files.ts';

test("a project's page and its files are asked for as the file's preview, under its one-file permission when it has one", async () => {
  const sent = [];
  const host = {
    client: () => ({
      call: async (method, params) => {
        sent.push([method, params]);
        return { kind: 'html' };
      },
    }),
  };
  const { previewProjectPage, previewProjectPageFiles } = adapter.calls;
  assert.deepEqual(await previewProjectPage(['C:/p', 'a.html', null, { first: 5, known: 'live:a' }], host), {
    kind: 'html',
  });
  await previewProjectPageFiles(['C:/p', 'a.html', 'token', [{ rel: 'a.css', most: 9 }], 64], host);
  const file = { root: 'C:/p', rel: 'a.html', nodeErrors: true };
  assert.deepEqual(sent, [
    ['projectFs/previewFile', { ...file, page: { first: 5, known: 'live:a' } }],
    [
      'projectFs/previewFile',
      { ...file, accessToken: 'token', page: { assets: [{ rel: 'a.css', most: 9 }], room: 64 } },
    ],
  ]);
});
