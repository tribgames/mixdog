// A conversation goes to a window of its own and comes back: what only the window held goes along, once.
import assert from 'node:assert/strict';
import test from 'node:test';
import { act } from 'react';
import { mountConversation } from './test-support/conversation-mount.mjs';

const QUESTION = {
  id: 'question-1',
  kind: 'question',
  tool: 'ask_user',
  toolCallId: 'call-1',
  args: { questions: [{ question: 'Which one?', options: [{ label: 'This' }, { label: 'That' }] }] },
};
const DRAFTS_KEY = 'mixdog.composer-drafts';

const modules = async () => ({
  ...(await import('./conversation-handover.ts')),
  ...(await import('./composer-draft.ts')),
  ...(await import('./reply-quotes.ts')),
  ...(await import('./composer-skill.ts')),
});

/** What the bridge does to a handover: another window gets a copy. */
const overBridge = (handover) => JSON.parse(JSON.stringify(handover));
const collected = async (sessionId) => {
  const { collectConversation } = await modules();
  let handover;
  await act(async () => {
    handover = overBridge(await collectConversation(sessionId));
  });
  return handover;
};
const storedIn = (pane, scope) => new Map(JSON.parse(pane.window.localStorage.getItem(DRAFTS_KEY) ?? '[]')).get(scope);

const pasteLongText = (pane, text) =>
  act(async () => {
    const event = new pane.window.Event('paste', { bubbles: true, cancelable: true });
    Object.defineProperty(event, 'clipboardData', {
      value: {
        items: [{ kind: 'string', type: 'text/plain', getAsFile: () => null }],
        files: [],
        types: ['text/plain'],
        getData: (type) => (type === 'text/plain' ? text : ''),
      },
    });
    pane.input().dispatchEvent(event);
  });

test('the unsent message goes out and back with its caret, chip, quote and skill, and is sent once', async (t) => {
  const pane = await mountConversation(t);
  const { restoreConversation, addReplyQuote, replyQuotesFor, adoptComposerSkill, composerSkillOf } = await modules();
  const chat = { shown: 'sess_out', selected: 'sess_out' };
  const long = 'x'.repeat(1001);
  await pane.show(chat);
  await pane.type('half a sentence');
  await pasteLongText(pane, long);
  await act(async () => {
    addReplyQuote('sess_out', 'the quoted line');
    adoptComposerSkill('sess_out', 'pdf');
    pane.input().setSelectionRange(4, 6);
  });

  const out = await collected('sess_out');
  assert.equal(out.message.attachments.length, 1);
  assert.equal(out.message.attachments[0].data.includes(long), true);
  // The window that gave it away sends and keeps none of it.
  await pane.press();
  assert.equal(pane.submits.length, 0);
  assert.deepEqual(replyQuotesFor('sess_out'), []);
  await pane.close();
  assert.equal(storedIn(pane, 'sess_out'), undefined);

  await act(async () => restoreConversation('sess_out', out));
  await pane.show(chat);
  assert.equal(pane.input().value.startsWith('half a sentence'), true);
  assert.deepEqual([pane.input().selectionStart, pane.input().selectionEnd], [4, 6]);
  assert.deepEqual(replyQuotesFor('sess_out'), ['the quoted line']);
  assert.equal(composerSkillOf('sess_out'), 'pdf');

  let sent;
  pane.host.submit = async (content, options) => {
    sent = JSON.stringify([content, options.pastedTexts]);
    return true;
  };
  await pane.press();
  assert.equal(pane.submits.length, 1);
  assert.equal(sent.includes('the quoted line') && sent.includes(long), true);

  // Sent there, it comes back empty.
  const back = await collected('sess_out');
  await pane.close();
  await act(async () => restoreConversation('sess_out', back));
  await pane.show(chat);
  assert.equal(pane.input().value, '');
  assert.deepEqual(replyQuotesFor('sess_out'), []);
});

test('a drag let go of leaves the composer as it stood', async (t) => {
  const pane = await mountConversation(t);
  const { restoreConversation } = await modules();
  await pane.show({ shown: 'sess_stay', selected: 'sess_stay' });
  await pane.type('stays here');
  const out = await collected('sess_stay');
  await pane.press();
  assert.equal(pane.submits.length, 0);
  await act(async () => restoreConversation('sess_stay', out));
  assert.equal(pane.input().value, 'stays here');
  await pane.press();
  assert.deepEqual(
    pane.submits.map(({ text }) => text),
    ['stays here']
  );
});

