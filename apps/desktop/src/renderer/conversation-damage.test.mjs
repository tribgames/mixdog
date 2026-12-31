import assert from 'node:assert/strict';
import test from 'node:test';
import { act } from 'react';
import { mountConversation } from './test-support/conversation-mount.mjs';
import { waitFor } from './test-support/wait-for.mjs';

const at = (month, day, hour, minute) => new Date(new Date().getFullYear(), month, day, hour, minute).getTime();
const DAMAGE = { repairable: true, keptUntil: at(0, 2, 15, 12) };
const LOST = { repairable: false, keptUntil: null };

/** A conversation in its own pane. `asked`: each repair question put to the user, `answer` its answer. */
async function mountDamaged(t, sessionId, options) {
  const { overrideConfirmAction } = await import('./app-confirm.tsx');
  const pane = await mountConversation(t, options);
  const asked = [];
  const answer = { now: () => true };
  overrideConfirmAction((message, { signal }) => {
    asked.push({ message, signal });
    return answer.now();
  });
  t.after(() => overrideConfirmAction(null));
  const opened = [];
  const show = (damage, props) =>
    pane.show({
      shown: sessionId,
      selected: sessionId,
      lane: damage ? { damage } : {},
      props: { paneLeafId: 'leaf-1', onOpenCommandSurface: (surface) => opened.push(surface), ...props },
    });
  const notice = () => pane.document.querySelector('.composer-damage-card');
  return { ...pane, asked, answer, opened, show, notice, repair: () => notice().querySelector('button') };
}

test('a damaged conversation opens locked, in every commit that draws its input', async (t) => {
  const drawn = [];
  const { show, input, notice } = await mountDamaged(t, 'dmg-open', {
    onCommit: () => {
      const field = globalThis.document.querySelector('form.composer textarea');
      if (field)
        drawn.push([field.readOnly, field.placeholder, Boolean(document.querySelector('.composer-damage-card'))]);
    },
  });
  await show(DAMAGE);
  assert.ok(drawn.length > 0);
  for (const commit of drawn) assert.deepEqual(commit, [true, 'You can type here once it is repaired', true]);
  assert.equal(input().disabled, false, 'its draft can still be read and copied');
  assert.match(notice().textContent, /This conversation is damaged/);
});

test('the draft stays through the damage and its repair on another device, which takes an open question with it', async (t) => {
  const view = await mountDamaged(t, 'dmg-draft');
  await view.show(null);
  await view.type('a draft in progress');
  await view.show(DAMAGE);
  assert.equal(view.input().value, 'a draft in progress');
  await view.press();
  assert.deepEqual(view.submits, [], 'nothing is sent into it');
  let repairs = 0;
  view.window.mixdogDesktop.repairSession = async () => {
    repairs += 1;
    return { repaired: true, keptUntil: null };
  };
  const undecided = Promise.withResolvers();
  view.answer.now = () => undecided.promise;
  await view.click(view.repair());
  await view.click(view.repair());
  assert.equal(view.asked.length, 1, 'a press before its dialog shows asks nothing more');
  await view.show(null);
  assert.equal(view.notice(), null, 'the notice leaves with the damage');
  assert.equal(view.asked[0].signal.aborted, true, 'the question is withdrawn');
  await act(async () => undecided.resolve(true));
  assert.equal(repairs, 0, 'an answer to it repairs nothing');
  assert.equal(view.input().value, 'a draft in progress');
  assert.equal(view.input().readOnly, false);
});

