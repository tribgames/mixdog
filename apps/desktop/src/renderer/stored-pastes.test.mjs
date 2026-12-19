import assert from 'node:assert/strict';
import test from 'node:test';
import { installTestDom } from './test-support/test-dom.mjs';

const { restore } = installTestDom(null, {
  html: '<!doctype html><body></body>',
  expose: ['navigator', 'Node', 'Element', 'HTMLElement'],
});
test.after(() => restore());
window.mixdogDesktop = {
  readSessionAttachment: async (session, id) => ({
    dataUrl: `data:text/plain;base64,${Buffer.from(`${id} of ${session}`).toString('base64')}`,
  }),
};

const { readBackStoredPastes, sentPastedTexts, subscribeStoredPastes, useSentPastedTexts } = await import(
  './transcript-attachments.tsx'
);
const { default: React, act } = await import('react');
const { createRoot } = await import('react-dom/client');
const { _runIdleReclaimForTest } = await import('./idle-reclaim.ts');
const { deleteSessionImagePreviews } = await import('./image-preview-store.ts');

const turn = () => new Promise((resolve) => setImmediate(resolve));
const pasteOf = (id) => ({ ...message, id: `row-${id}`, attachments: [{ id, name: 'Pasted text', kind: 'text' }] });

/** The host's reads held until `settle(id)`: those started, and the most running at once. */
function heldReads() {
  const previous = window.mixdogDesktop.readSessionAttachment;
  const waiting = new Map();
  const first = Promise.withResolvers();
  const state = { started: 0, running: 0, most: 0 };
  window.mixdogDesktop.readSessionAttachment = (session, id) =>
    new Promise((resolve) => {
      first.resolve();
      state.started += 1;
      state.running += 1;
      state.most = Math.max(state.most, state.running);
      waiting.set(id, () => {
        state.running -= 1;
        resolve({ dataUrl: `data:text/plain;base64,${Buffer.from(`${id} of ${session}`).toString('base64')}` });
      });
    });
  return {
    state,
    started: first.promise,
    settle: (id) => {
      const done = waiting.get(id);
      waiting.delete(id);
      done?.();
    },
    settleAll: () => {
      for (const done of [...waiting.values()]) done();
      waiting.clear();
    },
    restore: () => {
      window.mixdogDesktop.readSessionAttachment = previous;
    },
  };
}

const message = {
  kind: 'user',
  id: 'not-sent-this-run',
  text: 'see [Pasted text #1 +2 lines]',
  attachments: [{ id: 'paste', name: 'Pasted text', kind: 'text' }],
};
const holds = (session) => sentPastedTexts(message, session)[0] !== undefined;

/** A row of `session` reads its stored paste back; resolves once it shows, with the row's unmount. */
function readBack(session) {
  return new Promise((resolve) => {
    let release;
    const off = subscribeStoredPastes(() => {
      if (!holds(session)) return;
      off();
      resolve(release);
    });
    release = readBackStoredPastes(session, 'paste');
  });
}

async function openAndClose(prefix, count) {
  for (let index = 0; index < count; index += 1) (await readBack(`${prefix}-${index}`))();
}

test('the stored pastes of closed conversations are let go past the cap, the newest kept', async () => {
  await openAndClose('closed', 100);
  const kept = Array.from({ length: 100 }, (_, index) => `closed-${index}`).filter(holds);
  assert.ok(kept.length <= 64, `${kept.length} closed conversations still hold their pastes`);
  assert.ok(holds('closed-99'), 'the conversation closed last keeps its paste for a return');
});

test('a conversation still read keeps its stored paste however many others close', async () => {
  const release = await readBack('open');
  await openAndClose('passing', 100);
  assert.equal(sentPastedTexts(message, 'open')[0], 'paste of open');
  _runIdleReclaimForTest();
  assert.equal(holds('open'), true);
  assert.equal(holds('passing-99'), false, 'idle releases a paste with no readers');
  release();
});

test('deletion drops stored pastes and ignores a read that finishes after the session is gone', async () => {
  (await readBack('deleted'))();
  const pending = heldReads();
  const release = readBackStoredPastes('deleted', 'later');
  try {
    await pending.started;
    deleteSessionImagePreviews('deleted');
    pending.settle('later');
    await turn();
    assert.equal(holds('deleted'), false);
    assert.equal(sentPastedTexts(pasteOf('later'), 'deleted')[0], undefined);
  } finally {
    release();
    pending.restore();
  }
});

