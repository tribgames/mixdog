// A paired device's PNG / PDF export (`exportForDevice`) while the desktop
// panel cannot draw: the window is hidden, so `capture` must never be used for
// what can be drawn off screen.
import assert from 'node:assert/strict';
import { mkdirSync, mkdtempSync, readFileSync, realpathSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import test from 'node:test';

import { exportTabBytes } from './host-export-path.ts';
import { createVisualizeService } from './service.ts';

const root = realpathSync(mkdtempSync(join(tmpdir(), 'mixdog-device-export-')));
const cwd = join(root, 'project');
const scratch = join(root, 'tmp');
for (const folder of [cwd, scratch]) mkdirSync(folder);
const savedTemp = { TMPDIR: process.env.TMPDIR, TEMP: process.env.TEMP, TMP: process.env.TMP };
// Export temp folders land in a private place the tests can list.
Object.assign(process.env, { TMPDIR: scratch, TEMP: scratch, TMP: scratch });
test.after(() => {
  for (const [name, value] of Object.entries(savedTemp)) {
    if (value === undefined) delete process.env[name];
    else process.env[name] = value;
  }
  rmSync(root, { recursive: true, force: true });
});

const PNG_HEADER = Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]);

function setup({ failRender = false, pageCount = 1 } = {}) {
  const requests = [];
  const documents = [];
  const pages = [];
  const renderers = {
    page: async (url, format) => {
      pages.push([url, format]);
      return Buffer.from(`PAGE:${format}`);
    },
    document: async (document) => {
      if (failRender) throw new Error('render failed');
      documents.push(document);
      return Buffer.from(`DOC${documents.length}`);
    },
    readFile: async (path) => readFileSync(path),
    mermaidSource: async () => 'window.mermaid = {};',
    documentPages: async (_file, pages) => {
      requests.push(pages);
      return {
        pageCount: pageCount,
        pages: pages.map((page) => ({ mime: 'image/png', bytes: Buffer.from(`P${page}`) })),
      };
    },
  };
  const deps = {
    windowAvailable: () => true,
    browserAvailable: () => true,
    preparePane: async () => 'fake://pane',
    publish: () => {},
    publishHost: () => {},
    watch: () => () => {},
    annotate: async () => [],
    // The panel is hidden: anything that reaches for it fails.
    capture: async () => {
      throw new Error('the panel is not on screen');
    },
    exportBytes: (_sessionId, tab, format, pane, files, onPagesCut) =>
      exportTabBytes(() => deps.capture(), tab, format, pane, files && { files, renderers, onPagesCut }),
    delay: async () => {},
    reloadDebounceMs: 5,
  };
  return { service: createVisualizeService(deps), documents, pages, requests };
}

const open = (service, input) => service.execute({ sessionId: 's1', cwd, action: 'open', input });
const exportOf = (service, tabId, format = 'png', pane = 0) =>
  service.exportForDevice({ sessionId: 's1', tabId, action: 'export', format, pane });
const bytesOf = (path) => readFileSync(path);
const dropExport = (path) => rmSync(join(path, '..'), { recursive: true, force: true });

test('an image file tab is sent as its own PNG bytes with the panel hidden', async () => {
  const bytes = Buffer.concat([PNG_HEADER, Buffer.from('pixels')]);
  writeFileSync(join(cwd, 'shot.png'), bytes);
  const { service, documents } = setup();
  await open(service, { targets: ['shot.png'] });
  const { path } = await exportOf(service, 'v1');
  assert.deepEqual(bytesOf(path), bytes);
  assert.equal(documents.length, 0);
  dropExport(path);
  service.dispose();
});
