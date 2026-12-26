// A conversation goes to a window of its own and comes back: what only the window held goes along, once.
import assert from 'node:assert/strict';
import test from 'node:test';
import { act } from 'react';
import { collected, modules, never, reopened, until } from './test-support/conversation-handover.mjs';
import { mountConversation } from './test-support/conversation-mount.mjs';

const QUESTION = {
  id: 'question-1',
  kind: 'question',
  tool: 'ask_user',
  toolCallId: 'call-1',
  args: { questions: [{ question: 'Which one?', options: [{ label: 'This' }, { label: 'That' }] }] },
};
const DRAFTS_KEY = 'mixdog.composer-drafts';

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

test('a send without an answer is asked for where the conversation arrives, and a refusal brings it all back there', async (t) => {
  const pane = await mountConversation(t);
  const { addReplyQuote, replyQuotesFor, adoptComposerSkill, composerSkillOf } = await modules();
  const chat = { shown: 'sess_sending', selected: 'sess_sending' };
  await pane.show(chat);
  pane.host.submit = never;
  await act(async () => {
    addReplyQuote('sess_sending', 'the quoted line');
    adoptComposerSkill('sess_sending', 'pdf');
  });
  await pane.type('on its way');
  await pane.press();
  assert.equal(pane.input().value, '');

  const out = await collected('sess_sending');
  assert.equal(out.message.text, '');
  assert.equal(out.skill, '');
  const answer = Promise.withResolvers();
  const sent = [];
  pane.window.mixdogDesktop.submitToSession = (sessionId, content, options) => {
    sent.push({ sessionId, content, id: options.id });
    return answer.promise;
  };
  await reopened(pane, chat, out);
  assert.deepEqual([sent.length, sent[0].id], [1, pane.submits[0].options.id]);
  assert.equal(JSON.stringify(sent[0].content).includes('on its way'), true);
  assert.equal(pane.document.body.textContent.includes('on its way'), true, 'its bubble stands');
  assert.equal(pane.input().value, '');

  await act(async () => answer.reject(new Error('refused')));
  await until(() => pane.input().value === 'on its way');
  assert.deepEqual(replyQuotesFor('sess_sending'), ['the quoted line']);
  assert.equal(composerSkillOf('sess_sending'), 'pdf');
});

test('a send answered while the conversation is on its way is not in the draft again', async (t) => {
  const pane = await mountConversation(t);
  const chat = { shown: 'sess_sent', selected: 'sess_sent' };
  await pane.show(chat);
  pane.host.submit = never;
  await pane.type('it went out');
  await pane.press();
  await reopened(pane, chat, await collected('sess_sent'));
  assert.equal(pane.sessionSubmits.length, 1);
  const after = await collected('sess_sent');
  assert.deepEqual([after.message.text, after.refused, after.sending], ['', [], []]);
});

test('a message not sent behind a running turn keeps its bubble and its Send again', async (t) => {
  const pane = await mountConversation(t, { rows: true });
  const chat = { shown: 'sess_steer', selected: 'sess_steer', lane: { busy: true, turnId: 'turn-1' } };
  await pane.show(chat);
  await pane.frame();
  pane.host.submit = async () => false;
  await pane.type('one more thing');
  await pane.press();
  await pane.frame();
  assert.ok(pane.button('Send again'));
  await reopened(pane, chat, await collected('sess_steer'));
  await pane.frame();
  assert.equal(pane.document.body.textContent.includes('one more thing'), true);
  pane.host.submit = async () => true;
  await pane.click(pane.button('Send again'));
  assert.deepEqual(
    pane.submits.map(({ text }) => text),
    ['one more thing', 'one more thing']
  );
  assert.equal(new Set(pane.submits.map(({ options }) => options.id)).size, 1);
});

test('a prompt an undo handed back beside a draft is offered in the other window, and there alone', async (t) => {
  await mountConversation(t);
  const { restoreConversation } = await modules();
  const { sessionUndoState, updateSessionUndo } = await import('./message-undo.tsx');
  const offer = { opId: 'undo-1', record: { text: 'the prompt undone' } };
  updateSessionUndo('sess_undo', { offer });
  const out = await collected('sess_undo');
  assert.equal(sessionUndoState('sess_undo').offer, undefined);
  await act(async () => restoreConversation('sess_undo', out));
  assert.deepEqual(sessionUndoState('sess_undo').offer, offer);
});

