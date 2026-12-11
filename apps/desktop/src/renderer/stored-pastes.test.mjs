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

const { readBackStoredPastes, sentPastedTexts, subscribeStoredPastes } = await import('./transcript-attachments.tsx');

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
  release();
});
