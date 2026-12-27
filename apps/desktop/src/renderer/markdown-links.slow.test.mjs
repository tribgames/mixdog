import test from 'node:test';
import assert from 'node:assert/strict';
import React, { act } from 'react';
import { installTestDom } from './test-support/test-dom.mjs';
import MarkdownBody from './MarkdownBody';
import {
  MarkdownOpenFileContext,
  MarkdownOpenFolderContext,
  MarkdownProjectContext,
  MarkdownSessionContext,
} from './MarkdownLink';
import { onBrowserPageAddressRequested, onBrowserPageRevealRequested } from './browser-page-request';
import { DESKTOP_TOAST_EVENT } from './desktop-toasts';
import { setLinkOpenPlace } from './link-open-place-preference';

const CopyControl = () => null;
function readableText(element) {
  const clone = element.cloneNode(true);
  for (const icon of clone.querySelectorAll('.seti-icon')) icon.remove();
  return clone.textContent;
}
const render = (text) => React.createElement(MarkdownBody, { text, copyControl: CopyControl });

async function mount(t, render, text, project = 'C:/Project/conversation', configure = () => {}) {
  const { dom, root } = installTestDom(t, { rootId: 'root' });
  // The first press asks where to open (link-open-question.test.mjs); these links open in Mixdog.
  setLinkOpenPlace('inside');
  const local = [];
  const external = [];
  const popups = [];
  const toasts = [];
  const opened = [];
  const files = [];
  const folders = [];
  // What main reports back: documents launch ('file'), folders open
  // ('folder'), anything else is handed to the editor ('editor').
  const openResult = (href) => (/[\\/]$/.test(href) || !/\.[a-z0-9]+$/i.test(href) ? 'folder' : 'file');
  dom.window.mixdogDesktop = {
    openLocalFileLink: async (...args) => {
      local.push(args);
      return openResult(args[1]);
    },
    openExternal: async (...args) => {
      external.push(args);
    },
    searchProjectFiles: async () => files.slice(),
  };
  dom.window.open = (...args) => {
    popups.push(args);
  };
  dom.window.addEventListener(DESKTOP_TOAST_EVENT, (event) => toasts.push(event.detail));
  const update = async (nextProject, nextText = text) =>
    act(async () => {
      root.render(
        React.createElement(
          MarkdownProjectContext.Provider,
          { value: nextProject },
          React.createElement(
            MarkdownOpenFolderContext.Provider,
            { value: fixture.dockFolders ? (...args) => folders.push(args) : null },
            React.createElement(
              MarkdownOpenFileContext.Provider,
              {
                value: (...args) => {
                  opened.push(args);
                },
              },
              render(nextText)
            )
          )
        )
      );
    });
  const links = () => [...dom.window.document.querySelectorAll('a')];
  const labels = () => links().map(readableText);
  const click = async (index = 0, options = {}, type = 'click') => {
    const event = new dom.window.MouseEvent(type, { bubbles: true, cancelable: true, button: 0, ...options });
    await act(async () => {
      links()[index].dispatchEvent(event);
    });
    return event;
  };
  const hover = async (index) => {
    await act(async () => {
      links()[index].dispatchEvent(new dom.window.MouseEvent('mouseover', { bubbles: true }));
    });
  };
  const fixture = { dom, local, external, popups, toasts, opened, folders, files, links, labels, click, hover, update };
  configure(fixture);
  await update(project);
  return fixture;
}

const PROJECT = 'C:/Project/conversation';

function installProjectFiles(f, entries) {
  const api = f.dom.window.mixdogDesktop;
  api.listProjects = async () => Object.keys(entries).map((path) => ({ path, name: path.split('/').at(-1) }));
  api.statProjectFile = async (project, path) => {
    if (entries[project]?.includes(path)) return { size: 10, mtimeMs: 1 };
    throw Object.assign(new Error(`ENOENT: ${project}/${path}`), { code: 'ENOENT' });
  };
  api.searchProjectFiles = async (project) => entries[project] || [];
  // Main's description of an absolute path: its deepest registered owner.
  api.resolveLocalPaths = async ([absolutePath]) => {
    const target = absolutePath.replace(/\/+$/, '');
    const root = Object.keys(entries)
      .filter((path) => target.toLowerCase().startsWith(`${path.toLowerCase()}/`))
      .sort((left, right) => right.length - left.length)[0];
    const relPath = root ? target.slice(root.length + 1) : '';
    if (!root || !entries[root].includes(relPath)) throw Object.assign(new Error('ENOENT'), { code: 'ENOENT' });
    if (absolutePath.endsWith('/')) return [{ absolutePath: target, dir: true, name: relPath, size: 0 }];
    return [
      { absolutePath: target, dir: false, name: relPath.split('/').at(-1), size: 10, projectPath: root, relPath },
    ];
  };
}

