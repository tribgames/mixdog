import assert from 'node:assert/strict';
import test from 'node:test';
import { setImmediate } from 'node:timers/promises';
import React, { act, useEffect, useRef, useState } from 'react';
import { createRoot } from 'react-dom/client';

import { installTestDom } from './test-support/test-dom.mjs';

installTestDom(null, {
  html: '<!doctype html><html><body></body></html>',
  jsdom: { url: 'https://mixdog.test/' },
  expose: ['navigator', 'Element', 'HTMLElement', 'Node', 'Event'],
});

const {
  createParkedPayloadStore,
  defaultParkedPayloadStore,
  holdPayloadOwner,
  parkedPayloadPreview,
  sweepClosedOwners,
} = await import('./composer-parked-payloads.ts');
const {
  forgetComposerScope,
  parkedPayloadChars,
  rejectComposerSubmissionRecovery,
  retainComposerSubmissionRecovery,
  setParkedPayloadStore,
  stashComposerAttachments,
  takeRejectedComposerSubmissionRecoveries,
  takeStashedComposerAttachments,
  withContentDigest,
} = await import('./composer-draft.ts');
const { enforceRendererCacheBudget, totalBudgetedChars } = await import('./renderer-cache-budget.ts');
const { useComposerAttachments } = await import('./use-composer-attachments.ts');
const { buildSubmissionContent, useComposerSubmission } = await import('./use-composer-submission.ts');
const { minimapRows } = await import('./file-thumbnail-art.tsx');
const { pdfPages } = await import('./attachment-card.tsx');
const { AttachmentChips } = await import('./composer-surfaces.tsx');
const { sha256Hex } = await import('../shared/sha256.ts');

/** One profile's payloads, shared by every store (window) opened on it. `gate` holds every owner listing. */
function memoryBackend({ failPut = false, gate } = {}) {
  const rows = new Map();
  const writes = [];
  let readGate = null;
  return {
    rows,
    /** Every preview and write started so far (and any they started) has finished, and what followed it has run. */
    async settled() {
      for (let seen = -1; seen !== writes.length; ) {
        seen = writes.length;
        await Promise.allSettled(writes);
        await setImmediate();
      }
    },
    track(work) {
      writes.push(work);
      return work;
    },
    /** Holds every read until the returned function is called. */
    holdReads() {
      const held = Promise.withResolvers();
      readGate = held.promise;
      return () => {
        readGate = null;
        held.resolve();
      };
    },
    put(id, owner, data) {
      const write = failPut
        ? Promise.reject(new Error('disk full'))
        : Promise.resolve().then(() => rows.set(id, { owner, data }));
      writes.push(write);
      return write;
    },
    async get(id) {
      if (readGate) await readGate;
      return rows.get(id)?.data;
    },
    has(id) {
      return this.track(Promise.resolve(rows.has(id)));
    },
    async remove(id) {
      rows.delete(id);
    },
    async owners() {
      await gate;
      return [...new Set([...rows.values()].map((row) => row.owner))];
    },
    async removeOwner(owner) {
      for (const [id, row] of [...rows]) if (row.owner === owner) rows.delete(id);
    },
    // The listing the store had before owners were proved closed by their own lock: kept so the race test runs
    // against either shape.
    async sweep(live) {
      await gate;
      for (const [id, row] of [...rows]) if (!live(row.owner)) rows.delete(id);
      return 0;
    },
  };
}

/** Web Locks as one profile's windows share them: a held name refuses `ifAvailable` requests. */
function sharedLocks() {
  const held = new Set();
  return {
    close: (owner) => held.delete(`mixdog-composer-payloads:${owner}`),
    async request(name, optionsOrGrant, maybeGrant) {
      const options = typeof optionsOrGrant === 'function' ? {} : optionsOrGrant;
      const grant = typeof optionsOrGrant === 'function' ? optionsOrGrant : maybeGrant;
      if (held.has(name)) {
        if (options.ifAvailable) return grant(null);
        throw new Error('a queued lock request is not modelled here');
      }
      held.add(name);
      try {
        return await grant({ name });
      } finally {
        held.delete(name);
      }
    },
    query: async () => ({ held: [...held].map((name) => ({ name })) }),
  };
}

