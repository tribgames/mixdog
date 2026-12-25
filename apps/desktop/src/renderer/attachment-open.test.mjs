import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';

import { getLinkOpenPlace, setLinkOpenPlace } from './link-open-place-preference.ts';
import { installTestDom } from './test-support/test-dom.mjs';

const stored = { sessionId: 's1', id: 'b'.repeat(64) };
const spec = { kind: 'pdf', name: 'spec.pdf', stored };
const bytes = (name, mimeType) => ({ name, mimeType, size: 3, dataUrl: `data:${mimeType};base64,AAAA` });

const settle = () => act(async () => new Promise((resolve) => setTimeout(resolve, 10)));

/** One pressable chip of `source`, on this PC or (`remote`) on a paired device. */
async function setup(t, source, { remote = false, api = {}, opener } = {}) {
  const view = installTestDom(t, {
    rootId: 'root',
    jsdom: { url: 'https://mixdog.test/' },
    globals: { navigator: { userAgent: 'Mozilla/5.0' } },
  });
  const { window, document, root } = view;
  if (remote) window.mixdogRemoteServer = 'wss://relay.example';
  window.HTMLDialogElement.prototype.showModal ??= function showModal() {
    this.open = true;
  };
  const calls = [];
  const opened = [];
  const answers = {
    openAttachmentFile: undefined,
    openFilePath: undefined,
    saveFileAs: true,
    readSessionAttachment: bytes('spec.pdf', 'application/pdf'),
    stageAttachmentFile: { projectPath: '/tmp/mixdog-attachments', relPath: 'x-spec.pdf', accessToken: 'tok' },
    ...api,
  };
  window.mixdogDesktop = Object.fromEntries(
    Object.entries(answers).map(([name, answer]) => [
      name,
      async (...args) => {
        calls.push([name, ...args]);
        return typeof answer === 'function' ? answer(...args) : answer;
      },
    ])
  );
  const { desktopAttachmentActions, useAttachmentContextMenu } = await import('./attachment-context-menu.tsx');
  function Chip() {
    const { menuProps, menuElement, pressed } = useAttachmentContextMenu(opener ?? ((...args) => opened.push(args)));
    return React.createElement(
      React.Fragment,
      null,
      menuElement,
      React.createElement('button', {
        type: 'button',
        id: 'chip',
        ...menuProps(source),
        onClick: (event) => pressed(event)(source),
      })
    );
  }
  await act(async () => root.render(React.createElement(Chip)));
  t.after(() => act(async () => root.unmount()));
  const fire = async (type, init) => {
    const event = new window.MouseEvent(type, { bubbles: true, cancelable: true, ...init });
    await act(async () => document.getElementById('chip').dispatchEvent(event));
    await settle();
  };
  return {
    calls,
    opened,
    names: () => calls.map(([name]) => name),
    press: (init) => fire('click', init),
    rightClick: () => fire('contextmenu'),
    items: () => [...document.querySelectorAll('[role="menu"] [data-action-id]')].map((item) => item.dataset.actionId),
    choose: async (id) => {
      await act(async () => document.querySelector(`[data-action-id="${id}"]`).click());
      await settle();
    },
    dialog: () => document.querySelector('.file-launch-dialog'),
    desktopAttachmentActions,
  };
}

const PANEL = ['/tmp/mixdog-attachments', 'x-spec.pdf', undefined, 'tok'];

test('a press opens the attachment where the user chose, and Ctrl/Cmd+press in the other place', async (t) => {
  const f = await setup(t, spec);
  setLinkOpenPlace('inside');
  await f.press();
  assert.deepEqual(f.opened, [PANEL]);
  assert.deepEqual(f.names(), ['readSessionAttachment', 'stageAttachmentFile'], 'no other program was involved');
  assert.deepEqual(f.calls[0], ['readSessionAttachment', 's1', stored.id]);

  f.calls.length = 0;
  setLinkOpenPlace('default-app');
  await f.press();
  assert.equal(f.opened.length, 1);
  assert.deepEqual(f.calls.at(-1), [
    'openAttachmentFile',
    'data:application/pdf;base64,AAAA',
    'spec.pdf',
    undefined,
    'link',
  ]);
  await f.press({ ctrlKey: true });
  assert.deepEqual(f.opened, [PANEL, PANEL]);
});

test('with no answer yet the first press asks what links and files open with, and keeps the answer', async (t) => {
  const f = await setup(t, spec);
  await f.press();
  assert.deepEqual(f.items(), ['inside', 'default-app']);
  assert.deepEqual(f.calls, []);
  await f.choose('default-app');
  assert.equal(getLinkOpenPlace(), 'default-app');
  assert.equal(f.names().at(-1), 'openAttachmentFile');
});