test('previewable links of a paired device or behind an access token keep their old route', async (t) => {
  const withSession = (text) =>
    React.createElement(MarkdownSessionContext.Provider, { value: 'sess-viz2' }, render(text));
  const f = await mount(t, withSession, '[p](docs/a.pdf)', PROJECT, (fixture) => {
    installProjectFiles(fixture, { [PROJECT]: ['docs/a.pdf'] });
    fixture.sent = [];
    fixture.dom.window.mixdogDesktop.visualizeCommand = async (command) => {
      fixture.sent.push(command);
    };
    fixture.dom.window.mixdogRemoteServer = 'wss://relay.example';
  });
  t.after(() => delete f.dom.window.mixdogRemoteServer);
  await f.click();
  assert.deepEqual(f.sent, []);
});

test(`files in another registered Project open without changing the conversation Project`, async (t) => {
  const other = 'C:/Project/GamerScroll';
  const f = await mount(
    t,
    render,
    [
      '`favicon.svg`',
      '[relative](assets/aiscroll-favicon.svg)',
      `[absolute](${other}/assets/aiscroll-favicon.svg)`,
      `[document](file:///${other}/output/report.pptx)`,
      `[source](${other}/src/app.ts:12)`,
      `[folder](${other}/output/)`,
      `[script](${other}/run.ps1)`,
    ].join('\n\n'),
    PROJECT,
    (f) =>
      installProjectFiles(f, {
        [PROJECT]: [],
        [other]: [
          'favicon.svg',
          'assets/aiscroll-favicon.svg',
          'output/report.pptx',
          'src/app.ts',
          'output',
          'run.ps1',
        ],
      })
  );
  for (let index = 0; index < 7; index++) await f.click(index);
  assert.deepEqual(f.opened, [
    [other, 'favicon.svg', undefined],
    [other, 'assets/aiscroll-favicon.svg', undefined],
    [other, 'assets/aiscroll-favicon.svg', undefined],
    [other, 'output/report.pptx', undefined],
    [other, 'src/app.ts', 12],
    [other, 'run.ps1', undefined],
  ]);
  assert.deepEqual(f.local, [[`${other}/output`, '.']]);
  assert.equal(f.links()[0].title, `${other}/favicon.svg`);
  assert.equal(f.toasts.length + f.external.length + f.popups.length, 0);
});

test(`explicit external paths open with file-scoped access, including file URLs and line numbers`, async (t) => {
  const outside = 'C:/private';
  const f = await mount(
    t,
    render,
    [
      '`C:/private/source.ts:12`',
      '[encoded](file:///C:/private/%ED%95%9C%EA%B8%80%20100%25%20%231.ts#L7)',
      '[document](C:/private/report.pdf)',
      '[folder](C:/private/output/)',
      '[script](C:/private/run.ps1)',
      '[posix](/tmp/outside.ts:9)',
    ].join('\n\n'),
    PROJECT,
    (f) => {
      installProjectFiles(f, { [PROJECT]: [] });
      const externalFiles = new Map([
        [`${outside}/source.ts`, ['source.ts', outside]],
        [`${outside}/한글 100% #1.ts`, ['한글 100% #1.ts', outside]],
        [`${outside}/report.pdf`, ['report.pdf', outside]],
        [`${outside}/run.ps1`, ['run.ps1', outside]],
        ['/tmp/outside.ts', ['outside.ts', '/tmp']],
      ]);
      f.dom.window.mixdogDesktop.resolveLocalPaths = async ([absolutePath]) => {
        if (absolutePath === `${outside}/output/`) {
          return [{ absolutePath: `${outside}/output`, dir: true, name: 'output', size: 0 }];
        }
        assert.ok(externalFiles.has(absolutePath), absolutePath);
        const [relPath, projectPath] = externalFiles.get(absolutePath);
        return [{ absolutePath, dir: false, projectPath, relPath, accessToken: `grant:${relPath}` }];
      };
      f.dom.window.mixdogDesktop.statProjectFile = async (project, path, token) => {
        if (externalFiles.has(`${project}/${path}`) && token === `grant:${path}`) return { size: 10, mtimeMs: 1 };
        throw Object.assign(new Error('ENOENT'), { code: 'ENOENT' });
      };
    }
  );
  assert.equal(f.links().length, 6);
  for (let index = 0; index < 6; index++) await f.click(index);
  assert.deepEqual(f.opened, [
    [outside, 'source.ts', 12, 'grant:source.ts'],
    [outside, '한글 100% #1.ts', 7, 'grant:한글 100% #1.ts'],
    [outside, 'report.pdf', undefined, 'grant:report.pdf'],
    [outside, 'run.ps1', undefined, 'grant:run.ps1'],
    ['/tmp', 'outside.ts', 9, 'grant:outside.ts'],
  ]);
  assert.deepEqual(f.local, [[`${outside}/output`, '.']]);
  assert.equal(f.toasts.length + f.external.length + f.popups.length, 0);
});

