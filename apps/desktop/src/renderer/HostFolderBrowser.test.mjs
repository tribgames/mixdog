import assert from 'node:assert/strict';
import test from 'node:test';

test('HostFolderBrowser lists through listHostDirectories with no project and selects the canonical host path', async () => {
  const { installTestDom } = await import('./test-support/test-dom.mjs');
  const { dom } = installTestDom(null, {
    jsdom: { url: 'about:blank' },
    expose: ['navigator', 'HTMLElement', 'Event'],
  });
  const React = (await import('react')).default;
  const { act } = await import('react');
  const { createRoot } = await import('react-dom/client');
  const { HostFolderBrowser } = await import('./HostFolderBrowser.tsx');
  const asked = [];
  window.mixdogDesktop = {
    listProjectDir: async () => {
      throw new Error('Project is not available.');
    },
    listHostDirectories: async (path) => {
      asked.push(path);
      return path === ''
        ? { path: '/home/me', folders: ['code'], truncated: false }
        : { path, folders: [], truncated: false };
    },
  };
  const picked = [];
  const root = createRoot(dom.window.document.getElementById('root'));
  await act(async () => {
    root.render(
      React.createElement(HostFolderBrowser, { startPath: '', onSelect: (p) => picked.push(p), onCancel() {} })
    );
  });
  await act(async () => new Promise((resolve) => setTimeout(resolve, 10)));
  assert.deepEqual(asked, ['']);
  assert.equal(dom.window.document.querySelector('[role="alert"]'), null);
  const folder = [...dom.window.document.querySelectorAll('.host-folder-list button')][0];
  assert.match(folder.textContent, /code/);
  await act(async () => folder.click());
  await act(async () => new Promise((resolve) => setTimeout(resolve, 10)));
  assert.deepEqual(asked, ['', '/home/me/code']);
  const select = [...dom.window.document.querySelectorAll('button')].find(
    (b) => b.textContent === 'Select this folder'
  );
  await act(async () => select.click());
  assert.deepEqual(picked, ['/home/me/code']);
  await act(async () => root.unmount());
});
