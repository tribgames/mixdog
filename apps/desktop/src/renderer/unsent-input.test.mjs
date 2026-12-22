// What the phone holds its own reload back for, one kind of input per test; an update's reload is offered over none of it but
// what comes back. Input kept by a mounted composer, card, form or editor is covered beside each of them:
// composer-text-kept, composer-attachment-lifecycle, use-composer-dictation, QuestionCard, agent-profile and
// use-app-editor-state.
import assert from 'node:assert/strict';
import test from 'node:test';
import { installTestDom } from './test-support/test-dom.mjs';

const { window, document, restore } = installTestDom(null, {
  html: '<!doctype html><html><body></body></html>',
  jsdom: { url: 'https://relay.test/d/device-a/' },
  expose: ['navigator', 'HTMLElement', 'HTMLInputElement', 'HTMLTextAreaElement', 'localStorage', 'sessionStorage'],
});
test.after(() => restore());

const { default: React, act } = await import('react');
const { createRoot } = await import('react-dom/client');
const { hasUnsentInput, installUnsentInputWatch, reloadLosesInput, takingInput } = await import('./unsent-input.ts');
installUnsentInputWatch();

test.beforeEach(() => assert.equal(hasUnsentInput(), false, 'nothing is held at the start'));

function add(t, html) {
  const host = document.createElement('div');
  host.innerHTML = html;
  document.body.append(host);
  t.after(() => host.remove());
  return host.firstElementChild;
}

async function mountHook(t, useHook, props) {
  const host = add(t, '<main></main>');
  const root = createRoot(host);
  const current = {};
  function Harness(given) {
    current.value = useHook(given);
    return null;
  }
  const render = (given) => act(async () => root.render(React.createElement(Harness, given)));
  await render(props);
  const unmount = () => act(async () => root.unmount());
  return { current, render, unmount };
}

const fire = (target, type) => target.dispatchEvent(new window.Event(type, { bubbles: true }));

function type(field, value) {
  field.focus();
  field.value = value;
  fire(field, 'input');
}

test('text typed in a field left for another is held until it is cleared or its form is gone', (t) => {
  const form = add(t, '<form><input name="a"><textarea name="b"></textarea></form>');
  const [first, second] = form.elements;
  type(first, 'half a name');
  assert.equal(hasUnsentInput(), true);
  second.focus();
  assert.equal(hasUnsentInput(), true, 'the focus moved on, the text did not');
  type(first, '');
  assert.equal(hasUnsentInput(), false);
  type(second, 'a note');
  assert.equal(reloadLosesInput(), true, 'an update’s reload would lose it too');
  second.blur();
  assert.equal(hasUnsentInput(), true);
  form.remove();
  assert.equal(hasUnsentInput(), false);
});

test('a picked value and a code editor’s own field are not typed text, focused or not', (t) => {
  for (const type of ['range', 'checkbox', 'radio']) {
    const picked = add(t, `<input type="${type}">`);
    picked.focus();
    fire(picked, 'input');
    assert.equal(document.activeElement, picked);
    assert.equal(hasUnsentInput(), false, type);
  }
  const editor = add(t, '<div class="monaco-editor"><textarea></textarea></div>').firstElementChild;
  type(editor, 'const line = 1;');
  assert.equal(document.activeElement, editor);
  assert.equal(hasUnsentInput(), false);
  editor.blur();
  assert.equal(hasUnsentInput(), false);
});

test('an open dialog is held whatever it has taken in; a kept-mounted hidden one is not', (t) => {
  for (const html of ['<section role="dialog"></section>', '<section role="alertdialog"></section>']) {
    const dialog = add(t, html);
    assert.equal(hasUnsentInput(), false, 'hidden: it has no box');
    dialog.getClientRects = () => [{}];
    assert.equal(hasUnsentInput(), true);
    dialog.remove();
    assert.equal(hasUnsentInput(), false);
  }
});

test('an open file chooser is held until it has answered, its field is gone or the page is in use again', (t) => {
  const input = add(t, '<input type="file">');
  for (const end of [
    () => fire(input, 'cancel'),
    () => fire(input, 'change'),
    () => fire(document.body, 'pointerdown'),
    () => input.remove(),
  ]) {
    input.click();
    assert.equal(hasUnsentInput(), true);
    end();
    assert.equal(hasUnsentInput(), false);
  }
});

test('a picked file is held while it is being read, also when the read fails', async () => {
  const read = Promise.withResolvers();
  const taken = takingInput(read.promise);
  assert.equal(hasUnsentInput(), true);
  read.reject(new Error('unreadable'));
  await assert.rejects(taken, /unreadable/);
  assert.equal(hasUnsentInput(), false);
});

test('a quote chosen from a reply is held until it is sent or removed', async () => {
  const { addReplyQuote, removeReplyQuote } = await import('./reply-quotes.ts');
  addReplyQuote('s1', 'the passage');
  assert.equal(hasUnsentInput(), true);
  assert.equal(reloadLosesInput(), true);
  removeReplyQuote('s1', 0);
  assert.equal(hasUnsentInput(), false);
});

