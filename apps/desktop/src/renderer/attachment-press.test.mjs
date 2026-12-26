// What a press on a file card does, on a sent message, in the composer and in a dialog, and that the menu marks that and
// nothing else.
import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';

import { AttachmentChips } from './composer-surfaces.tsx';
import { AutomationAttachmentChips } from './automation-attachments.tsx';
import { useAttachmentContextMenu } from './attachment-context-menu.tsx';
import { getLinkOpenPlace, setLinkOpenPlace } from './link-open-place-preference.ts';
import { MarkdownOpenFileContext, MarkdownSessionContext } from './MarkdownLink.tsx';
import { pressedLinkAsks } from '../main/file-launch.ts';
import { installTestDom } from './test-support/test-dom.mjs';
import { SentAttachments } from './transcript-attachments.tsx';
import { TranscriptRow } from './transcript-row.tsx';

const XLSM = 'application/vnd.ms-excel.sheet.macroEnabled.12';
const DOCX = 'application/vnd.openxmlformats-officedocument.wordprocessingml.document';
const REF = 'a'.repeat(64);
const base64 = (text) => Buffer.from(text).toString('base64');

async function mount(t, element, { stored, remote = false, api = {} } = {}) {
  const { window, document, root } = installTestDom(t, {
    rootId: 'root',
    jsdom: { url: 'https://mixdog.test/', pretendToBeVisual: true },
    expose: ['HTMLElement', 'Element', 'Node', 'MutationObserver'],
  });
  if (remote) window.mixdogRemoteServer = 'wss://relay.example';
  window.HTMLDialogElement.prototype.showModal ??= function showModal() {
    this.open = true;
  };
  const calls = [];
  const record =
    (name, answer) =>
    async (...args) => {
      calls.push([name, ...args]);
      return typeof answer === 'function' ? answer(...args) : answer;
    };
  window.mixdogDesktop = {
    readSessionAttachment: record('read', stored),
    stageAttachmentFile: record('mixdog', { projectPath: 'C:/temp', relPath: 'copy' }),
    openAttachmentFile: record('default app', api.openAttachmentFile),
    saveFileAs: record('save', true),
  };
  const settle = () => act(async () => new Promise((resolve) => setTimeout(resolve, 10)));
  await act(async () =>
    root.render(
      React.createElement(
        MarkdownSessionContext.Provider,
        { value: 's1' },
        React.createElement(MarkdownOpenFileContext.Provider, { value: () => {} }, element)
      )
    )
  );
  await settle();
  const card = () => document.querySelector('.attachment-card');
  const rows = () => [...document.querySelectorAll('[role="menu"] [data-action-id]')];
  return {
    document,
    window,
    card,
    calls,
    async choose(selector) {
      await act(async () => document.querySelector(selector).click());
      await settle();
    },
    /** What was opened, and where: the file's name and the type it was handed over under. */
    opened: () =>
      calls.splice(0).flatMap(([place, url, name]) => (place === 'read' ? [] : [[place, name, url.split(';')[0]]])),
    async press() {
      const button = card().querySelector(
        'button:is(.attachment-card-file, .attachment-card-body, .attachment-card-open)'
      );
      assert.ok(button, 'the card is pressed');
      await act(async () => button.click());
      await settle();
    },
    async menu() {
      await act(async () =>
        card().dispatchEvent(new window.MouseEvent('contextmenu', { bubbles: true, cancelable: true }))
      );
      const items = rows().map((row) => row.dataset.actionId);
      const marked = rows()
        .filter((row) => row.getAttribute('aria-checked') === 'true')
        .map((row) => row.dataset.actionId);
      await act(async () =>
        document.dispatchEvent(new window.KeyboardEvent('keydown', { key: 'Escape', bubbles: true }))
      );
      return { items, marked };
    },
  };
}

const row = (fields) => React.createElement(TranscriptRow, { item: { id: 'm1', kind: 'user', text: '', ...fields } });
const sentFile = (name, mimeType, kind = 'file') =>
  row({ text: `[File #1: ${name}]`, attachments: [{ id: REF, kind, name, mimeType, size: 3 }] });
const stored = (name, mimeType) => ({ name, mimeType, size: 3, dataUrl: `data:${mimeType};base64,AAAA` });

