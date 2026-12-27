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

const { readBackStoredPastes, sentPastedTexts, subscribeStoredPastes } = await import(
  './transcript-attachments.tsx'
);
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