test('no key, list, menu or phone paste changes a locked draft, and a file given before the lock still lands', async (t) => {
  const { NATIVE_IMAGE_EVENT } = await import('../shared/native-app.ts');
  const view = await mountDamaged(t, 'dmg-locked');
  const give = (name) =>
    act(async () =>
      view.window.dispatchEvent(
        new view.window.CustomEvent(NATIVE_IMAGE_EVENT, {
          detail: { name, type: 'text/plain', data: Buffer.from(name).toString('base64') },
        })
      )
    );
  const chips = () => view.document.querySelectorAll('.composer-attachments > *').length;
  const listOpen = () => view.document.querySelector('form.composer').dataset.composerPaletteOpen === 'true';
  await view.show(null);
  await view.type('/');
  assert.equal(listOpen(), true);
  const read = Promise.withResolvers();
  const { arrayBuffer } = Blob.prototype;
  t.mock.method(Blob.prototype, 'arrayBuffer', async function readLate() {
    await read.promise;
    return arrayBuffer.call(this);
  });
  await give('before.txt');
  await view.show(DAMAGE);
  assert.equal(chips(), 0);
  read.resolve();
  await waitFor(() => chips() === 1);
  assert.equal(listOpen(), false, 'the open list leaves');
  for (const [key, init] of [
    ['u', { ctrlKey: true }],
    ['j', { ctrlKey: true }],
    ['Enter', { shiftKey: true }],
    ['Tab'],
  ]) {
    await view.key(key, init);
    assert.equal(view.input().value, '/', key);
  }
  assert.equal(view.document.querySelector('.composer-footer [aria-haspopup="menu"]').disabled, true);
  await give('after.txt');
  await view.click(view.document.querySelector('.composer .attachment-card-remove'));
  await view.show(null);
  assert.equal(chips(), 1, 'neither a file more nor one less');
  assert.deepEqual(view.toasts, []);
});

test('a repair runs once, says when it failed, and holds its button until the damage is gone', async (t) => {
  const view = await mountDamaged(t, 'dmg-repair');
  const calls = [];
  view.window.mixdogDesktop.repairSession = (sessionId) => {
    const call = { sessionId, ...Promise.withResolvers() };
    calls.push(call);
    return call.promise;
  };
  await view.show(DAMAGE);
  await view.click(view.repair());
  assert.deepEqual(
    calls.map(({ sessionId }) => sessionId),
    ['dmg-repair']
  );
  assert.equal(view.repair().disabled, true);
  assert.equal(view.repair().dataset.reserved, 'true', 'its icon spins');
  await view.close();
  await view.show(DAMAGE);
  assert.equal(view.repair().disabled, true, 'also in a pane opened again meanwhile');

  await act(async () => calls[0].reject(new Error('refused')));
  assert.equal(view.repair().disabled, false);
  assert.match(view.notice().textContent, /Repair failed\. Please try again/);
  assert.equal(view.input().readOnly, true);

  await view.click(view.repair());
  assert.equal(calls.length, 2);
  await act(async () => calls[1].resolve({ repaired: true, keptUntil: null }));
  assert.equal(view.repair().disabled, true, 'the state without the damage is still to come');
  await view.show(null);
  assert.equal(view.notice(), null);
  assert.equal(view.input().readOnly, false);
});

test('the question names the last message that stays, by its date where one is known', async (t) => {
  const { uiFormatLocale } = await import('./i18n.ts');
  const view = await mountDamaged(t, 'dmg-ask');
  view.answer.now = () => false;
  await view.show(DAMAGE);
  await view.click(view.repair());
  const { momentText } = await import('./time-format-preference.ts');
  assert.equal(uiFormatLocale(), 'en');
  // The space before AM/PM is the engine's (a narrow one in newer ICU data).
  assert.match(momentText(DAMAGE.keptUntil, 'en'), /^January 2 at 3:12\sPM$/);
  assert.ok(
    view.asked[0].message.startsWith(`The conversation up to ${momentText(DAMAGE.keptUntil, 'en')} stays as it is.`)
  );
  await view.show({ repairable: true, keptUntil: null });
  await view.click(view.repair());
  assert.match(view.asked[1].message, /^The conversation before the damaged part stays as it is\./);
  assert.equal(view.repair().disabled, false, 'a question answered with no repairs nothing');
});

test('damage past repair offers the fork of the conversation, and no button where it cannot be forked', async (t) => {
  const view = await mountDamaged(t, 'dmg-lost');
  await view.show(LOST);
  assert.equal(view.input().readOnly, true);
  assert.equal(view.input().placeholder, 'You can continue in a new session');
  assert.equal(view.repair().textContent, 'Continue in new session');
  await view.click(view.repair());
  assert.deepEqual(view.opened, ['inherit'], 'the same surface as Fork session');
  assert.equal(view.asked.length, 0);
  await view.show(LOST, { paneLeafId: undefined });
  assert.equal(view.repair(), null);
  assert.equal(view.input().placeholder, 'This conversation takes no more messages');
});