test('a find closing lets go of the pastes it read past the cap while a row of the session stays mounted', async () => {
  const session = 'find-closes';
  const releaseRow = await readBack(session);
  const ids = Array.from({ length: 100 }, (_, index) => `found-${index}`);
  let releaseFind;
  await new Promise((resolve) => {
    let arrived = 0;
    const off = subscribeStoredPastes(() => {
      arrived += 1;
      if (arrived < ids.length) return;
      off();
      resolve();
    });
    releaseFind = readBackStoredPastes(session, ids.join(','));
  });
  assert.equal(ids.filter((id) => sentPastedTexts(pasteOf(id), session)[0] !== undefined).length, 100);
  releaseFind();
  await turn();
  const kept = ids.filter((id) => sentPastedTexts(pasteOf(id), session)[0] !== undefined).length;
  assert.ok(kept <= 64, `${kept} of the find's pastes are still kept`);
  assert.equal(sentPastedTexts(message, session)[0], `paste of ${session}`, 'the mounted row keeps its own');
  releaseRow();
});

test('reads overlap by their stored size: a stalled read holds only its share, one larger than the budget runs alone', async () => {
  const { RENDERER_CACHE_BUDGET_CHARS } = await import('./renderer-cache-budget.ts');
  const reads = heldReads();
  const releases = [];
  try {
    releases.push(readBackStoredPastes('by-bytes', 'stall:100,b:100,c:100'));
    await turn();
    assert.equal(reads.state.started, 3, 'small reads are asked for together');
    reads.settle('b');
    reads.settle('c');
    await turn();
    assert.equal(sentPastedTexts(pasteOf('c'), 'by-bytes')[0], 'c of by-bytes', 'a stalled read keeps no other back');
    releases.push(readBackStoredPastes('by-bytes', `big:${RENDERER_CACHE_BUDGET_CHARS},d:10`));
    await turn();
    assert.equal(reads.state.started, 3, 'a read larger than the budget waits for the reads in flight');
    reads.settle('stall');
    await turn();
    assert.deepEqual([reads.state.started, reads.state.running], [4, 1], 'it runs alone');
    reads.settle('big');
    await turn();
    assert.equal(reads.state.started, 5, 'the next read follows it');
  } finally {
    reads.settleAll();
    for (const release of releases) release?.();
    reads.restore();
  }
});

test('pastes of unknown size are read one at a time, and a dropped read is neither asked for nor decoded', async () => {
  const reads = heldReads();
  const Decoder = globalThis.TextDecoder;
  let decoded = 0;
  globalThis.TextDecoder = class extends Decoder {
    decode(...args) {
      decoded += 1;
      return super.decode(...args);
    }
  };
  try {
    const ids = Array.from({ length: 20 }, (_, index) => `many-${index}`);
    const release = readBackStoredPastes('one-at-a-time', ids.join(','));
    await turn();
    assert.equal(reads.state.most, 1);
    for (const id of ids.slice(0, 6)) {
      reads.settle(id);
      await turn();
    }
    assert.equal(reads.state.most, 1, 'never more than one read at once');
    assert.equal(decoded, 6);
    const started = reads.state.started;
    release();
    reads.settleAll();
    await turn();
    assert.equal(decoded, 6, 'the read in flight when dropped is not decoded');
    assert.equal(reads.state.started, started, 'the reads still queued are not asked for');
    // Dropped in the same turn it was asked for, behind another reader's read: never asked for.
    const first = readBackStoredPastes('one-at-a-time', 'ahead');
    readBackStoredPastes('one-at-a-time', 'behind')();
    reads.settle('ahead');
    await turn();
    await turn();
    assert.deepEqual([reads.state.started, decoded], [started + 1, 7], 'only the read kept is asked for');
    first();
    // Dropped at once with nothing ahead of it: no host call begins after the drop.
    const drop = readBackStoredPastes('one-at-a-time', 'solo');
    const atDrop = reads.state.started;
    drop();
    await turn();
    assert.equal(reads.state.started, atDrop, 'no host call begins after the drop');
    reads.settleAll();
    await turn();
    assert.equal(decoded, 7);
  } finally {
    globalThis.TextDecoder = Decoder;
    reads.restore();
  }
});

test('a paste arriving re-renders the row that shows it, not every row', async () => {
  const reads = heldReads();
  const host = document.createElement('div');
  document.body.append(host);
  const root = createRoot(host);
  const renders = { a: 0, b: 0 };
  function Row({ id }) {
    renders[id] += 1;
    const { texts } = useSentPastedTexts(pasteOf(`row-paste-${id}`), 'per-row');
    return React.createElement('p', null, texts[0] ?? '');
  }
  try {
    await act(async () =>
      root.render(
        React.createElement('div', null, React.createElement(Row, { id: 'a' }), React.createElement(Row, { id: 'b' }))
      )
    );
    const before = { ...renders };
    await act(async () => {
      reads.settle('row-paste-a');
      await turn();
    });
    assert.equal(renders.a, before.a + 1, 'the row whose paste arrived draws it');
    assert.equal(renders.b, before.b, 'the other row is not told');
    assert.ok(host.textContent.includes('row-paste-a of per-row'));
  } finally {
    await act(async () => root.unmount());
    host.remove();
    reads.settleAll();
    reads.restore();
  }
});
