// The visualize state the host sends the core (`host/state/set{key:'visualize'}`) is one atomic value (a snapshot replaces
// the core's whole map), without pictures and sources, and no call passes its inbound frame (maxInboundFrameBytes, 262144)
// even for sessions filled to every cap of the host: 8 tabs, 3 panes, 20 versions of 20 turns, 20 problems, 120 annotations,
// 60 KiB thumbnails, 512 KiB inline sources, 50 history items.
import assert from 'node:assert/strict';
import test from 'node:test';
import { createVisualizeHost } from './visualize.ts';

const MAX_INBOUND_FRAME_BYTES = 262_144;

const fullTab = (id) => ({
  id,
  label: `tab ${id} ${'l'.repeat(80)}`,
  remoteLabel: `tab ${id} ${'l'.repeat(80)}`,
  revision: 7,
  cwd: 'C:\\Users\\someone\\projects\\a-long-project-name\\subfolder',
  thumbnail: `data:image/png;base64,${'A'.repeat(80 * 1024)}`,
  thumbnailVersion: 3,
  versions: Array.from({ length: 20 }, (_, n) => ({
    n: n + 1,
    at: 1_700_000_000_000 + n,
    turns: Array.from({ length: 20 }, (_, t) => ({ since: 1_700_000_000_000 + t, end: 1_700_000_000_500 + t })),
  })),
  problems: Array.from({ length: 20 }, () => ({
    kind: 'asset-failed',
    message: 'm'.repeat(300),
    source: 's'.repeat(200),
    line: 12,
    count: 3,
    pane: 0,
  })),
  annotations: Array.from({ length: 120 }, (_, n) => ({
    id: `a${n}`,
    selector: 's'.repeat(500),
    label: 'l'.repeat(120),
  })),
  restoreAssets: Array.from({ length: 50 }, (_, n) => `assets/file-${n}.png`),
  panes: Array.from({ length: 3 }, (_, n) => ({
    kind: n === 0 ? 'inline' : 'pdf',
    label: `pane ${n}`,
    target: `docs/target-${n}.pdf`,
    path: `C:\\Users\\someone\\projects\\a-long-project-name\\subfolder\\docs\\target-${n}.pdf`,
    remoteTarget: `docs/target-${n}.pdf`,
    root: 'C:\\Users\\someone\\projects\\a-long-project-name',
    ...(n === 0 ? { inline: { kind: 'mermaid', source: 'x'.repeat(512 * 1024), title: 'T' } } : {}),
  })),
});
const fullSession = (sessionId) => ({
  sessionId,
  active: 'v1',
  tabs: Array.from({ length: 8 }, (_, n) => fullTab(`v${n}`)),
  history: Array.from({ length: 50 }, (_, n) => ({
    id: `h${n}`,
    label: `history item ${n}`,
    kind: 'mermaid',
    versions: 2,
    at: 1_700_000_000_000,
    open: n < 8,
  })),
});

/** A core: blob/put stages chunks; host/state/set expands a {$blobRef, as:'text'} value as the app server does and folds it. */
function blobCore(states) {
  const staged = new Map();
  const log = [];
  const folded = [];
  const connection = {
    request: async (method, params) => {
      const bytes = Buffer.byteLength(JSON.stringify({ id: 1, method, params }));
      assert.ok(bytes <= MAX_INBOUND_FRAME_BYTES, `${method}: ${bytes} bytes`);
      log.push(method);
      if (method === 'blob/put') {
        const parts = staged.get(params.digest) ?? [];
        parts.push(Buffer.from(params.bytesB64, 'base64'));
        staged.set(params.digest, parts);
      } else {
        const { value } = params;
        folded.push(value.$blobRef ? JSON.parse(Buffer.concat(staged.get(value.$blobRef)).toString('utf8')) : value);
      }
      return {};
    },
    notify() {},
    sendBinary() {},
    handleRequest() {},
    handleNotification() {},
    servedMethods: () => [],
    onClose() {},
  };
  const failures = [];
  const host = createVisualizeHost(
    connection,
    () => ({ execute: async () => null, snapshot: () => states }),
    (error) => failures.push(error)
  );
  return { host, log, folded, failures };
}

test('a snapshot of any size is one atomic value: over the frame budget it is uploaded and named, never refused', async () => {
  const states = Array.from({ length: 60 }, (_, n) => fullSession(`s${n}`));
  const { host, log, folded, failures } = blobCore(states);
  host.start();
  while (!folded.length && !failures.length) await new Promise((resolve) => setImmediate(resolve));
  assert.deepEqual(failures, []);
  assert.ok(log.filter((method) => method === 'blob/put').length > 1, 'uploaded in chunks');
  assert.equal(log.filter((method) => method === 'host/state/set').length, 1, 'one call applies the whole snapshot');
  assert.equal(folded[0].length, 60);
  assert.deepEqual(
    folded[0].map((state) => state.sessionId),
    states.map((state) => state.sessionId)
  );
});

test('a change published while a snapshot uploads is applied after it, not overwritten by it', async () => {
  const states = Array.from({ length: 60 }, (_, n) => fullSession(`s${n}`));
  const { host, folded } = blobCore(states);
  host.start();
  await host.publish({ sessionId: 's5', state: fullSession('s5'), reveal: true, tab: 'v1' });
  assert.equal(folded.length, 2);
  assert.ok(Array.isArray(folded[0]), 'the snapshot first');
  assert.equal(folded[1].sessionId, 's5', 'then the live change');
});

test('a capture over the frame budget goes ahead of its result as a blob', async () => {
  const png = Buffer.alloc(900_000, 7);
  const calls = [];
  let serve;
  const connection = {
    request: async (method, params) => calls.push([method, Buffer.byteLength(JSON.stringify(params))]),
    handleRequest: (_method, handler) => {
      serve = handler;
    },
  };
  const capture = (bytes) => ({ text: 'Captured', image: { mimeType: 'image/png', data: bytes.toString('base64') } });
  let result = capture(png);
  createVisualizeHost(
    connection,
    () => ({ execute: async () => result, snapshot: () => [] }),
    () => {}
  );
  const command = { sessionId: 's1', cwd: '/p', action: 'capture' };
  const { text, image } = await serve(command);
  assert.equal(text, 'Captured');
  assert.deepEqual([image.mimeType, image.data, image.blob.size], ['image/png', undefined, png.length]);
  assert.ok(
    calls.length > 1 && calls.every(([method, bytes]) => method === 'blob/put' && bytes < MAX_INBOUND_FRAME_BYTES)
  );
  result = capture(png.subarray(0, 3000));
  assert.deepEqual(await serve(command), result);
});
