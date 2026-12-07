import assert from 'node:assert/strict';
import test from 'node:test';
import { joinHostPath, parentHostPath } from './HostFolderBrowser.tsx';

test('parentHostPath walks up POSIX and Windows paths and stops at roots', () => {
  assert.equal(parentHostPath('/home/me/app'), '/home/me');
  assert.equal(parentHostPath('/home'), '/');
  assert.equal(parentHostPath('/'), null);
  assert.equal(parentHostPath('C:\\Users\\me\\app'), 'C:\\Users\\me');
  assert.equal(parentHostPath('C:\\Users'), 'C:\\');
  assert.equal(parentHostPath('C:\\'), null);
});

test('HostFolderBrowser still lets a typed folder be selected when listing is refused (no project yet)', async () => {
  const { installTestDom } = await import('./test-support/test-dom.mjs');
  const { dom } = installTestDom(null, {
    jsdom: { url: 'about:blank' },
    expose: ['navigator', 'HTMLElement', 'Event'],
  });
  const React = (await import('react')).default;
  const { act } = await import('react');
  const { createRoot } = await import('react-dom/client');
  const { HostFolderBrowser } = await import('./HostFolderBrowser.tsx');
  window.mixdogDesktop = {
    listProjectDir: async () => {
      throw new Error('Project is not available.');
    },
  };
  const picked = [];
  const root = createRoot(dom.window.document.getElementById('root'));
  await act(async () => {
    root.render(
      React.createElement(HostFolderBrowser, { startPath: '/home/me', onSelect: (p) => picked.push(p), onCancel() {} })
    );
  });
  await act(async () => new Promise((resolve) => setTimeout(resolve, 10)));
  assert.ok(dom.window.document.querySelector('[role="alert"]'));
  const select = [...dom.window.document.querySelectorAll('button')].find(
    (b) => b.textContent === 'Select this folder'
  );
  assert.equal(select.disabled, false);
  await act(async () => select.click());
  assert.deepEqual(picked, ['/home/me']);
  await act(async () => root.unmount());
});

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

test('HostFolderBrowser Cancel and Select read as live buttons with a touch-sized target on the phone', async (t) => {
  const { installTestDom } = await import('./test-support/test-dom.mjs');
  installTestDom(t, { actEnvironment: false });
  const { fileURLToPath } = await import('node:url');
  const puppeteer = (await import('puppeteer-core')).default;
  const React = (await import('react')).default;
  const { renderToStaticMarkup } = await import('react-dom/server');
  const { appStyles, measureIds, paintState } = await import('./test-support/app-styles.mjs');
  const { HostFolderBrowser } = await import('./HostFolderBrowser.tsx');
  const browserMarkup = renderToStaticMarkup(
    React.createElement(HostFolderBrowser, { startPath: '/home/me', onSelect() {}, onCancel() {} })
  );
  const browser = await puppeteer.launch({
    ...(process.env.CHROME_PATH ? { executablePath: process.env.CHROME_PATH } : { channel: 'chrome' }),
    headless: true,
  });
  t.after(() => browser.close());
  const page = await browser.newPage();
  await page.setViewport({ width: 412, height: 915 });
  // The add-project dialog's body around the browser (ProjectAddDialogHost.tsx, extension-detail.tsx).
  await page.setContent(
    `<!doctype html><html><head><style>${await appStyles()}</style></head><body>
      <section class="schedules-dialog extensions-dialog projects-add-dialog" data-dialog-width="compact" role="dialog">
        <form class="extensions-dialog-form"><div class="extensions-dialog-body">
          <div class="schedules-field"><span>Folder</span>${browserMarkup}</div>
        </div></form>
      </section></body></html>`
  );
  await page.addStyleTag({ path: fileURLToPath(new URL('./desktop/extension-dialog.css', import.meta.url)) });
  // The dialog's entry scale is not the resting size.
  await page.addStyleTag({ content: '* { animation: none !important; transition: none !important; }' });
  await page.evaluate(() => {
    const buttons = [...document.querySelectorAll('.host-folder-browser button')];
    for (const [id, label] of [
      ['browse-cancel', 'Cancel'],
      ['browse-select', 'Select this folder'],
    ]) {
      const button = buttons.find((entry) => entry.textContent === label);
      if (button) button.id = id;
    }
  });
  const ids = ['browse-cancel', 'browse-select'];
  for (const theme of ['dark', 'light']) {
    await paintState(page, { theme, phone: true });
    const boxes = await page.evaluate(
      (ids) => ({
        touch: Number.parseFloat(getComputedStyle(document.documentElement).getPropertyValue('--mx-touch')),
        buttons: ids.map((id) => {
          const button = document.getElementById(id);
          return { id, height: button?.getBoundingClientRect().height, opacity: getComputedStyle(button).opacity };
        }),
      }),
      ids
    );
    assert.ok(boxes.touch > 0, 'the phone defines its touch target size');
    for (const button of boxes.buttons) {
      assert.ok(button.height >= boxes.touch, `${theme} ${button.id}: ${button.height}px tall, under ${boxes.touch}px`);
      assert.equal(button.opacity, '1', `${theme} ${button.id} is not dimmed like a disabled control`);
    }
    for (const [id, probe] of Object.entries(await measureIds(page, ids))) {
      assert.ok(probe.ratio >= 4.5, `${theme} ${id}: ink ${probe.ink} on ${probe.background} is ${probe.ratio}:1`);
    }
  }
});

test('joinHostPath keeps the base separator style', () => {
  assert.equal(joinHostPath('/home/me', 'app'), '/home/me/app');
  assert.equal(joinHostPath('/', 'etc'), '/etc');
  assert.equal(joinHostPath('C:\\Users', 'me'), 'C:\\Users\\me');
  assert.equal(joinHostPath('C:\\', 'Users'), 'C:\\Users');
});