// The real preview for text and files; an image's card picture needs a canvas, so it stands in here.
const preview = (attachment) => {
  if (attachment.kind !== 'image') return parkedPayloadPreview(attachment);
  const imageUrl = `data:image/png;base64,card-${attachment.id}`;
  return Promise.resolve({ imageUrl, meta: '', chars: imageUrl.length });
};

function storeOn(backend, owner = 'window-a', makePreview = preview) {
  return createParkedPayloadStore({ backend, owner, preview: (attachment) => backend.track(makePreview(attachment)) });
}

const base64Of = (seed, size) => Buffer.alloc(size, seed).toString('base64');

/** A draft heavy with attachments: three pasted pictures given out of id order, a large paste and a PDF. */
function heavyChips(seed) {
  return [
    {
      id: 3,
      name: `shot-${seed}-c.png`,
      kind: 'image',
      mimeType: 'image/png',
      data: base64Of(`${seed}c`, 300_000),
      token: '',
      chipOnly: true,
    },
    {
      id: 1,
      name: `shot-${seed}-a.png`,
      kind: 'image',
      mimeType: 'image/png',
      data: base64Of(`${seed}a`, 300_000),
      token: '',
      chipOnly: true,
    },
    {
      id: 2,
      name: `shot-${seed}-b.png`,
      kind: 'image',
      mimeType: 'image/png',
      data: base64Of(`${seed}b`, 300_000),
      token: '',
      chipOnly: true,
    },
    {
      id: 4,
      name: 'Pasted text · 4000 lines',
      kind: 'text',
      mimeType: 'text/plain',
      data: Array.from({ length: 4000 }, (_, line) => `const line${line} = '${seed}';`).join('\n'),
      token: '[Pasted text #4 +4000 lines]',
      source: 'paste',
      chipOnly: true,
    },
    {
      id: 5,
      name: 'spec.pdf',
      kind: 'pdf',
      mimeType: 'application/pdf',
      data: base64Of(`%PDF-${seed}`, 200_000),
      token: '[PDF #5: spec.pdf]',
      chipOnly: true,
    },
  ];
}

const payloadBytes = (chips) => chips.reduce((sum, chip) => sum + chip.data.length, 0);

test.afterEach(() => setParkedPayloadStore(null));

test('parked drafts keep descriptors, not payloads: memory does not grow with the number of drafts', async () => {
  const backend = memoryBackend();
  setParkedPayloadStore(storeOn(backend));
  const budgetBefore = totalBudgetedChars();
  const parkDrafts = async (count, prefix) => {
    for (let index = 0; index < count; index += 1) {
      stashComposerAttachments(`${prefix}-${index}`, heavyChips(`${prefix}${index}`));
    }
    await backend.settled();
  };

  await parkDrafts(1, 'one');
  assert.equal(parkedPayloadChars(), 0, 'one parked draft holds no payload in memory');
  const perDraft = totalBudgetedChars() - budgetBefore;
  assert.ok(perDraft < 20_000, `a parked draft costs its descriptors only (${perDraft} chars)`);

  await parkDrafts(8, 'many');
  assert.equal(parkedPayloadChars(), 0, 'nine parked drafts hold no payload in memory');
  assert.ok(totalBudgetedChars() - budgetBefore <= perDraft * 9 + 1_000, 'each further draft adds descriptors only');
  assert.equal(backend.rows.size, 9 * 5, 'every payload was written once');

  forgetComposerScope('one-0');
  for (let index = 0; index < 8; index += 1) forgetComposerScope(`many-${index}`);
  await setImmediate();
  assert.equal(backend.rows.size, 0, 'deleting the sessions removed their payloads');
  assert.equal(totalBudgetedChars(), budgetBefore);
});

test('a parked chip comes back as its card: same name, order, ids, tokens and preview, without its bytes', async () => {
  const backend = memoryBackend();
  setParkedPayloadStore(storeOn(backend));
  const chips = heavyChips('card');
  stashComposerAttachments('card-scope', chips);
  await backend.settled();
  const back = takeStashedComposerAttachments('card-scope');
  const shape = ({ id, name, kind, mimeType, token, chipOnly }) => ({ id, name, kind, mimeType, token, chipOnly });
  assert.deepEqual(back.map(shape), chips.map(shape));
  assert.ok(back.every((chip) => chip.data === '' && chip.parked));
  assert.equal(back[0].parked.preview.imageUrl, 'data:image/png;base64,card-3');
  assert.equal(back[3].parked.preview.meta, '4000 lines');
  assert.equal(back[3].parked.preview.code, true);
  assert.equal(back[4].parked.length, chips[4].data.length);
  assert.equal(backend.rows.size, 5, 'still stored: the draft still exists');
  stashComposerAttachments('card-scope', back);
  forgetComposerScope('card-scope');
  await setImmediate();
  assert.equal(backend.rows.size, 0);
});