test(`partial paths find a unique suffix in registered Projects, never a fuzzy substitute`, async (t) => {
  const other = 'C:/Project/game';
  const f = await mount(
    t,
    render,
    [
      '[source](Server/ServerConnectionRecovery.cs:8)',
      '[ambiguous](Server/duplicate.cs)',
      '[missing](Server/missing.cs)',
    ].join('\n\n'),
    PROJECT,
    (f) =>
      installProjectFiles(f, {
        [PROJECT]: [],
        [other]: [
          'Assets/Scripts/Server/ServerConnectionRecovery.cs',
          'Assets/Scripts/Server/ServerConnectionRecovery.cs.bak',
          'a/Server/duplicate.cs',
          'b/Server/duplicate.cs',
          'Server/missing.cs.bak',
        ],
      })
  );
  await f.click(0);
  await f.click(1);
  await f.click(2);
  assert.deepEqual(f.opened, [[other, 'Assets/Scripts/Server/ServerConnectionRecovery.cs', 8]]);
  assert.match(f.toasts[0].details, /Several files/);
  assert.match(f.toasts[1].details, /File not found/);
});

test(`missing external, traversal and network files report not found without a namesake fallback`, async (t) => {
  const requests = [];
  const f = await mount(
    t,
    render,
    [
      '[missing](C:/private/missing.ts)',
      '[traversal](../../private/missing.ts)',
      '[network](file://server/share/missing.ts)',
      '[encoded network](/%2Fserver/share/missing.ts)',
    ].join('\n\n'),
    PROJECT,
    (f) => {
      installProjectFiles(f, { [PROJECT]: ['src/missing.ts'] });
      f.dom.window.mixdogDesktop.resolveLocalPaths = async (paths) => {
        requests.push(paths);
        throw Object.assign(new Error('ENOENT: external file is missing'), { code: 'ENOENT' });
      };
    }
  );
  for (let index = 0; index < 4; index++) await f.click(index);
  assert.deepEqual(requests, [
    ['C:/private/missing.ts'],
    ['C:/Project/conversation/../../private/missing.ts'],
    ['//server/share/missing.ts'],
    ['//server/share/missing.ts'],
  ]);
  assert.equal(f.toasts.length, 4);
  assert.ok(f.toasts.every((toast) => /File not found/.test(toast.details)));
  assert.equal(f.opened.length + f.local.length + f.popups.length, 0);
});

test(`missing local files do not guess between other Projects or escape registered roots`, async (t) => {
  const other = 'C:/Project/GamerScroll';
  const third = 'C:/Project/another';
  const f = await mount(
    t,
    render,
    [
      '[favicon.svg](./favicon.svg)',
      '[outside](C:/private/secret.svg)',
      '[traversal](../../private/secret.svg)',
      '[network](file://server/share/secret.svg)',
    ].join('\n\n')
  );
  installProjectFiles(f, { [PROJECT]: [], [other]: ['favicon.svg'], [third]: ['favicon.svg'] });
  await f.click(0);
  assert.match(f.toasts[0].details, /Several files/);
  assert.ok(f.toasts[0].details.includes(`${other}/favicon.svg`));
  assert.ok(f.toasts[0].details.includes(`${third}/favicon.svg`));
  await f.click(1);
  await f.click(2);
  await f.click(3);
  assert.equal(f.toasts.length, 4);
  assert.equal(f.opened.length + f.local.length, 0);
  installProjectFiles(f, { [PROJECT]: ['favicon.svg'], [other]: ['favicon.svg'] });
  await f.click(0);
  assert.deepEqual(f.opened, [[PROJECT, 'favicon.svg', undefined]]);
  assert.deepEqual(f.local, []);
});

