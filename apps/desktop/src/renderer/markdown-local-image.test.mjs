import test from 'node:test';
import assert from 'node:assert/strict';
import React, { act } from 'react';
import { installTestDom } from './test-support/test-dom.mjs';
import MarkdownAstBody from './MarkdownAstBody';
import { parseMarkdownToHast } from './markdown-ast';
import { MarkdownOpenFileContext, MarkdownProjectContext, MarkdownSessionContext } from './MarkdownLink';

const PROJECT = 'C:/Project/conversation';
const FILES = ['output/a.png', 'output/b.svg', 'output/c.pptx', 'output/broken.png', 'output/d.png'];
const CopyControl = () => null;

async function mount(t, text, configure = () => {}, session = '') {
  const { dom, root } = installTestDom(t, { rootId: 'root' });
  const opened = [];
  const local = [];
  dom.window.HTMLDialogElement.prototype.showModal = function showModal() {
    this.open = true;
  };
  dom.window.HTMLDialogElement.prototype.close = function close() {
    this.open = false;
    this.dispatchEvent(new dom.window.Event('close'));
  };
  dom.window.mixdogDesktop = {
    listProjects: async () => [{ path: PROJECT, name: 'conversation' }],
    statProjectFile: async (_project, path) => {
      if (FILES.includes(path)) return { size: 10, mtimeMs: 1 };
      throw Object.assign(new Error('ENOENT'), { code: 'ENOENT' });
    },
    searchProjectFiles: async () => FILES,
    resolveLocalPaths: async ([absolutePath]) => {
      const relPath = absolutePath.slice(PROJECT.length + 1);
      if (!FILES.includes(relPath)) throw Object.assign(new Error('ENOENT'), { code: 'ENOENT' });
      return [{ absolutePath, dir: false, name: relPath, size: 10, projectPath: PROJECT, relPath }];
    },
    previewProjectFile: async (_project, path) => {
      if (path === 'output/broken.png') throw new Error('unsupported');
      return { url: `mixdog-media://preview/token/${path}`, kind: 'image', mime: 'image/png' };
    },
    openFilePath: async (...args) => {
      local.push(args);
    },
  };
  configure(dom.window.mixdogDesktop);
  const tree = React.createElement(
    MarkdownSessionContext.Provider,
    { value: session },
    React.createElement(
      MarkdownProjectContext.Provider,
      { value: PROJECT },
      React.createElement(
        MarkdownOpenFileContext.Provider,
        { value: (...args) => opened.push(args) },
        React.createElement(MarkdownAstBody, { root: parseMarkdownToHast(text), copyControl: CopyControl })
      )
    )
  );
  await act(async () => {
    root.render(tree);
  });
  await act(async () => new Promise((resolve) => setTimeout(resolve, 0)));
  const doc = dom.window.document;
  const press = (element, init = {}) =>
    act(async () => {
      element.dispatchEvent(new dom.window.MouseEvent('click', { bubbles: true, cancelable: true, ...init }));
    });
  return { dom, doc, opened, local, press, root, tree };
}

test('an image outside the Project is resolved for the conversation that links it, as its link is', async (t) => {
  const elsewhere = '/elsewhere/out.png';
  const f = await mount(
    t,
    `![x](${elsewhere})`,
    (api) => {
      const stat = api.statProjectFile;
      api.statProjectFile = async (project, path, token) =>
        project === '/elsewhere' ? { size: 10, mtimeMs: 1 } : stat(project, path, token);
      // A paired device's host finds a path outside every Project only in a conversation that links it.
      api.resolveLocalPaths = async ([absolutePath], sessionId) =>
        absolutePath === elsewhere && sessionId === 'session-1'
          ? [{ absolutePath, dir: false, name: 'out.png', size: 10, projectPath: '/elsewhere', relPath: 'out.png' }]
          : [];
    },
    'session-1'
  );
  assert.equal(
    f.doc.querySelector('.markdown-local-image img')?.getAttribute('src'),
    'mixdog-media://preview/token/out.png'
  );
});

test('an image shown again stands in the frame it had, however tall its picture is', async (t) => {
  const f = await mount(t, '![tall](output/a.png)', () => {}, 'session-frame');
  const sizes = { offsetWidth: 360, offsetHeight: 840 };
  for (const [name, value] of Object.entries(sizes))
    Object.defineProperty(f.dom.window.HTMLImageElement.prototype, name, { configurable: true, value });
  const frame = () => f.doc.querySelector('.markdown-local-image');
  await act(async () => frame().querySelector('img').dispatchEvent(new f.dom.window.Event('load')));
  await act(async () => f.root.render(null));
  await act(async () => f.root.render(f.tree));
  assert.ok(frame());
  assert.equal(frame().style.height, '');
});

test('non-image local targets and remote images keep their behavior', async (t) => {
  const f = await mount(t, '![deck](output/c.pptx)\n\n![remote](https://example.com/r.png)');
  assert.equal(f.doc.querySelector('.markdown-local-image'), null);
  assert.equal(f.doc.querySelector('a')?.getAttribute('href'), 'output/c.pptx');
  assert.equal(f.doc.querySelector('img')?.getAttribute('src'), 'https://example.com/r.png');
});