test('a text card keeps its minimaps, not its text: bounded however the paste is laid out', async () => {
  const blanks = `\n\n\n${' \n'.repeat(200_000)}# Title\n${' '.repeat(600)}word\n${'\n'.repeat(200_000)}${'x'.repeat(100_000)}`;
  const minified = `${'a=b;'.repeat(250_000)}\n${'\t'.repeat(50_000)}tail`;
  for (const data of [blanks, minified]) {
    const chip = { id: 1, name: 'Pasted text', kind: 'text', mimeType: 'text/plain', data, token: '[Pasted text #1]' };
    const shown = await parkedPayloadPreview(chip);
    assert.deepEqual(shown.minimap, minimapRows(data), 'the card draws the same rows');
    assert.ok(shown.chars < 8_000, `the preview is bounded (${shown.chars} of ${data.length} characters)`);
    assert.equal(shown.text, undefined, 'no text is kept');
  }
});

test('a parked PDF draws the first page its card drew', async () => {
  const backend = memoryBackend();
  setParkedPayloadStore(storeOn(backend, 'window-a', parkedPayloadPreview));
  const data = base64Of('%PDF-page', 4_000);
  const page = 'data:image/png;base64,first-page';
  pdfPages.set(`sha256:${await sha256Hex(data)}`, Promise.resolve(page));
  const chip = withContentDigest({
    id: 7,
    name: 'page.pdf',
    kind: 'pdf',
    mimeType: 'application/pdf',
    data,
    token: '[PDF #7: page.pdf]',
  });
  stashComposerAttachments('pdf-scope', [chip]);
  await backend.settled();
  const [parked] = takeStashedComposerAttachments('pdf-scope');
  assert.equal(parked.data, '');
  const host = document.createElement('div');
  document.body.append(host);
  const root = createRoot(host);
  await act(async () =>
    root.render(
      React.createElement(AttachmentChips, { attachments: [parked], onRemove() {}, onEdit() {}, onError() {} })
    )
  );
  assert.equal(host.querySelector('img.file-page')?.getAttribute('src'), page);
  await act(async () => root.unmount());
  host.remove();
  stashComposerAttachments('pdf-scope', [parked]);
  forgetComposerScope('pdf-scope');
});

/** A composer over the attachments and submission hooks, wired as Composer wires them (a send that met loads is
 *  pressed again once they land). */
async function mountComposer(t, { submit, executeSlash = async () => true, draft: initialDraft = '' }) {
  let current;
  function Harness() {
    const [draft, setDraft] = useState(initialDraft);
    const draftRef = useRef(draft);
    draftRef.current = draft;
    const textarea = useRef(null);
    const historyNavigation = useRef({ index: -1, seed: '' });
    const transitioningRef = useRef(false);
    const loadWait = useRef(null);
    const attachments = useComposerAttachments({
      draftRef,
      setDraft,
      textarea,
      historyNavigation,
      transitioningRef,
      projectScope: '',
      recoveryScope: 'parked-send',
      submissionRecoveryVersion: 0,
      dropTargetRef: useRef(null),
    });
    const submission = useComposerSubmission({
      turnBusy: false,
      commandBusy: false,
      recoveryScope: 'parked-send',
      textarea,
      draftRef,
      attachmentsRef: attachments.attachmentsRef,
      pendingLoads: attachments.pendingLoads,
      deferUntilLoaded(slash, source, way) {
        loadWait.current = { slash, source, way };
      },
      transitioningRef,
      composingRef: useRef(false),
      submittingRef: useRef(false),
      submissionRetryRef: useRef(null),
      mountedRef: useRef(true),
      historyNavigation,
      setDraft,
      setSubmitting() {},
      setSubmissionRecoveryVersion() {},
      clearNotice() {},
      showNotice() {},
      setAttachmentError: attachments.setAttachmentError,
      removeAttachments: attachments.removeAttachments,
      mergeRestoredAttachments: attachments.mergeRestoredAttachments,
      restoredAttachments: attachments.restoredAttachments,
      executeSlash,
      rememberPrompt() {},
      submit,
      abort: async () => ({}),
    });
    useEffect(() => {
      const wait = loadWait.current;
      if (!wait || attachments.pendingLoadCount > 0) return;
      loadWait.current = null;
      void submission.send(wait.slash, wait.source, undefined, wait.way);
    }, [attachments.pendingLoadCount, submission.send]);
    current = { ...attachments, draft, send: submission.send };
    return React.createElement('textarea', { ref: textarea, value: draft, readOnly: true });
  }
  const host = document.createElement('main');
  document.body.append(host);
  const root = createRoot(host);
  t.after(async () => {
    await act(async () => root.unmount());
    host.remove();
  });
  await act(async () => root.render(React.createElement(Harness)));
  return {
    get current() {
      return current;
    },
  };
}