test(`access failures are reported rather than redirected to another Project`, async (t) => {
  const f = await mount(t, render, '[favicon.svg](./favicon.svg)');
  installProjectFiles(f, { [PROJECT]: [], 'C:/Project/other': ['favicon.svg'] });
  f.dom.window.mixdogDesktop.statProjectFile = async () => {
    throw new Error('Path resolves outside the project.');
  };
  await f.click();
  assert.match(f.toasts[0].details, /Path resolves outside/);
  assert.equal(f.opened.length + f.local.length, 0);
});

test(`file mentions in prose and inline code become editor links with their line`, async (t) => {
  const f = await mount(
    t,
    render,
    [
      'Fixed src/runtime/agent.mjs:269 and `apps/desktop/src/main/ipc.ts` (line 12, col 4).',
      'Only `retry-classifier.mjs` (line 269) changed; see C:\\Project\\conversation\\docs\\notes.md#L7 too.',
      'Not links: https://example.com/docs/guide.md, node.js, and/or, v1.2/3.4, `npm/registry`.',
      '```\nsrc/skipped.ts:1\n```',
    ].join('\n\n'),
    PROJECT,
    (f) =>
      installProjectFiles(f, {
        [PROJECT]: [
          'src/runtime/agent.mjs',
          'apps/desktop/src/main/ipc.ts',
          'docs/notes.md',
          'src/runtime/agent/orchestrator/providers/retry-classifier.mjs',
          'src/x/retry-classifier.mjs.bak',
        ],
      })
  );
  assert.deepEqual(
    f.links().map((a) => a.getAttribute('href')),
    [
      'src/runtime/agent.mjs:269',
      'apps/desktop/src/main/ipc.ts:12:4',
      './retry-classifier.mjs:269',
      'C:\\Project\\conversation\\docs\\notes.md:7',
      'https://example.com/docs/guide.md',
    ]
  );
  // Every mention keeps the reply's own text: no icon, no file-name caption.
  assert.deepEqual(
    f
      .links()
      .slice(0, 4)
      .map((a) => a.textContent),
    [
      'src/runtime/agent.mjs:269',
      'apps/desktop/src/main/ipc.ts (line 12, col 4)',
      'retry-classifier.mjs (line 269)',
      'C:\\Project\\conversation\\docs\\notes.md#L7',
    ]
  );
  assert.ok(
    f
      .links()
      .slice(0, 4)
      .every((a) => a.className === 'markdown-path-link markdown-path-mention' && !a.querySelector('.seti-icon'))
  );
  assert.equal(f.links()[4].querySelector('.seti-icon').getAttribute('data-icon-kind'), 'external');
  assert.equal(f.links()[0].getAttribute('title'), 'C:/Project/conversation/src/runtime/agent.mjs:269');
  for (let index = 0; index < 4; index++) {
    assert.equal((await f.click(index)).defaultPrevented, true);
  }
  assert.deepEqual(f.opened, [
    [PROJECT, 'src/runtime/agent.mjs', 269],
    [PROJECT, 'apps/desktop/src/main/ipc.ts', 12, undefined, 4],
    [PROJECT, 'src/runtime/agent/orchestrator/providers/retry-classifier.mjs', 269],
    [PROJECT, 'docs/notes.md', 7],
  ]);
  await f.hover(2);
  assert.equal(
    f.links()[2].getAttribute('title'),
    'C:/Project/conversation/src/runtime/agent/orchestrator/providers/retry-classifier.mjs:269'
  );
  assert.equal(f.local.length + f.toasts.length, 0);
});

test(`local errors, absent desktop support and absent Project are visible, never navigated`, async (t) => {
  const f = await mount(t, render, '[file](output/archive.zip)');
  f.dom.window.mixdogDesktop.openLocalFileLink = async () => {
    throw new Error(
      "Error invoking remote method 'mixdog:open-local-file-link': Error: The file no longer exists: output/archive.zip"
    );
  };
  assert.equal((await f.click()).defaultPrevented, true);
  assert.match(f.toasts.at(-1).details, /The file no longer exists: output\/archive\.zip/);
  assert.doesNotMatch(f.toasts.at(-1).details, /invoking remote method|Error:/);
  delete f.dom.window.mixdogDesktop.openLocalFileLink;
  await f.click();
  assert.equal(f.toasts.length, 2);
  f.dom.window.mixdogDesktop.openLocalFileLink = async (...args) => {
    f.local.push(args);
  };
  await f.update('');
  await f.click();
  assert.equal(f.toasts.length, 3);
  assert.ok(f.toasts.every((toast) => toast.tone === 'error' && toast.text));
  assert.equal(f.local.length + f.popups.length, 0);
});

