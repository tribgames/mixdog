import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import test from 'node:test';
import { JSDOM } from 'jsdom';
import { createRemotePageCache } from './remote-file-preview.ts';
import { withPhoneApi } from './test-support/phone-api-rig.mjs';

test('a host without the visualize flag reads as having no tabs and gets no calls', async () => {
  await withPhoneApi({}, async ({ ctx, api, calls }) => {
    ctx.peerVisualize = false;
    assert.deepEqual(await api.visualizeState(), []);
    await assert.rejects(api.visualizeCommand({ sessionId: 's1', tabId: 'v1', action: 'activate' }), /does not serve/);
    await assert.rejects(api.visualizePaneSource('s1', 'v1', 0), /does not serve/);
    assert.deepEqual(calls, [], 'nothing reached the adapter for an older host');
  });
});

test('a visualize host serves state and commands, and listening registers the visualize lane', async () => {
  const command = { sessionId: 's1', tabId: 'v2', action: 'close' };
  await withPhoneApi(
    { visualizeState: () => [{ sessionId: 's1', tabs: [], active: null }], visualizeCommand: () => null },
    async ({ ctx, api, calls }) => {
      ctx.peerVisualize = true;
      const off = api.onVisualizeChanged(() => {});
      assert.equal(ctx.visualizeListeners.size, 1);
      assert.deepEqual([...ctx.activeLanes], ['visualize'], 'listening registers the visualize lane');
      assert.deepEqual(await api.visualizeState(), [{ sessionId: 's1', tabs: [], active: null }]);
      await api.visualizeCommand(command);
      assert.deepEqual(calls, [
        { method: 'visualizeState', params: [{ deferInline: true }] },
        { method: 'visualizeCommand', params: [command] },
      ]);
      off();
      assert.equal(ctx.visualizeListeners.size, 0);
      assert.deepEqual([...ctx.activeLanes], [], 'the last listener releases the lane');
    }
  );
});

const page = (body) => `<!doctype html><html><head></head><body>${body}</body></html>`;
const pageId = (scope, html) => `${scope}:${createHash('sha256').update(html).digest('hex')}`;

async function withPageHost(t, body) {
  globalThis.DOMParser = new JSDOM('').window.DOMParser;
  t.after(() => {
    delete globalThis.DOMParser;
  });
  let meta = null;
  let bytes = '';
  await withPhoneApi(
    {
      visualizePaneFile: () => meta,
      visualizePaneRange: () => ({
        data: Buffer.from(bytes).toString('base64'),
        mime: 'text/html',
        offset: 0,
        size: bytes.length,
        mtimeMs: 1,
      }),
    },
    async ({ ctx, api, calls }) => {
      ctx.peerVisualize = true;
      let pairing = 'pairing-a';
      ctx.visualizePages = createRemotePageCache(() => pairing);
      // Size and mtime never change here: only the content identity tells pages apart.
      const serve = async (contentId, read) => {
        const before = calls.length;
        meta = {
          kind: 'html',
          mime: 'text/html',
          size: 60,
          mtimeMs: 1,
          rel: 'page.html',
          ...(contentId ? { contentId } : {}),
        };
        bytes = read ?? '';
        const source = await api.visualizePaneSource('s1', 'v5', 0);
        return { ...source, calls: calls.length - before };
      };
      await body({ ctx, serve, setPairing: (next) => (pairing = next) });
    }
  );
}

test('a page with a new content identity is read again though its size and mtime are unchanged', async (t) => {
  await withPageHost(t, async ({ serve }) => {
    await serve(pageId('live', page('one')), page('one'));
    assert.match((await serve(pageId('live', page('two')), page('two'))).srcdoc, /two/);
  });
});

test('a page without a host identity, or whose bytes are not the hashed ones, is never kept', async (t) => {
  await withPageHost(t, async ({ serve }) => {
    assert.equal((await serve(undefined, page('one'))).calls, 2);
    assert.equal((await serve(undefined, page('one'))).calls, 2);
    assert.match((await serve(pageId('live', page('xyz')), page('abc'))).srcdoc, /abc/);
    assert.match((await serve(pageId('live', page('xyz')), page('xyz'))).srcdoc, /xyz/);
  });
});

test('another pairing, or none, reuses no cached page', async (t) => {
  await withPageHost(t, async ({ ctx, serve, setPairing }) => {
    const old = () => serve(pageId('v1', page('old')), page('old'));
    await old();
    setPairing('pairing-b');
    assert.equal((await old()).calls, 2);
    ctx.visualizePages.clear();
    assert.equal((await old()).calls, 2);
    setPairing(null);
    assert.equal((await old()).calls, 2);
    assert.equal((await old()).calls, 2);
  });
});