/** Lets every read and what follows it land. */
async function settle(harness, backend) {
  await act(async () => {
    await backend.settled();
    while (harness.current.pendingLoads.current > 0) await setImmediate();
    await setImmediate();
  });
}

/** Returns to a parked scope the way Composer switches identity. */
async function showScope(harness, scope) {
  await act(async () => {
    const parked = takeStashedComposerAttachments(scope);
    harness.current.resetAttachments();
    harness.current.replaceAttachments(parked);
  });
}

const sameBytes = (live, chips) =>
  assert.deepEqual(
    live.map((chip) => [chip.id, chip.data === chips.find((c) => c.id === chip.id).data]),
    chips.map((chip) => [chip.id, true]),
    'every chip has its own bytes, in place'
  );

test('a draft restored from the store sends byte-identical attachments in the same order; the send removes the copies', async (t) => {
  const backend = memoryBackend();
  setParkedPayloadStore(storeOn(backend));
  const sent = [];
  const harness = await mountComposer(t, {
    submit: async (content, options) => {
      sent.push({ content, options });
      return true;
    },
  });
  const chips = heavyChips('send');
  stashComposerAttachments('send-scope', chips);
  await backend.settled();
  assert.equal(parkedPayloadChars(), 0);

  await showScope(harness, 'send-scope');
  await settle(harness, backend);
  sameBytes(harness.current.attachments, chips);
  assert.equal(backend.rows.size, 5, 'read back, the copies stay while the draft exists');

  await act(async () => harness.current.send());
  assert.equal(sent.length, 1);
  const expected = buildSubmissionContent('', chips);
  assert.deepEqual(sent[0].content, expected.content, 'the same parts, bytes and pasteIds, in the same order');
  assert.deepEqual(sent[0].options.pastedImages, expected.pastedImages);
  assert.deepEqual(sent[0].options.pastedTexts, expected.pastedTexts);
  assert.deepEqual(
    sent[0].content.filter((part) => part.type === 'image').map((part) => part.pasteId),
    [3, 1, 2]
  );
  await setImmediate();
  assert.equal(backend.rows.size, 0, 'acknowledged: the copies are gone');
});

test('re-parking a chip read back confirms its stored copy, writes nothing again, then leaves memory', async (t) => {
  const backend = memoryBackend();
  setParkedPayloadStore(storeOn(backend));
  const harness = await mountComposer(t, { submit: async () => true });
  const chips = heavyChips('again');
  stashComposerAttachments('again-scope', chips);
  await backend.settled();
  const stored = new Map(backend.rows);
  await showScope(harness, 'again-scope');
  await settle(harness, backend);
  stashComposerAttachments('again-scope', harness.current.attachmentsRef.current);
  assert.equal(parkedPayloadChars(), payloadBytes(chips), 'the bytes stay until the store confirms its copy');
  await backend.settled();
  assert.equal(parkedPayloadChars(), 0, 'confirmed: they left memory');
  assert.deepEqual(new Map(backend.rows), stored, 'nothing rewritten');
  // The store loses the records outside this window: the next park writes them again before dropping the bytes.
  await showScope(harness, 'again-scope');
  await settle(harness, backend);
  backend.rows.clear();
  stashComposerAttachments('again-scope', harness.current.attachmentsRef.current);
  await backend.settled();
  assert.equal(parkedPayloadChars(), 0);
  assert.equal(backend.rows.size, 5, 'written again');
  await showScope(harness, 'again-scope');
  await settle(harness, backend);
  sameBytes(harness.current.attachments, chips);
  // Clearing the draft removes what it stored.
  await act(async () => harness.current.clearAttachments());
  await setImmediate();
  assert.equal(backend.rows.size, 0);
});

