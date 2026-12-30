import assert from 'node:assert/strict';
import test from 'node:test';
import { fileURLToPath } from 'node:url';
import { BrowserGuestStateStore } from './host-state.ts';
import { createBrowserLocalPrompts } from './local-prompts.ts';
import { createRefUpload } from './ref-upload.ts';

/** A state view over one record, as the record's own page sees it. */
const recordState = (record) => ({
  for: () => record,
  blockingDialog: (guest) => (record.pendingDialog ? { owner: guest, dialog: record.pendingDialog } : null),
  invalidateInteraction() {},
});

/** A page whose file chooser is open, answered through the prompt with what
 *  the native picker returns, and attached by the real upload path. */
function chooserPage({ files = [fileURLToPath(import.meta.url)], chooser = {}, onAttach = () => {} } = {}) {
  const state = new BrowserGuestStateStore();
  const page = { isDestroyed: () => false };
  state.for(page).pendingFileChooser = { mode: 'selectMultiple', openedAt: 0, backendNodeId: 7, ...chooser };
  const attached = [];
  const uploads = createRefUpload({
    pendingFileChooser: (guest) => state.for(guest).pendingFileChooser,
    clearFileChooser: (guest) => (state.for(guest).pendingFileChooser = null),
    cdp: {
      call: async (_guest, method, params, _signal, options = {}) => {
        options.beforeDispatch?.();
        if (method !== 'DOM.setFileInputFiles') return;
        attached.push(params.files);
        onAttach(state, page);
      },
    },
  });
  const prompts = createBrowserLocalPrompts({
    state,
    controller: () => 's1',
    dialogs: {},
    uploads,
    chooseFiles: async () => ({ canceled: false, filePaths: files }),
  });
  const choose = (extra = {}) =>
    prompts.answer(
      page,
      { type: 'choose-files', requestId: prompts.describe(page).fileChooser.id, ...extra },
      () => {}
    );
  return { state, page, attached, choose };
}

test("a site's permission request is a prompt only the pane answers, after the page's own dialog", async () => {
  const record = { pendingDialog: null, dismissedDialog: null };
  const answers = [];
  let pending = { id: 'permission_1', origin: 'https://site.test', keys: ['notifications'] };
  const service = createBrowserLocalPrompts({
    state: recordState(record),
    controller: () => 's1',
    dialogs: {},
    uploads: {},
    chooseFiles: async () => ({ canceled: true, filePaths: [] }),
    permissions: {
      pending: () => pending,
      answer: (_guest, id, allow) => {
        answers.push([id, allow]);
        if (id !== pending?.id) return false;
        pending = undefined;
        return true;
      },
    },
  });
  record.pendingDialog = { type: 'alert', message: 'first', openedAt: 0 };
  assert.equal(service.describe({}).dialog.type, 'alert', 'a blocking dialog comes first');
  record.pendingDialog = null;
  assert.deepEqual(service.describe({}).dialog, {
    id: 'permission_1',
    type: 'permission',
    message: '',
    permission: { origin: 'https://site.test', keys: ['notifications'] },
  });
  await assert.rejects(
    service.answer({}, { type: 'answer-dialog', requestId: 'permission_0', accept: true }, () => {}),
    /prompt changed/
  );
  await service.answer({}, { type: 'answer-dialog', requestId: 'permission_1', accept: true }, () => {});
  assert.deepEqual(answers.at(-1), ['permission_1', true]);
  assert.equal(service.describe({}).dialog, undefined);
});

test('file selection cannot cross document, prompt, cancellation, or ownership changes, and cancel preserves files', async () => {
  for (const reason of ['document', 'prompt', 'signal', 'cancel', 'valid']) {
    const chooser = { mode: 'selectSingle' };
    const record = { pendingFileChooser: chooser, pendingDialog: null };
    const sent = [];
    const controller = new AbortController();
    let current = true;
    const service = createBrowserLocalPrompts({
      state: recordState(record),
      controller: () => 's1',
      dialogs: {},
      chooseFiles: async () => {
        if (reason === 'document') current = false;
        if (reason === 'prompt') record.pendingFileChooser = {};
        if (reason === 'signal') controller.abort(new Error('cancelled'));
        return { canceled: reason === 'cancel', filePaths: ['/chosen/file'] };
      },
      uploads: {
        uploadRef: async (_guest, _ref, paths, _signal, guard) => {
          guard();
          sent.push(paths);
        },
      },
    });
    const shown = service.describe({});
    const work = service.answer(
      {},
      { type: 'choose-files', requestId: shown.fileChooser.id },
      () => {
        if (!current) throw new Error('document changed');
      },
      controller.signal
    );
    if (['cancel', 'valid'].includes(reason)) await work;
    else await assert.rejects(work);
    assert.equal(sent.length, reason === 'valid' ? 1 : 0);
    if (reason === 'cancel') assert.equal(record.pendingFileChooser, null);
  }
});

