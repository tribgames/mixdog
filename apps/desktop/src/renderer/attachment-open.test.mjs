import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';

import { setLinkOpenPlace } from './link-open-place-preference.ts';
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
  await act(async () => f.dialog().querySelector('footer .is-quiet').click());
  await settle();
  assert.equal(f.names().filter((name) => name === 'openAttachmentFile').length, 1);
  await f.press();
  await act(async () => f.dialog().querySelector('footer .is-primary').click());
  await settle();
  assert.deepEqual(f.calls.at(-1).slice(2), ['old.xls', path, 'link']);
  assert.equal(f.dialog(), null);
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
