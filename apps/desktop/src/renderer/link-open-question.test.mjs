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

test('on a phone the question names the long press, which opens the menu there', async (t) => {
  const f = await mount(t, file('docs/report.docx'), { remote: true });
  const { navigator } = globalThis;
  t.after(() => Object.defineProperty(globalThis, 'navigator', { configurable: true, value: navigator }));
  Object.defineProperty(globalThis, 'navigator', {
    configurable: true,
    value: { userAgent: 'Mozilla/5.0 (Linux; Android 15) Mobile', maxTouchPoints: 5 },
  });
  await f.press();
  assert.equal(
    f.doc.querySelector('.dock-scm-context-note').textContent,
    'Asked only once. Press and hold to change it.'
  );
});

test('dismissing the question opens and saves nothing, and the next press asks again', async (t) => {
  const f = await mount(t, file('docs/report.docx'));
  await f.press();
  await f.key('Escape');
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
      await f.rightClick();
      assert.deepEqual(f.items(), ['Open in Mixdog', 'Open in default app', 'Reveal in Explorer', 'Copy path']);
      assert.deepEqual(f.marked(), ['open-inside'], 'the press stays in Mixdog, and there is nothing to choose');
    });
  }
});

test('the menu of what only another program opens names that one alone', async (t) => {
  for (const path of ['dist/setup.exe', 'out/build.zip']) {
    await t.test(path, async (sub) => {
      const f = await mount(sub, file(path));
      await f.rightClick();
      assert.deepEqual(f.items(), ['Open in default app', 'Reveal in Explorer', 'Copy path']);
      assert.deepEqual(f.marked(), ['open-default']);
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
      assert.deepEqual(f.items(), ['Open in Mixdog', 'Open in default app', 'Reveal in Explorer', 'Copy path']);
      assert.deepEqual(f.marked(), ['open-inside']);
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
  await f.rightClick();
  assert.equal(f.items().at(-1), 'Open links and files with');
  assert.deepEqual(f.marked(), ['open-default']);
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

test('the menu of a folder on a server opens it in the file manager; a press never does', async (t) => {
  for (const href of ['file://host/share/docs/', '%5C%5Chost%5Cshare%5Cdocs']) {
    await t.test(href, async (sub) => {
      const f = await mount(sub, React.createElement(LocalPathMention, { path: href }, 'docs'), {
        api: { resolveLocalPaths: async () => [{ absolutePath: '//host/share/docs', dir: true }] },
      });
      setLinkOpenPlace('default-app');
      await f.press();
      await f.press({ ctrlKey: true });
      assert.deepEqual(f.calls, Array(2).fill(['dock', '//host/share/docs', '']));
      f.calls.length = 0;
      await f.rightClick();
      assert.deepEqual(f.marked(), ['open-inside']);
      await f.choose('open-default');
      assert.deepEqual(f.calls, [['os', '//host/share/docs', '.']]);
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

test('the menu names both openings, marks the one a press uses, and its last entry changes the choice', async (t) => {
  const f = await mount(t, file('docs/report.docx'));
  const ITEMS = [
    'Open in Mixdog',
    'Open in default app',
    'Reveal in Explorer',
    'Copy path',
    'Open links and files with',
  ];
  await f.rightClick();
  assert.deepEqual(f.items(), ITEMS);
  assert.deepEqual(f.marked(), [], 'nothing is marked while the press would ask');
  await f.choose('open-app');
  assert.deepEqual(
    rows(f.submenu()).map((item) => item.textContent),
    ['Mixdog', 'Default app']
  );
  assert.deepEqual(rows(f.submenu()).filter(checked), []);
  await f.choose('default-app');
  assert.equal(f.menu(), null);
  assert.equal(f.window.localStorage.getItem(LINK_OPEN_PLACE_KEY), 'default-app');
  assert.deepEqual(f.calls, [], 'choosing opens nothing');

  await f.press();
  await f.rightClick();
  assert.deepEqual(f.items(), ITEMS, 'the entries keep their places');
  assert.deepEqual(f.marked(), ['open-default']);
  await f.choose('open-inside');
  assert.deepEqual(f.calls, [REPORT, EDITOR]);
  assert.equal(getLinkOpenPlace(), 'default-app', 'opening once changes nothing');
});

test('the choice is reached by keyboard: arrow into the submenu, Escape back out of it, then out of the menu', async (t) => {
  const f = await mount(t, file('docs/report.docx'));
  setLinkOpenPlace('inside');
  await f.rightClick();
  await act(async () => f.doc.querySelector('[data-action-id="open-app"]').focus());
  await f.key('ArrowRight');
  assert.deepEqual(
    rows(f.submenu())
      .filter(checked)
      .map((item) => item.dataset.actionId),
    ['inside']
  );
  assert.equal(f.doc.activeElement, rows(f.submenu())[0]);
  await f.key('Escape');
  assert.equal(f.submenu(), null);
  assert.ok(f.menu());
  await f.key('Escape');
  assert.equal(f.menu(), null);
  assert.equal(getLinkOpenPlace(), 'inside');
});

test('a web link names both browsers; only a page that opens in either has the choice', async (t) => {
  t.after(onBrowserPageRevealRequested(() => {}));
  const LINK = ['Open in Mixdog', 'Open in new Mixdog tab', 'Open in default app', 'Copy link', 'Save link as…'];
  await t.test('loopback', async (sub) => {
    const f = await mount(sub, file('http://localhost:3000/', 'Shop'));
    setLinkOpenPlace('inside');
    await f.rightClick();
    assert.equal(f.menu().getAttribute('aria-label'), 'Shop');
    assert.deepEqual(f.items(), [...LINK, 'Open links and files with']);
    assert.deepEqual(f.marked(), ['open-inside']);
  });
  await t.test('remote page', async (sub) => {
    const f = await mount(sub, file('https://example.com/a'));
    setLinkOpenPlace('inside');
    await f.rightClick();
    assert.deepEqual(f.items(), LINK);
    assert.deepEqual(f.marked(), ['open-default'], 'whatever the choice');
    await f.choose('open-inside');
    const pages = [];
    onBrowserPageAddressRequested('s1', (url) => pages.push(url))();
    assert.deepEqual(pages, ['https://example.com/a']);
    assert.deepEqual(f.calls, []);
  });
  await t.test('loopback of a paired PC', async (sub) => {
    const f = await mount(sub, file('http://localhost:3000/'), { remote: true });
    await f.rightClick();
    assert.deepEqual(f.items(), ['Open in Mixdog', 'Open in new Mixdog tab', 'Copy link']);
    assert.deepEqual(f.marked(), ['open-inside']);
  });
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
  await f.rightClick();
  assert.equal(f.items().at(-1), 'Open links and files with');
  assert.deepEqual(f.marked(), ['open-inside']);
  await f.choose('open-default');
  assert.deepEqual(f.calls, [EDITOR, REPORT.slice(0, 4)]);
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

test('the phone link menu and the link itself show a Korean file name decoded', async (t) => {
  const href = 'docs/%EB%A7%A4%EC%B6%9C%20%EB%B3%B4%EA%B3%A0%EC%84%9C.docx';
  const f = await mount(t, file(href, href), { remote: true });
  assert.match(f.doc.querySelector('a').textContent, /매출 보고서\.docx$/);
  await f.rightClick();
  assert.equal(f.menu().getAttribute('aria-label'), '매출 보고서.docx');
});