test('a pin left on a visualization is held until it is sent or removed', async () => {
  const { addVisualizePin, removeVisualizePin } = await import('./visualize-feedback-store.ts');
  const pin = addVisualizePin('s1', {
    tabId: 'v1',
    tabLabel: 'Mockup',
    pane: 0,
    paneKind: 'html',
    file: 'a.html',
    note: 'Bigger',
    label: 'Button',
    target: { type: 'region', view: { x: 0, y: 0, width: 1, height: 1 } },
  });
  assert.equal(hasUnsentInput(), true);
  removeVisualizePin('s1', pin.id);
  assert.equal(hasUnsentInput(), false);
});

test('a room member tagged for the next message is held, also once the composer shows another room', async (t) => {
  const { useComposerRoomTags } = await import('./use-composer-room-tags.ts');
  const { takeStashedComposerTags } = await import('./composer-draft.ts');
  const props = {
    identityScope: 'room-a',
    agentMode: true,
    roomMembers: [{ id: 'gh', name: 'GitHub' }],
    draft: '',
    draftRef: { current: '' },
    setDraft() {},
    textarea: { current: null },
    setCaretOffset() {},
    mention: { match: null, signature: '' },
    composerFocused: true,
    paneActive: true,
    submit: async () => true,
  };
  const { current, render, unmount } = await mountHook(t, useComposerRoomTags, props);
  await act(async () => current.value.add('gh'));
  assert.equal(hasUnsentInput(), true);
  await render({ ...props, identityScope: 'room-b' });
  assert.deepEqual(current.value.taggedRef.current, []);
  assert.equal(hasUnsentInput(), true, 'the tag waits with the room it was picked in');
  assert.deepEqual(takeStashedComposerTags('room-a'), ['gh']);
  assert.equal(hasUnsentInput(), false);
  await unmount();
});

test('a message the PC has not taken yet is held with its attachments', async () => {
  const { resolveComposerSubmissionRecovery, retainComposerSubmissionRecovery } = await import('./composer-draft.ts');
  retainComposerSubmissionRecovery({ id: 'send-1', scope: 's1', text: 'look', attachments: [] }, 's1');
  assert.equal(hasUnsentInput(), true);
  resolveComposerSubmissionRecovery('send-1');
  assert.equal(hasUnsentInput(), false);
});

test('text parked by a composer that is closed is stored as the page goes, not held', async () => {
  const { stashComposerDraft } = await import('./composer-draft.ts');
  stashComposerDraft('s-closed', 'for later');
  assert.equal(hasUnsentInput(), false);
  fire(window, 'pagehide');
  assert.deepEqual(JSON.parse(localStorage.getItem('mixdog.composer-drafts')), [['s-closed', 'for later']]);
});

test('a shared payload is held until a composer takes it', async () => {
  const { claimSharedIntake, publishSharedIntake } = await import('./share-target-intake.ts');
  publishSharedIntake({ files: [new File(['bytes'], 'shot.png', { type: 'image/png' })], text: '' });
  assert.equal(hasUnsentInput(), true);
  claimSharedIntake();
  assert.equal(hasUnsentInput(), false);
});

test('Studio’s prompt and files are held, the pane open or closed', async (t) => {
  const { useStudioPaneAttachments } = await import('./studio-pane-attachments.ts');
  const { studioAttachmentsFrom, EMPTY_STUDIO_ATTACHMENTS } = await import('./studio-attachments.ts');
  const { DEFAULT_STUDIO_OPTIONS } = await import('./studio-support.ts');
  const { writeStudioDraftClips, writeStudioDraftMetadata, writeStudioDraftReferences } = await import(
    './studio-draft-cache.ts'
  );
  const draft = { kind: 'image', laneId: '', model: '', options: DEFAULT_STUDIO_OPTIONS };
  const picture = { base64: 'cGljdHVyZQ==', mime: 'image/png', url: 'data:image/png;base64,cGljdHVyZQ==' };

  writeStudioDraftMetadata({ ...draft, prompt: 'a red fox' });
  assert.equal(hasUnsentInput(), true);
  writeStudioDraftMetadata({ ...draft, prompt: '' });
  assert.equal(hasUnsentInput(), false);

  await writeStudioDraftReferences([picture]);
  assert.equal(hasUnsentInput(), true);
  await writeStudioDraftReferences([]);
  await writeStudioDraftClips([{ kind: 'video', mime: 'video/mp4', name: 'a.mp4', base64: 'Y2xpcA==' }]);
  assert.equal(hasUnsentInput(), true);
  await writeStudioDraftClips([]);
  assert.equal(hasUnsentInput(), false);

  const { current, unmount } = await mountHook(t, useStudioPaneAttachments, {
    // Not the pane on screen: it writes no draft, so only what it shows is asked.
    active: false,
    activeModel: 'm',
    assetUrl: () => '',
    controls: {},
    kind: 'image',
    lane: null,
    options: DEFAULT_STUDIO_OPTIONS,
    setOptions() {},
    thumbs: {},
  });
  const context = current.value.slotContextRef.current;
  await act(async () => current.value.setAttachments(studioAttachmentsFrom([picture], [], context)));
  assert.equal(hasUnsentInput(), true);
  await act(async () => current.value.setAttachments(EMPTY_STUDIO_ATTACHMENTS));
  assert.equal(hasUnsentInput(), false);
  await unmount();
});
