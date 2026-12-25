import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';

import { onBrowserPageAddressRequested, onBrowserPageRevealRequested } from './browser-page-request.ts';
import { getLinkOpenPlace, LINK_OPEN_PLACE_KEY, setLinkOpenPlace } from './link-open-place-preference.ts';
import {
  LocalPathMention,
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
    items: () => [...doc.querySelectorAll('[role="menu"] [role="menuitem"]')].map((item) => item.textContent),
    press: (init) => fire(anchor(), 'click', init),
    middle: () => fire(anchor(), 'auxclick', { button: 1 }),
    rightClick: () => fire(anchor(), 'contextmenu', { clientX: 1, clientY: 1 }),
    choose: (id) => fire(doc.querySelector(`[data-action-id="${id}"]`), 'click'),
    escape: () =>
      act(async () => {
        doc.dispatchEvent(new view.window.KeyboardEvent('keydown', { key: 'Escape', bubbles: true }));
      }),
  };
}

const file = (href, label = 'file') => React.createElement(MarkdownLink, { href }, label);
const REPORT = ['default app', PROJECT, 'docs/report.docx', undefined, undefined, 'link'];
const EDITOR = ['editor', PROJECT, 'docs/report.docx', undefined];

test('the first press asks once; the answer opens the link, is saved, and later presses go straight there', async (t) => {
  const f = await mount(t, file('docs/report.docx'));
  await f.press();
  assert.deepEqual(f.calls, []);
  assert.equal(f.doc.querySelector('.dock-scm-context-heading').textContent, 'Where should this open?');
  assert.deepEqual(f.items(), ['In Mixdog', 'In the default app']);
  assert.match(f.doc.querySelector('.dock-scm-context-note').textContent, /only once.*Settings → Display/);
  assert.equal(getLinkOpenPlace(), '');

  await f.choose('default-app');
  assert.equal(f.menu(), null);
  assert.deepEqual(f.calls, [REPORT]);
  assert.equal(f.window.localStorage.getItem(LINK_OPEN_PLACE_KEY), 'default-app');

  await f.press();
  assert.equal(f.menu(), null);
  assert.deepEqual(f.calls, [REPORT, REPORT]);
});

test('dismissing the question opens and saves nothing, and the next press asks again', async (t) => {
  const f = await mount(t, file('docs/report.docx'));
  await f.press();
  await f.escape();
  assert.equal(f.menu(), null);
  assert.equal(f.window.localStorage.getItem(LINK_OPEN_PLACE_KEY), null);
  await f.press();
  assert.ok(f.menu());
  assert.deepEqual(f.calls, []);
});

test('Ctrl/Cmd+click opens the other way round and never asks', async (t) => {
  const f = await mount(t, file('docs/report.docx'));
  await f.press({ ctrlKey: true });
  assert.equal(f.menu(), null);
  assert.equal(getLinkOpenPlace(), '');
  setLinkOpenPlace('inside');
  await f.press({ metaKey: true });
  await f.press();
  setLinkOpenPlace('default-app');
  await f.press({ ctrlKey: true });
  assert.deepEqual(f.calls, [REPORT, REPORT, EDITOR, EDITOR]);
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
    });
  }
});

test('a folder opens in the Files tree or the file manager', async (t) => {
  const f = await mount(t, file('assets/'));
  setLinkOpenPlace('default-app');
  await f.press();
  await f.press({ ctrlKey: true });
  assert.deepEqual(f.calls, [
    ['os', PROJECT, 'assets'],
    ['dock', PROJECT, 'assets'],
  ]);
});

test('a file without an extension opens as before, never asks and never saves a choice', async (t) => {
  for (const path of ['Makefile', 'docker/Dockerfile', 'README']) {
    await t.test(path, async (sub) => {
      const f = await mount(sub, file(path), {
        api: {
          statProjectFile: async () => ({ size: 1, mtimeMs: 1 }),
          listProjectDir: async () => {
            throw new Error('ENOTDIR');
          },
          openLocalFileLink: async () => 'editor',
        },
      });
      await f.press();
      assert.equal(f.menu(), null);
      assert.equal(getLinkOpenPlace(), '');
      setLinkOpenPlace('default-app');
      await f.press();
      await f.press({ ctrlKey: true });
      assert.deepEqual(f.calls, Array(3).fill(['editor', PROJECT, path, undefined]));
      await f.rightClick();
      assert.deepEqual(f.items(), ['Open', 'Open in default app', 'Reveal in Explorer', 'Copy path']);
    });
  }
});

test('a folder without a trailing slash asks once it is known to be one', async (t) => {
  const f = await mount(t, file('output'), {
    api: { statProjectFile: async () => ({ size: 0, mtimeMs: 1 }), listProjectDir: async () => [] },
  });
  await f.press();
  await f.choose('default-app');
  await f.press({ ctrlKey: true });
  assert.deepEqual(f.calls, [
    ['os', PROJECT, 'output'],
    ['dock', PROJECT, 'output'],
  ]);
});