test(`local modified and auxiliary clicks cannot navigate the app`, async (t) => {
  const f = await mount(t, render, '[file](output/archive.zip)');
  assert.equal((await f.click(0, { ctrlKey: true })).defaultPrevented, true);
  assert.equal((await f.click(0, { button: 1 }, 'auxclick')).defaultPrevented, true);
  assert.equal(f.local.length, 1);
  assert.equal(f.popups.length, 0);
});

test(`web links retain browser handling and dangerous schemes stay sanitized`, async (t) => {
  const f = await mount(
    t,
    render,
    [
      '[web](https://example.com/report)',
      '[www](www.example.com)',
      '[unsafe](javascript:alert%281%29)',
      '[data](data:text/html,test)',
      '![local image](file:///C:/private/secret.png)',
    ].join('\n\n')
  );
  assert.equal((await f.click()).defaultPrevented, true);
  await f.click(1);
  assert.deepEqual(f.external, [['https://example.com/report'], ['https://www.example.com']]);
  assert.equal(f.local.length, 0);
  const disabled = [...f.dom.window.document.querySelectorAll('.markdown-link-pending')];
  assert.deepEqual(disabled.map(readableText), ['unsafe', 'data']);
  for (const item of disabled) {
    assert.equal(item.getAttribute('href'), null);
    assert.equal(item.getAttribute('aria-disabled'), 'true');
    await act(async () => item.dispatchEvent(new f.dom.window.MouseEvent('click', { bubbles: true })));
  }
  // A local image whose file is missing stays its original text.
  assert.equal(
    f.dom.window.document.querySelector('.markdown-path-missing').textContent,
    'file:///C:/private/secret.png'
  );
  assert.equal(f.external.length, 2);
  assert.equal(f.popups.length, 0);
  assert.notEqual(f.dom.window.document.querySelector('img')?.getAttribute('src'), 'file:///C:/private/secret.png');
  f.dom.window.mixdogDesktop.openExternal = async () => {
    throw new Error('browser unavailable');
  };
  await f.click();
  // The desktop bridge exists, so no tab is opened by the page; the failure is shown.
  assert.deepEqual(f.popups, []);
  assert.equal(f.toasts.length, 1);
  assert.equal(f.toasts[0].text, 'Unable to open file');
  assert.match(f.toasts[0].details, /browser unavailable/);
  // Only a surface without the bridge opens a tab itself.
  delete f.dom.window.mixdogDesktop.openExternal;
  await f.click();
  assert.deepEqual(f.popups, [['https://example.com/report', '_blank', 'noopener']]);
});

test(`remote web links open in the system browser, local ones in the session side browser`, async (t) => {
  const inSession = (text) => React.createElement(MarkdownSessionContext.Provider, { value: 'sess-web' }, render(text));
  const f = await mount(t, inSession, '[web](https://example.com/docs)\n\n[local](http://localhost:5173/app)');
  // No shell can reveal a pane: the system browser takes both.
  await f.click(0);
  await f.click(1);
  assert.deepEqual(f.external, [['https://example.com/docs'], ['http://localhost:5173/app']]);
  const revealed = [];
  const stopReveal = onBrowserPageRevealRequested(({ sessionId }) => revealed.push(sessionId));
  t.after(stopReveal);
  // With a pane up, a remote page still goes to the system browser, never the pane.
  await f.click(0);
  assert.deepEqual(revealed, []);
  assert.equal(f.external.length, 3);
  // The loopback page opens in the pane.
  await f.click(1);
  const loaded = [];
  onBrowserPageAddressRequested('sess-web', (url) => loaded.push(url))();
  assert.deepEqual(revealed, ['sess-web']);
  assert.deepEqual(loaded, ['http://localhost:5173/app']);
  assert.equal(f.external.length, 3);
  // Shift-click keeps the remote page in the in-app panel.
  await f.click(0, { shiftKey: true });
  const shifted = [];
  onBrowserPageAddressRequested('sess-web', (url) => shifted.push(url))();
  assert.deepEqual(revealed, ['sess-web', 'sess-web']);
  assert.deepEqual(shifted, ['https://example.com/docs']);
  assert.equal(f.external.length, 3);
});