test('files a person chose hold the page once the page took them; a cancelled choice holds nothing', async () => {
  const chosen = chooserPage();
  await chosen.choose();
  assert.equal(chosen.attached.length, 1);
  assert.equal(chosen.state.for(chosen.page).pendingFileChooser, null);
  assert.equal(chosen.state.holdsUnfinishedWork(chosen.page, false), true, 'the attached files are the person’s work');
  assert.equal(chosen.state.for(chosen.page).agentEdits, false);

  const cancelled = chooserPage();
  await cancelled.choose({ cancel: true });
  assert.equal(cancelled.state.holdsUnfinishedWork(cancelled.page, false), false);
});

test('files that went with a document replaced during the hand-over hold nothing in the new one', async () => {
  const f = chooserPage({
    onAttach: (state, page) => {
      state.beginDocument(page);
      state.commitDocument(page);
    },
  });
  await f.choose();
  assert.equal(f.attached.length, 1);
  assert.equal(f.state.holdsUnfinishedWork(f.page, false), false);
});

test('dialog answers use the exact displayed request and revalidate before dispatch', async () => {
  const record = { pendingDialog: { type: 'prompt', message: 'Reply?', defaultPrompt: 'default' } };
  let guard;
  const service = createBrowserLocalPrompts({
    state: recordState(record),
    controller: () => 's1',
    uploads: {},
    chooseFiles: async () => {
      throw new Error('unexpected');
    },
    dialogs: {
      handleDialog: async (_guest, accept, text, _signal, check) => {
        assert.equal(accept, true);
        assert.equal(text, 'answer');
        guard = check;
        check();
      },
    },
  });
  const shown = service.describe({}).dialog;
  await service.answer(
    {},
    { type: 'answer-dialog', requestId: shown.id, accept: true, promptText: 'answer' },
    () => {}
  );
  record.pendingDialog = { type: 'confirm' };
  assert.throws(guard, /prompt changed/);
  await assert.rejects(
    service.answer({}, { type: 'answer-dialog', requestId: shown.id }, () => {}),
    /prompt changed/
  );
});

/** A popup and its opener sharing one renderer, the opener with a dialog open,
 *  controlled by the sessions named (undefined: none). */
function sharedRenderer(popupSession, openerSession) {
  const popup = { name: 'popup' };
  const opener = { name: 'opener' };
  const sessions = new Map([
    [popup, popupSession],
    [opener, openerSession],
  ]);
  const state = new BrowserGuestStateStore((guest) => (guest === popup ? [opener] : [popup]));
  const answered = [];
  const service = createBrowserLocalPrompts({
    state,
    controller: (guest) => sessions.get(guest),
    uploads: {},
    chooseFiles: async () => assert.fail('unexpected'),
    dialogs: {
      handleDialog: async (guest, accept, text, _signal, check) => {
        check();
        answered.push([guest.name, accept, text, state.for(guest).actor]);
        // Stamped before the page resumes, so the window it opens next finds it.
        assert.equal(typeof state.for(guest).personDialogAnswerAt, 'number');
        state.for(guest).pendingDialog = null;
      },
    },
  });
  state.for(opener).pendingDialog = { type: 'prompt', message: 'Name?', defaultPrompt: 'Ann', openedAt: 0 };
  state.for(popup).pendingFileChooser = { mode: 'selectSingle', openedAt: 0 };
  return { popup, opener, state, service, answered };
}

test("a renderer peer's dialog is shown and answered from a page of the session that controls it", async (t) => {
  const answeredAt = 1_700_000_000_000;
  t.mock.timers.enable({ apis: ['Date'], now: answeredAt });
  const same = sharedRenderer('s1', 's1');
  const shown = same.service.describe(same.popup);
  assert.deepEqual(shown.dialog, {
    id: shown.dialog.id,
    type: 'prompt',
    message: 'Name?',
    defaultPrompt: 'Ann',
  });
  assert.equal(shown.fileChooser.multiple, false, "the page's own file chooser stays");
  await same.service.answer(
    same.popup,
    { type: 'answer-dialog', requestId: shown.dialog.id, accept: true, promptText: 'Bo' },
    () => {}
  );
  // The page resumes as the person's: a window it opens next is theirs to see.
  assert.deepEqual(same.answered, [['opener', true, 'Bo', 'person']], 'the answer reaches the dialog page');
  assert.equal(same.state.for(same.opener).personDialogAnswerAt, answeredAt, 'stamped with the answer instant');
  assert.equal(same.service.describe(same.popup).dialog, undefined, 'answered');
});

test("another session's dialog blocks the view without its content or an answer", async () => {
  for (const popupSession of ['s2', undefined]) {
    const f = sharedRenderer(popupSession, 's1');
    const shown = f.service.describe(f.popup).dialog;
    assert.deepEqual(shown, { id: shown.id, type: 'blocked', message: '' }, 'no message, default or type');
    await assert.rejects(
      f.service.answer(
        f.popup,
        { type: 'answer-dialog', requestId: shown.id, accept: true, promptText: 'x' },
        () => {}
      ),
      /another session's page/
    );
    assert.deepEqual(f.answered, []);
    assert.equal(f.state.for(f.opener).pendingDialog.message, 'Name?', 'still pending: its own session answers it');
    assert.equal(f.service.describe(f.opener).dialog.message, 'Name?', 'the dialog page itself shows it');
  }
});
