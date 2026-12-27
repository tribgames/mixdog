import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';

import { getLinkOpenPlace, LINK_OPEN_PLACE_KEY, setLinkOpenPlace } from './link-open-place-preference.ts';
import {
  MarkdownLink,
  MarkdownOpenFileContext,
  MarkdownOpenFolderContext,
  MarkdownProjectContext,
  MarkdownSessionContext,
} from './MarkdownLink.tsx';
import { installTestDom } from './test-support/test-dom.mjs';

const PROJECT = 'C:/work';

/** One link in a conversation, on this PC or (`remote`) on a paired device. */
async function mount(t, link, { remote = false, api = {}, onOuterClick } = {}) {
  const view = installTestDom(t, { rootId: 'root', jsdom: { url: 'https://mixdog.test/' } });
  if (remote) {
    view.window.mixdogRemoteServer = 'https://relay.test';
    t.after(() => delete view.window.mixdogRemoteServer);
  }
  const calls = [];
  const record =
    (name, answer) =>
    async (...args) => {
      calls.push([name, ...args]);
      return answer;
    };
  view.window.mixdogDesktop = {
    openFilePath: record('default app'),
    openExternal: record('system browser'),
    openLocalFileLink: record('os', 'folder'),
    ...api,
  };
  const wrap = [
    [MarkdownProjectContext, PROJECT],
    [MarkdownSessionContext, 's1'],
    [MarkdownOpenFileContext, (...args) => calls.push(['editor', ...args])],
    [MarkdownOpenFolderContext, (...args) => calls.push(['dock', ...args])],
  ];
  await act(async () =>
    view.root.render(
      wrap.reduce(
        (children, [context, value]) => React.createElement(context.Provider, { value }, children),
        React.createElement('div', { onClick: onOuterClick }, link)
      )
    )
  );
  const doc = view.document;
  const fire = (element, type, init = {}) =>
    act(async () => {
      element.dispatchEvent(new view.window.MouseEvent(type, { bubbles: true, cancelable: true, ...init }));
    });
  const anchor = () => doc.querySelector('a, .tool-path-link');
  return {
    calls,
    doc,
    window: view.window,
    menu: () => doc.querySelector('[role="menu"]'),
    items: () => rows(doc.querySelector('[role="menu"]')).map((item) => item.textContent),
    /** The entry the menu marks as what a plain press uses. */
    marked: () =>
      rows(doc.querySelector('[role="menu"]'))
        .filter(checked)
        .map((item) => item.dataset.actionId),
    submenu: () => doc.querySelectorAll('[role="menu"]')[1] ?? null,
    press: (init) => fire(anchor(), 'click', init),
    middle: () => fire(anchor(), 'auxclick', { button: 1 }),
    rightClick: () => fire(anchor(), 'contextmenu', { clientX: 1, clientY: 1 }),
    choose: (id) => fire(doc.querySelector(`[data-action-id="${id}"]`), 'click'),
    key: (key) =>
      act(async () => {
        const target = doc.activeElement ?? doc;
        target.dispatchEvent(new view.window.KeyboardEvent('keydown', { key, bubbles: true, cancelable: true }));
        await new Promise((resolve) => setTimeout(resolve, 0));
      }),
  };
}

const rows = (menu) => [...(menu?.querySelectorAll('[data-action-id]') ?? [])];
const checked = (item) => item.getAttribute('aria-checked') === 'true';
const file = (href, label = 'file') => React.createElement(MarkdownLink, { href }, label);
const REPORT = ['default app', PROJECT, 'docs/report.docx', undefined, undefined, 'link'];
const EDITOR = ['editor', PROJECT, 'docs/report.docx', undefined];

test('the first press asks once; the answer opens the link, is saved, and later presses go straight there', async (t) => {
  const f = await mount(t, file('docs/report.docx'));
  await f.press();
  assert.deepEqual(f.calls, []);
  assert.equal(f.doc.querySelector('.dock-scm-context-heading').textContent, 'Open links and files with');
  assert.deepEqual(f.items(), ['Mixdog', 'Default app']);
  assert.match(f.doc.querySelector('.dock-scm-context-note').textContent, /only once.*right-click menu/);
  assert.equal(getLinkOpenPlace(), '');

  await f.choose('default-app');
  assert.equal(f.menu(), null);
  assert.deepEqual(f.calls, [REPORT]);
  assert.equal(f.window.localStorage.getItem(LINK_OPEN_PLACE_KEY), 'default-app');

  await f.press();
  assert.equal(f.menu(), null);
  assert.deepEqual(f.calls, [REPORT, REPORT]);
});