test('a send refused while the conversation leaves goes along as unsent, and one accepted does not', async (t) => {
  const pane = await mountConversation(t);
  const { restoreConversation } = await modules();
  const chat = { shown: 'sess_refused', selected: 'sess_refused' };
  await pane.show(chat);
  const answer = Promise.withResolvers();
  pane.host.submit = () => answer.promise;
  await pane.type('on its way');
  await pane.press();
  assert.equal(pane.input().value, '');
  const { collectConversation } = await modules();
  const leaving = collectConversation('sess_refused');
  await act(async () => answer.reject(new Error('refused')));
  let out;
  await act(async () => {
    out = overBridge(await leaving);
  });
  await pane.close();
  assert.deepEqual([out.message.text, ...out.refused.map(({ text }) => text)].filter(Boolean), ['on its way']);
  await act(async () => restoreConversation('sess_refused', out));
  await pane.show(chat);
  assert.equal(pane.input().value, 'on its way');

  pane.host.submit = async () => true;
  await pane.press();
  const after = await collected('sess_refused');
  assert.equal(after.message.text, '');
  assert.deepEqual(after.refused, []);
});

test('an answer begun goes along to the question as it stands open there', async (t) => {
  const pane = await mountConversation(t, { rows: true });
  const { restoreConversation } = await modules();
  const items = [
    { kind: 'user', id: 'u-ask', text: 'ask me' },
    { kind: 'tool', id: 't-ask', callId: 'call-1', name: 'ask_user', args: QUESTION.args, status: 'running' },
  ];
  const chat = { shown: 'sess_ask', selected: 'sess_ask', lane: { items, toolApproval: QUESTION, busy: true } };
  await pane.show(chat);
  await pane.frame();
  const field = () => pane.document.querySelector('.question-other input');
  const typeAnswer = (value) =>
    act(async () => {
      const element = field();
      Object.getOwnPropertyDescriptor(Object.getPrototypeOf(element), 'value').set.call(element, value);
      element.dispatchEvent(new pane.window.Event('input', { bubbles: true }));
    });
  await typeAnswer('neither, rather');
  const out = await collected('sess_ask');
  assert.equal(out.parts.length, 1);
  await pane.close();
  await act(async () => restoreConversation('sess_ask', out));
  await pane.show(chat);
  await pane.frame();
  assert.equal(field().value, 'neither, rather');
});

test('a window that ended by itself leaves what it stored, and nothing it gave away', async (t) => {
  const pane = await mountConversation(t);
  const { restoreConversation } = await modules();
  const chat = { shown: 'sess_gone', selected: 'sess_gone' };
  await pane.show(chat);
  await pane.type('first words');
  await collected('sess_gone');
  await pane.close();
  pane.window.localStorage.setItem(DRAFTS_KEY, JSON.stringify([['sess_gone', 'words typed there']]));
  await act(async () => restoreConversation('sess_gone', {}));
  await pane.show(chat);
  assert.equal(pane.input().value, 'words typed there');
});

test('two windows store their drafts beside each other', async (t) => {
  const pane = await mountConversation(t);
  const main = await import('./composer-draft.ts');
  const own = await import('./composer-draft.ts?window=own');
  main.stashComposerDraft('sess_main', 'typed in main');
  main.stashComposerDraft('sess_moved', 'written before the move');
  main.persistComposerDrafts();
  own.stashedComposerDraft('sess_moved');
  main.lendComposerScope('sess_moved');
  own.reclaimComposerScope('sess_moved', true);
  own.stashComposerDraft('sess_moved', 'typed in its window');
  own.persistComposerDrafts();
  main.stashComposerDraft('sess_main', 'typed on in main');
  main.persistComposerDrafts();
  assert.equal(storedIn(pane, 'sess_moved'), 'typed in its window');
  assert.equal(storedIn(pane, 'sess_main'), 'typed on in main');

  // Back with nothing unsent: the stored text of before the return is no draft any more.
  own.lendComposerScope('sess_moved');
  main.reclaimComposerScope('sess_moved', true);
  main.stashComposerDraft('sess_moved', '');
  main.persistComposerDrafts();
  own.persistComposerDrafts();
  assert.equal(storedIn(pane, 'sess_moved'), undefined);
  assert.equal(storedIn(pane, 'sess_main'), 'typed on in main');
});

test('a chip goes with the payload it still waits for, and one whose payload is lost does not', async () => {
  const { carriedChip } = await import('./composer-handover.ts');
  const { readParkedPayload, setParkedPayloadStore } = await modules();
  assert.equal(typeof readParkedPayload, 'function');
  const chip = { id: 'a', name: 'a.png', mimeType: 'image/png', kind: 'image', data: '' };
  setParkedPayloadStore({ read: async (id) => (id === 'kept' ? 'AAAA' : Promise.reject(new Error('gone'))) });
  try {
    const parked = (id) => ({ ...chip, parked: { id, length: 4, preview: { chars: 0 } } });
    assert.equal((await carriedChip(parked('kept'))).data, 'AAAA');
    assert.equal((await carriedChip(parked('kept'))).parked, undefined);
    assert.equal(await carriedChip(parked('lost')), null);
    const original = Promise.withResolvers();
    const waiting = carriedChip({ ...chip, data: 'small', pendingOriginal: original.promise });
    original.resolve({ originalRef: 'ref-1' });
    const carried = await waiting;
    assert.equal(carried.originalRef, 'ref-1');
    assert.deepEqual(JSON.parse(JSON.stringify(carried)), carried);
  } finally {
    setParkedPayloadStore(null);
  }
});