test('a link to a server opens in Mixdog as before, whatever the choice', async (t) => {
  for (const href of ['file://host/share/doc.pdf', '%5C%5Chost%5Cshare%5Cdoc.pdf', '/\\host/share/doc.pdf']) {
    await t.test(href, async (sub) => {
      const f = await mount(sub, React.createElement(LocalPathMention, { path: href }, 'doc'), {
        api: {
          resolveLocalPaths: async ([absolutePath]) => [
            { absolutePath, dir: false, projectPath: '//host/share', relPath: 'doc.pdf' },
          ],
        },
      });
      await f.press();
      assert.equal(f.menu(), null);
      setLinkOpenPlace('default-app');
      await f.press();
      await f.press({ ctrlKey: true });
      assert.deepEqual(f.calls, Array(3).fill(['editor', '//host/share', 'doc.pdf', undefined]));
    });
  }
});

test('a web page file asks before it leaves for the system browser', async (t) => {
  t.after(onBrowserPageRevealRequested(() => {}));
  const page = 'http://127.0.0.1:9/token/site/index.html';
  const f = await mount(t, file('site/index.html'), { api: { localPageUrl: async () => page } });
  f.window.HTMLDialogElement.prototype.showModal ??= function showModal() {
    this.open = true;
  };
  const answer = async (kind) => {
    const dialog = f.doc.querySelector('.file-launch-dialog');
    assert.ok(dialog, 'asked');
    await act(async () => dialog.querySelector(`button.${kind}`).click());
  };
  await f.press({ ctrlKey: true });
  await answer('secondary');
  setLinkOpenPlace('default-app');
  await f.press();
  assert.deepEqual(f.calls, []);
  await answer('primary');
  assert.deepEqual(f.calls, [['system browser', page]]);
});

test('a loopback page asks; any other web page goes to the system browser, Ctrl+click to the browser pane', async (t) => {
  const revealed = [];
  t.after(onBrowserPageRevealRequested(() => revealed.push('pane')));
  const pane = () => {
    const pages = [];
    onBrowserPageAddressRequested('s1', (url) => pages.push(url))();
    return pages;
  };
  await t.test('loopback', async (sub) => {
    const f = await mount(sub, file('http://localhost:3000/'));
    await f.press();
    await f.choose('default-app');
    assert.deepEqual(f.calls, [['system browser', 'http://localhost:3000/']]);
    await f.press({ ctrlKey: true });
    assert.deepEqual(pane(), ['http://localhost:3000/']);
    await f.middle();
    assert.equal(f.calls.length, 2);
  });
  await t.test('remote page', async (sub) => {
    const f = await mount(sub, file('https://example.com/a'));
    await f.press();
    assert.equal(f.menu(), null);
    await f.press({ ctrlKey: true });
    assert.deepEqual(pane(), ['https://example.com/a']);
    await f.middle();
    assert.deepEqual(f.calls, Array(2).fill(['system browser', 'https://example.com/a']));
  });
});

test('the right-click menu asks through Open, and offers Mixdog once presses go to the default app', async (t) => {
  const f = await mount(t, file('docs/report.docx'));
  await f.rightClick();
  assert.deepEqual(f.items(), ['Open', 'Open in default app', 'Reveal in Explorer', 'Copy path']);
  await f.choose('open');
  await f.choose('default-app');
  await f.rightClick();
  assert.deepEqual(f.items(), ['Open', 'Open in Mixdog', 'Reveal in Explorer', 'Copy path']);
  await f.choose('open-inside');
  assert.deepEqual(f.calls, [REPORT, EDITOR]);
});

test('a file named on a tool card asks too, and its menu never presses the card around it', async (t) => {
  let outer = 0;
  const f = await mount(t, React.createElement(LocalPathMention, { path: 'docs/report.docx' }, 'report.docx'), {
    onOuterClick: () => {
      outer += 1;
    },
  });
  await f.press();
  await f.choose('inside');
  assert.deepEqual(f.calls, [EDITOR]);
  assert.equal(outer, 0);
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
    for (const close of f.doc.querySelectorAll('.file-downloads button[aria-label^="Dismiss"]'))
      await act(async () => close.click());
  });
  await t.test('folder', async (sub) => {
    const f = await mount(sub, file('assets/'), { remote: true });
    await f.press();
    assert.equal(f.menu(), null);
    assert.deepEqual(f.calls, [['dock', PROJECT, 'assets']]);
  });
});

test('the phone link menu and the link itself show a Korean file name decoded', async (t) => {
  const href = 'docs/%EB%A7%A4%EC%B6%9C%20%EB%B3%B4%EA%B3%A0%EC%84%9C.docx';
  const f = await mount(t, file(href, href), { remote: true });
  assert.match(f.doc.querySelector('a').textContent, /매출 보고서\.docx$/);
  await f.rightClick();
  assert.equal(f.menu().getAttribute('aria-label'), '매출 보고서.docx');
});