test('history Up and Down before the read lands: the seed comes back with its bytes, nothing is deleted', async (t) => {
  const backend = memoryBackend();
  setParkedPayloadStore(storeOn(backend));
  const sent = [];
  const harness = await mountComposer(t, {
    submit: async (content) => {
      sent.push(content);
      return true;
    },
  });
  const chips = heavyChips('history');
  stashComposerAttachments('history-scope', chips);
  await backend.settled();
  const release = backend.holdReads();
  await showScope(harness, 'history-scope');
  // Up, as useComposerKeyboard does it: the chips on screen become the seed, a history entry replaces them.
  let seed;
  await act(async () => {
    seed = harness.current.attachmentsRef.current.map((attachment) => ({ ...attachment }));
    harness.current.replaceAttachments([]);
  });
  release();
  await settle(harness, backend);
  assert.equal(backend.rows.size, 5, 'a read that found no chip deletes nothing');
  // Down: the seed comes back, and its descriptors are read again.
  await act(async () => harness.current.replaceAttachments(seed));
  await settle(harness, backend);
  sameBytes(harness.current.attachments, chips);
  await act(async () => harness.current.send());
  assert.deepEqual(sent[0], buildSubmissionContent('', chips).content);
});

test('a refused /goal with an attachment waits for it, then hands it back with its bytes', async (t) => {
  const backend = memoryBackend();
  setParkedPayloadStore(storeOn(backend));
  const commands = [];
  const sent = [];
  let harness;
  harness = await mountComposer(t, {
    draft: '/goal ship it',
    executeSlash: async (text) => {
      // What the composer still reads back when the command runs.
      commands.push([text, harness.current.pendingLoads.current]);
      return false;
    },
    submit: async (content) => {
      sent.push(content);
      return true;
    },
  });
  const chips = heavyChips('goal').slice(0, 2);
  stashComposerAttachments('goal-scope', chips);
  await backend.settled();
  const release = backend.holdReads();
  await showScope(harness, 'goal-scope');
  await act(async () => harness.current.send());
  release();
  await settle(harness, backend);
  assert.deepEqual(commands, [['/goal ship it', 0]], 'the command ran once the chips were read back');
  sameBytes(harness.current.attachments, chips);
  assert.equal(backend.rows.size, 2, 'refused: nothing deleted');
  assert.equal(harness.current.draft, '/goal ship it');
});

test('a failed write keeps the payload in memory, and the draft sends as it was', async (t) => {
  const backend = memoryBackend({ failPut: true });
  setParkedPayloadStore(storeOn(backend));
  const sent = [];
  const harness = await mountComposer(t, {
    submit: async (content) => {
      sent.push(content);
      return true;
    },
  });
  const chips = heavyChips('fail');
  stashComposerAttachments('fail-scope', chips);
  await backend.settled();
  assert.equal(parkedPayloadChars(), payloadBytes(chips), 'nothing was dropped');
  assert.equal(backend.rows.size, 0);
  enforceRendererCacheBudget(0);
  await showScope(harness, 'fail-scope');
  await settle(harness, backend);
  sameBytes(harness.current.attachments, chips);
  await act(async () => harness.current.send());
  assert.deepEqual(sent[0], buildSubmissionContent('', chips).content);
});

test('a payload that cannot be read back keeps its chip and blocks the send instead of sending it empty', async (t) => {
  const backend = memoryBackend();
  setParkedPayloadStore(storeOn(backend));
  const sent = [];
  const harness = await mountComposer(t, {
    submit: async (content) => {
      sent.push(content);
      return true;
    },
  });
  stashComposerAttachments('lost-scope', heavyChips('lost').slice(0, 1));
  await backend.settled();
  backend.rows.clear();
  await showScope(harness, 'lost-scope');
  await settle(harness, backend);
  assert.equal(harness.current.attachments.length, 1);
  assert.equal(harness.current.attachments[0].data, '');
  assert.match(harness.current.attachmentError, /could not be read back/);
  await act(async () => harness.current.send());
  assert.equal(sent.length, 0);
  assert.equal(harness.current.attachments.length, 1, 'the chip stays for the user to remove');
});