test('a program keeps the question before it runs, and code and scripts stay in the editor, whatever the choice', async (t) => {
  await t.test('executable', async (sub) => {
    const asked = [];
    const f = await mount(sub, file('dist/setup.exe'), {
      api: {
        openLocalFileLink: async (...args) => {
          asked.push(args);
          return { confirmationPath: 'C:/work/dist/setup.exe' };
        },
      },
    });
    setLinkOpenPlace('default-app');
    f.window.HTMLDialogElement.prototype.showModal ??= function showModal() {
      this.open = true;
    };
    await f.press();
    const dialog = f.doc.querySelector('.file-launch-dialog');
    assert.equal(dialog.querySelector('h3').textContent, 'Run this file?');
    await act(async () => dialog.querySelector('button.secondary').click());
    assert.deepEqual(asked, [[PROJECT, 'dist/setup.exe']]);
    assert.deepEqual(f.calls, []);
  });
  for (const path of ['bin/run.bat', 'bin/tool.py', 'src/app.ts', 'docs/macro.xlsm']) {
    await t.test(path, async (sub) => {
      const f = await mount(sub, file(path));
      await f.press();
      setLinkOpenPlace('default-app');
      await f.press();
      await f.press({ ctrlKey: true });
      assert.equal(f.menu(), null);
      assert.deepEqual(f.calls, Array(3).fill(['editor', PROJECT, path, undefined]));
      await f.rightClick();
      assert.deepEqual(f.items(), ['Open in Mixdog', 'Open in default app', 'Reveal in Explorer', 'Copy path']);
      assert.deepEqual(f.marked(), ['open-inside'], 'the press stays in Mixdog, and there is nothing to choose');
    });
  }
});

test('a paired device asks for a file; its default app gets it by download, and folders stay in Mixdog', async (t) => {
  await t.test('file', async (sub) => {
    const requests = [];
    const f = await mount(sub, file('docs/report.docx'), {
      remote: true,
      api: {
        fileDownloads: {
          available: () => true,
          authorize: async (request) => {
            requests.push(request.source);
            throw new Error('stopped here');
          },
          abort: async () => true,
        },
      },
    });
    await f.press();
    await f.choose('default-app');
    await act(async () => new Promise((resolve) => setTimeout(resolve, 0)));
    assert.deepEqual(requests, [{ kind: 'project', sessionId: 's1', relPath: 'docs/report.docx' }]);
    assert.deepEqual(f.calls, []);
    setLinkOpenPlace('inside');
    await f.press();
    assert.deepEqual(f.calls, [EDITOR]);
    await f.rightClick();
    assert.deepEqual(f.items(), [
      'Open in Mixdog',
      'Open in default app',
      'Download / Share',
      'Copy path',
      'Open links and files with',
    ]);
    assert.deepEqual(f.marked(), ['open-inside']);
    await f.key('Escape');
    for (const close of f.doc.querySelectorAll('.file-downloads button[aria-label^="Dismiss"]'))
      await act(async () => close.click());
  });
  await t.test('folder', async (sub) => {
    const f = await mount(sub, file('assets/'), { remote: true });
    await f.press();
    assert.equal(f.menu(), null);
    assert.deepEqual(f.calls, [['dock', PROJECT, 'assets']]);
    await f.rightClick();
    assert.deepEqual(f.items(), ['Open in Mixdog', 'Download / Share (zip)', 'Copy path']);
  });
  for (const [path, listed, items] of [
    ['output', async () => [], ['Open in Mixdog', 'Download / Share (zip)', 'Copy path']],
    ['Makefile', async () => Promise.reject(new Error('ENOTDIR')), ['Download / Share', 'Copy path']],
  ]) {
    await t.test(`a name without an extension: ${path}`, async (sub) => {
      const f = await mount(sub, file(path), {
        remote: true,
        api: { statProjectFile: async () => ({ size: 0, mtimeMs: 1 }), listProjectDir: listed },
      });
      await f.rightClick();
      assert.deepEqual(f.items(), items);
    });
  }
});