test('a draft sent from its own window does not come back with that window’s sudden end', async (t) => {
  const pane = await mountConversation(t);
  const { restoreConversation, spendHandover } = await modules();
  const chat = { shown: 'sess_crash', selected: 'sess_crash' };
  await pane.show(chat);
  await pane.type('written before');
  const out = await collected('sess_crash');
  await reopened(pane, chat, out);
  assert.equal(pane.input().value, 'written before', 'nothing was sent of it');
  const again = await collected('sess_crash');
  await pane.close();
  spendHandover(again.id);
  await act(async () => restoreConversation('sess_crash', again));
  await pane.show(chat);
  assert.equal(pane.input().value, '');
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

test('the work the reader opened stands open in the other window, and folded here once it was folded there', async (t) => {
  const pane = await mountConversation(t, { rows: true });
  const { restoreConversation } = await modules();
  const { openedWorkOf, setOpenedWork } = await import('./working-line.ts');
  const items = [
    { kind: 'user', id: 'u-work', text: 'look' },
    { kind: 'tool', id: 't-0', callId: 'c-0', name: 'read', args: { path: 'b.ts' }, result: 'ok', completedAt: 2 },
    { kind: 'assistant', id: 'a-work', text: 'And one more.' },
    { kind: 'tool', id: 't-1', callId: 'c-1', name: 'read', args: { path: 'a.ts' }, status: 'running' },
  ];
  const chat = { shown: 'sess_work', selected: 'sess_work', lane: { items, busy: true, turnId: 'turn-1' } };
  await pane.show(chat);
  await pane.frame();
  const headers = () => [...pane.document.querySelectorAll('.tool-activity-header')];
  const opened = () => headers().map((header) => header.getAttribute('aria-expanded'));
  assert.deepEqual(opened(), ['false', 'false']);
  for (const header of headers()) await act(async () => header.click());
  assert.deepEqual(opened(), ['true', 'true']);

  const out = await collected('sess_work');
  await pane.close();
  setOpenedWork('sess_work', '');
  await act(async () => restoreConversation('sess_work', out));
  await pane.show(chat);
  await pane.frame();
  assert.deepEqual(opened(), ['true', 'true'], 'the work done and the work under way');

  await act(async () => headers().at(-1).click());
  const back = await collected('sess_work');
  await pane.close();
  setOpenedWork('sess_work', 'turn-1');
  await act(async () => restoreConversation('sess_work', back));
  assert.equal(openedWorkOf('sess_work'), '');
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

test('typed and attached in its own window, then closed there: it stands in the conversation opened here next', async (t) => {
  const pane = await mountConversation(t);
  const { keepClosed, focusTabWindow, resetOutParts } = await import('./separate/out-parts.ts');
  const { loadSeparateSurface } = await import('./separate/surfaces.ts');
  t.after(resetOutParts);
  const chat = { shown: 'sess_closed', selected: 'sess_closed' };
  const long = 'x'.repeat(1001);
  await pane.show(chat);
  await pane.type('still writing');
  await pasteLongText(pane, long);
  const handover = await collected('sess_closed');
  await pane.close();

  pane.window.mixdogDesktop.separate = {};
  await loadSeparateSurface('conversation');
  await act(async () => keepClosed({ part: { kind: 'conversation', sessionId: 'sess_closed' }, handover, along: [] }));
  await until(() => storedIn(pane, 'sess_closed'));
  assert.equal(storedIn(pane, 'sess_closed').startsWith('still writing'), true, 'the app may end before it is opened');

  await act(async () => assert.equal(focusTabWindow({ kind: 'session', id: 'sess_closed' }), false));
  await pane.show(chat);
  assert.equal(pane.input().value.startsWith('still writing'), true);
  let sent;
  pane.host.submit = async (content, options) => {
    sent = JSON.stringify([content, options.pastedTexts]);
    return true;
  };
  await pane.press();
  await until(() => sent);
  assert.equal(sent.includes(long), true);
  await pane.close();
  assert.equal(storedIn(pane, 'sess_closed'), undefined);
});

test('a draft whose window was closed is there after the app started again', async (t) => {
  const pane = await mountConversation(t);
  const { separateSurface } = await import('./separate/conversation-surface.tsx');
  const { spendHandover, forgetComposerScope, persistComposerDrafts } = await modules();
  const chat = { shown: 'sess_x', selected: 'sess_x' };
  const part = { kind: 'conversation', sessionId: 'sess_x' };
  await pane.show(chat);
  await pane.type('written in its window');
  const left = await collected('sess_x');
  await pane.close();
  assert.equal(storedIn(pane, 'sess_x'), undefined);
  separateSurface.store(part, left);
  persistComposerDrafts();
  const restarted = await import('./composer-draft.ts?restarted');
  assert.equal(restarted.stashedComposerDraft('sess_x'), 'written in its window');

  separateSurface.store(part, { ...left, message: { ...left.message, text: '' } });
  assert.equal(storedIn(pane, 'sess_x'), undefined, 'emptied there');
  spendHandover(left.id);
  separateSurface.store(part, left);
  assert.equal(storedIn(pane, 'sess_x'), undefined, 'sent there');
  separateSurface.store(part, { ...left, id: 'later' });
  forgetComposerScope('sess_x');
  persistComposerDrafts();
  assert.equal(storedIn(pane, 'sess_x'), undefined, 'gone with its session');
});