test('a scope taken back before its write lands deletes that write once it lands', async () => {
  const backend = memoryBackend();
  setParkedPayloadStore(storeOn(backend));
  const chips = heavyChips('early');
  stashComposerAttachments('early-scope', chips);
  const back = takeStashedComposerAttachments('early-scope');
  assert.deepEqual(
    back.map((chip) => chip.data),
    chips.map((chip) => chip.data),
    'still the payloads'
  );
  await backend.settled();
  await setImmediate();
  assert.equal(backend.rows.size, 0);
});

test('a refused submission waiting for its conversation goes to the store; deleting the session removes it', async () => {
  const backend = memoryBackend();
  setParkedPayloadStore(storeOn(backend));
  retainComposerSubmissionRecovery({ id: 'refused-1', scope: 's-refused', text: 'hi', attachments: heavyChips('r1') });
  rejectComposerSubmissionRecovery('refused-1');
  retainComposerSubmissionRecovery({ id: 'refused-2', scope: 'other', text: 'hi', attachments: heavyChips('r2') });
  rejectComposerSubmissionRecovery('refused-2');
  await backend.settled();
  assert.equal(parkedPayloadChars(), 0);
  const [recovery] = takeRejectedComposerSubmissionRecoveries('other');
  assert.ok(recovery.attachments.every((chip) => chip.parked && chip.data === ''));
  assert.equal(backend.rows.size, 10);
  // Deleted (here or in another window, whose `thread/deleted` reaches forgetComposerScope too).
  forgetComposerScope('s-refused');
  await setImmediate();
  assert.equal(backend.rows.size, 5, 'only the deleted session’s copies went');
  assert.deepEqual(takeRejectedComposerSubmissionRecoveries('s-refused'), []);
  stashComposerAttachments('other', recovery.attachments);
  forgetComposerScope('other');
  await setImmediate();
  assert.equal(backend.rows.size, 0);
});

test('two windows: a sweep never deletes a window that took its lock while the sweep ran', async () => {
  const gate = Promise.withResolvers();
  const backend = memoryBackend({ gate: gate.promise });
  const locks = sharedLocks();
  // C parked something, then closed.
  await holdPayloadOwner(locks, 'window-c');
  const leftByC = await storeOn(backend, 'window-c').write('left by C');
  locks.close('window-c');
  // A starts and sweeps; B starts, takes its lock and stores a draft while A's sweep is under way.
  await holdPayloadOwner(locks, 'window-a');
  const sweep = sweepClosedOwners(backend, locks, 'window-a');
  await setImmediate();
  await holdPayloadOwner(locks, 'window-b');
  const ofB = await storeOn(backend, 'window-b').write('draft of B');
  gate.resolve();
  await sweep;
  assert.equal(backend.rows.get(ofB)?.data, 'draft of B', 'the live window keeps its draft');
  assert.equal(backend.rows.has(leftByC), false, 'the closed window’s payload went');
  // A window removes only its own ids.
  const ofA = await storeOn(backend, 'window-a').write('draft of A');
  assert.notEqual(ofA, ofB);
  await storeOn(backend, 'window-a').remove(ofA);
  assert.equal(backend.rows.get(ofB)?.data, 'draft of B');
});

test('the remote surface persists nothing: no store opens, and parked payloads stay in memory', async () => {
  let opened = 0;
  const factory = {
    open() {
      opened += 1;
      throw new Error('must not open');
    },
  };
  const locks = sharedLocks();
  assert.equal(defaultParkedPayloadStore({ remote: true, indexedDB: factory, locks, newOwner: () => 'phone' }), null);
  assert.equal(defaultParkedPayloadStore({ remote: false, indexedDB: undefined, locks, newOwner: () => 'x' }), null);
  assert.equal(opened, 0);

  setParkedPayloadStore(null);
  const chips = heavyChips('phone');
  stashComposerAttachments('phone-scope', chips);
  await setImmediate();
  enforceRendererCacheBudget(0);
  assert.equal(parkedPayloadChars(), payloadBytes(chips), 'kept in memory, never dropped');
  assert.deepEqual(
    takeStashedComposerAttachments('phone-scope').map((chip) => chip.data),
    chips.map((chip) => chip.data)
  );
});
