// What a press on a file card does, on a sent message, in the composer and in a dialog, and that the menu marks that and
// nothing else.
import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';

import { AttachmentChips } from './composer-surfaces.tsx';
import { AutomationAttachmentChips } from './automation-attachments.tsx';
import { setLinkOpenPlace } from './link-open-place-preference.ts';
import { MarkdownOpenFileContext, MarkdownSessionContext } from './MarkdownLink.tsx';
import { pressedLinkAsks } from '../main/file-launch.ts';
import { installTestDom } from './test-support/test-dom.mjs';
import { TranscriptRow } from './transcript-row.tsx';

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

const pending = (fields) => ({ id: 1, token: '[File #1]', chipOnly: true, ...fields });
const composer = (attachment, edited = []) =>
  React.createElement(AttachmentChips, {
    attachments: [attachment],
    onRemove: () => edited.push('remove'),
    onEdit: () => edited.push('edit'),
    onError: () => {},
    onOpenFile: () => {},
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