test('the menu ends in the choice, which its last entry changes at once', async (t) => {
  const f = await setup(t, spec);
  setLinkOpenPlace('default-app');
  await f.rightClick();
  assert.deepEqual(f.items(), ['open-inside', 'open-default', 'save', 'open-app']);
  await f.choose('open-app');
  await f.choose('inside');
  assert.deepEqual(f.calls, []);
  await f.press();
  assert.deepEqual(f.opened, [PANEL]);
});

test('a file that could run asks before a press hands it over; refusing opens nothing', async (t) => {
  const path = '/tmp/mixdog-attachments/old.xls';
  const f = await setup(
    t,
    { kind: 'office', name: 'old.xls', stored },
    {
      api: {
        readSessionAttachment: bytes('old.xls', 'application/vnd.ms-excel'),
        openAttachmentFile: (_url, _name, confirmed, ask) =>
          ask === 'link' && confirmed !== path ? { confirmationPath: path } : undefined,
      },
    }
  );
  setLinkOpenPlace('default-app');
  await f.press();
  await act(async () => f.dialog().querySelector('button.secondary').click());
  await settle();
  assert.equal(f.names().filter((name) => name === 'openAttachmentFile').length, 1);
  await f.press();
  await act(async () => f.dialog().querySelector('button.primary').click());
  await settle();
  assert.deepEqual(f.calls.at(-1).slice(2), ['old.xls', path, 'link']);
  assert.equal(f.dialog(), null);
});

test('what cannot open in one of the two opens in the other, whatever the choice', async (t) => {
  await t.test('a type the app cannot preview', async (sub) => {
    const f = await setup(
      sub,
      { kind: 'office', name: 'plan.hwp', stored },
      { api: { readSessionAttachment: bytes('plan.hwp', 'application/x-hwp') } }
    );
    setLinkOpenPlace('inside');
    await f.press();
    assert.deepEqual(f.opened, []);
    assert.deepEqual(f.calls.at(-1).slice(2), ['plan.hwp', undefined, undefined]);
    await f.rightClick();
    assert.deepEqual(f.items(), ['open-default', 'save']);
  });
  await t.test('code', async (sub) => {
    const f = await setup(sub, { kind: 'text-file', name: 'run.sh', stored });
    setLinkOpenPlace('default-app');
    await f.press();
    assert.deepEqual(f.opened, [PANEL]);
    await f.rightClick();
    assert.equal(f.items().includes('open-app'), false);
  });
  await t.test('a file in a dialog, which covers the panes', async (sub) => {
    const source = { kind: 'pdf', name: 'spec.pdf', dataUrl: 'data:application/pdf;base64,AAAA' };
    const f = await setup(sub, source, { opener: 'os' });
    setLinkOpenPlace('inside');
    await f.press();
    assert.deepEqual(f.names(), ['openAttachmentFile']);
  });
});

test('remote: the file opens through the session-scoped preview grant, not bytes over RPC', async (t) => {
  const f = await setup(t, spec, {
    remote: true,
    api: {
      openSessionAttachment: { projectPath: '/tmp/mixdog-attachments', relPath: 'x-spec.pdf', accessToken: 'grant-1' },
    },
  });
  setLinkOpenPlace('inside');
  await f.press();
  assert.deepEqual(f.opened, [['/tmp/mixdog-attachments', 'x-spec.pdf', undefined, 'grant-1']]);
  assert.deepEqual(f.calls, [['openSessionAttachment', 's1', stored.id]]);
});

test('remote: the default app gets the file through the download grant, never the PC’s own program', async (t) => {
  for (const source of [spec, { kind: 'office', name: 'plan.hwp', stored }]) {
    await t.test(source.name, async (sub) => {
      const f = await setup(sub, source, { remote: true });
      const asked = [];
      window.mixdogDesktop.fileDownloads = {
        available: () => true,
        authorize: async (request) => {
          asked.push(request.source);
          throw new Error('stopped here');
        },
        abort: async () => true,
      };
      setLinkOpenPlace('default-app');
      await f.press();
      assert.deepEqual(asked, [{ kind: 'attachment', sessionId: 's1', attachmentId: stored.id }]);
      assert.deepEqual(f.calls, []);
      for (const close of document.querySelectorAll('.file-downloads button[aria-label^="Dismiss"]'))
        await act(async () => close.click());
    });
  }
});

test('desktop save asks the save dialog with the host file; a legacy chip with no stored file does nothing', async (t) => {
  const f = await setup(t, { kind: 'pdf', name: 'old.pdf' });
  await f.desktopAttachmentActions().saveStored(stored, 'spec.pdf');
  assert.deepEqual(f.calls.at(-1), ['saveFileAs', 'data:application/pdf;base64,AAAA', 'spec.pdf']);
  f.calls.length = 0;
  await f.press();
  await f.rightClick();
  assert.deepEqual(f.calls, []);
  assert.deepEqual(f.items(), []);
});