test('a press on a sent file opens it where the user chose, asking first when nothing was chosen', async (t) => {
  const f = await mount(t, sentFile('plan.docx', DOCX), { stored: stored('plan.docx', DOCX) });
  await f.press();
  assert.deepEqual(f.opened(), []);
  await act(async () => f.document.querySelector('[data-action-id="default-app"]').click());
  await act(async () => new Promise((resolve) => setTimeout(resolve, 10)));
  assert.equal(getLinkOpenPlace(), 'default-app');
  assert.deepEqual(f.opened(), [['default app', 'plan.docx', `data:${DOCX}`]]);
  assert.deepEqual((await f.menu()).marked, ['open-default']);
  setLinkOpenPlace('inside');
  await f.press();
  assert.deepEqual(f.opened(), [['mixdog', 'plan.docx', `data:${DOCX}`]]);
  assert.deepEqual((await f.menu()).marked, ['open-inside']);
});

test('a sent paste and a stored picture without a preview open too', async (t) => {
  await t.test('paste', async (sub) => {
    const chip = { token: '[Pasted text #1 +30 lines]', name: 'Pasted text', lines: 30 };
    const Paste = () => {
      const { menuElement, ...menu } = useAttachmentContextMenu(() => {});
      return React.createElement(
        React.Fragment,
        null,
        menuElement,
        React.createElement(SentAttachments, {
          item: { id: 'm2', kind: 'user', text: chip.token },
          session: 's1',
          images: [],
          markerChips: [],
          pastedChips: [chip],
          pastedRecords: [{ id: REF, kind: 'text', name: 'pasted-text.txt', mimeType: 'text/plain', size: 3 }],
          fileChips: [],
          ...menu,
        })
      );
    };
    const f = await mount(sub, React.createElement(Paste), { stored: stored('pasted-text.txt', 'text/plain') });
    setLinkOpenPlace('default-app');
    await f.press();
    assert.deepEqual(f.opened(), [['default app', 'pasted-text.txt', 'data:text/plain']]);
    assert.deepEqual((await f.menu()).marked, ['open-default']);
  });
  await t.test('picture', async (sub) => {
    const line = '[Image: source: C:/shots/shot.png, 10x10]';
    const f = await mount(sub, row({ text: line, imageRefs: [{ ref: REF, line }] }), {
      stored: stored('shot.png', 'image/png'),
    });
    assert.equal(f.card().querySelector('img'), null);
    setLinkOpenPlace('default-app');
    await f.press();
    assert.deepEqual(f.opened(), [['default app', 'shot.png', 'data:image/png']]);
    assert.deepEqual((await f.menu()).marked, ['open-default']);
  });
});

test('a card of an old message, whose file nobody has, is no button', async (t) => {
  const f = await mount(t, row({ text: '[File #1: old.docx]' }));
  assert.equal(f.card().querySelector('button'), null);
});

test('what no other app is handed opens in Mixdog, whatever the choice', async (t) => {
  for (const [name, mimeType, kind, type = mimeType] of [
    ['book.xlsm', XLSM],
    ['run.sh', 'application/x-sh', 'text', 'text/plain'],
    ['big.py', 'text/x-python'],
  ]) {
    await t.test(name, async (sub) => {
      const f = await mount(sub, sentFile(name, mimeType, kind), { stored: stored(name, mimeType) });
      setLinkOpenPlace('default-app');
      await f.press();
      assert.deepEqual(f.opened(), [['mixdog', name, `data:${type}`]]);
      const { items, marked } = await f.menu();
      assert.deepEqual(marked, ['open-inside']);
      assert.equal(items.includes('open-app'), false, 'there is nothing to choose');
      assert.equal(items.includes('open-default'), name !== 'book.xlsm');
    });
  }
});

const pending = (fields) => ({ id: 1, token: '[File #1]', chipOnly: true, ...fields });
const composer = (attachment, edited = []) =>
  React.createElement(AttachmentChips, {
    attachments: [attachment],
    onRemove: () => edited.push('remove'),
    onEdit: () => edited.push('edit'),
    onError: () => {},
    onOpenFile: () => {},
  });

test('a press on a file waiting in the composer opens it', async (t) => {
  for (const [name, attachment, place] of [
    ['plan.docx', { kind: 'office', mimeType: DOCX, data: base64('PK') }, 'default app'],
    ['notes.txt', { kind: 'text', mimeType: 'text/plain', data: 'hi', source: 'file' }, 'default app'],
    ['main.ts', { kind: 'text', mimeType: 'text/plain', data: 'hi', source: 'file' }, 'mixdog'],
    ['book.xlsm', { kind: 'office', mimeType: XLSM, data: base64('PK') }, 'mixdog'],
    ['pack.zip', { kind: 'office', mimeType: 'application/zip', data: base64('PK') }, 'save'],
  ]) {
    await t.test(name, async (sub) => {
      const edited = [];
      const f = await mount(sub, composer(pending({ name, ...attachment }), edited));
      setLinkOpenPlace('default-app');
      await f.press();
      assert.deepEqual(
        f.opened().map(([where, what]) => [where, what]),
        [[place, name]]
      );
      const mark = { 'default app': ['open-default'], mixdog: ['open-inside'], save: [] }[place];
      assert.deepEqual((await f.menu()).marked, mark);
      await act(async () => f.card().querySelector('.attachment-card-remove').click());
      assert.deepEqual(edited, ['remove']);
      assert.deepEqual(f.opened(), [], 'removing opens nothing');
    });
  }
});

test('a press on a paste in the composer still edits it, and its menu marks no opening', async (t) => {
  const edited = [];
  const paste = pending({ name: 'Pasted text', kind: 'text', mimeType: 'text/plain', data: 'hi', source: 'paste' });
  const f = await mount(t, composer(paste, edited));
  setLinkOpenPlace('inside');
  await f.press();
  assert.deepEqual(edited, ['edit']);
  assert.deepEqual(f.opened(), []);
  assert.deepEqual(await f.menu(), { items: ['open-inside', 'open-default', 'copy-text', 'save'], marked: [] });
  assert.equal(f.document.querySelector('[role="menuitemradio"]'), null);
});

test('a press on a file of a schedule opens it in the default app, as Mixdog’s panes are behind the dialog', async (t) => {
  const attachments = [{ kind: 'office', name: 'plan.docx', mimeType: DOCX, data: base64('PK') }];
  const f = await mount(
    t,
    React.createElement(AutomationAttachmentChips, { attachments, disabled: false, onChange: () => {} })
  );
  setLinkOpenPlace('inside');
  await f.press();
  assert.deepEqual(f.opened(), [['default app', 'plan.docx', `data:${DOCX}`]]);
  assert.deepEqual((await f.menu()).marked, ['open-default']);
});

/** The same file on a sent message, waiting in the composer, and on a schedule or webhook. */
const PLACES = {
  chat: (name, mimeType) => sentFile(name, mimeType),
  composer: (name, mimeType) => composer(pending({ name, kind: 'office', mimeType, data: base64('PK') })),
  automation: (name, mimeType) =>
    React.createElement(AutomationAttachmentChips, {
      attachments: [{ kind: 'office', name, mimeType, data: base64('PK') }],
      disabled: false,
      onChange: () => {},
    }),
};

test('a pressed file that can carry a macro asks first wherever its card stands; the menu’s entry does not', async (t) => {
  for (const [place, element] of Object.entries(PLACES)) {
    for (const [name, mimeType, asks] of [
      ['old.xls', 'application/vnd.ms-excel', true],
      ['report.doc', 'application/msword', true],
      ['deck.ppt', 'application/vnd.ms-powerpoint', true],
      ['form.hwp', 'application/x-hwp', true],
      ['plan.docx', DOCX, false],
    ]) {
      await t.test(`${place}: ${name}`, async (sub) => {
        const path = `C:/temp/${name}`;
        const launched = [];
        const f = await mount(sub, element(name, mimeType), {
          stored: stored(name, mimeType),
          api: {
            // As main's launchFile answers.
            openAttachmentFile: (_url, _name, confirmed, ask) => {
              if (ask === 'link' && pressedLinkAsks(path, path) && confirmed !== path)
                return { confirmationPath: path };
              launched.push(name);
            },
          },
        });
        setLinkOpenPlace('default-app');
        await f.press();
        assert.equal(Boolean(f.document.querySelector('.file-launch-dialog')), asks);
        if (asks) {
          assert.deepEqual(launched, []);
          await f.choose('.file-launch-dialog button.secondary');
          assert.deepEqual(launched, [], 'refusing opens nothing');
          await f.press();
          await f.choose('.file-launch-dialog button.primary');
        }
        assert.deepEqual(launched, [name]);

        await act(async () =>
          f.card().dispatchEvent(new f.window.MouseEvent('contextmenu', { bubbles: true, cancelable: true }))
        );
        await f.choose('[data-action-id="open-default"]');
        assert.equal(f.document.querySelector('.file-launch-dialog'), null);
        assert.deepEqual(launched, [name, name]);
      });
    }
  }
});

test('on a paired device a pressed file with macros is saved there, and nothing is started on the PC', async (t) => {
  for (const place of ['composer', 'automation']) {
    await t.test(place, async (sub) => {
      const f = await mount(sub, PLACES[place]('old.xls', 'application/vnd.ms-excel'), { remote: true });
      setLinkOpenPlace('default-app');
      await f.press();
      assert.deepEqual(f.opened(), [['save', 'old.xls', 'data:application/vnd.ms-excel']]);
      assert.equal(f.document.querySelector('.file-launch-dialog'), null);
    });
  }
});
