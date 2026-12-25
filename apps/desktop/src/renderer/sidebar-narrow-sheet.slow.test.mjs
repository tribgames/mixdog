// The session list in the side panel of a PC window, which floats beside the rail as a narrower sheet up to 760px.
import assert from 'node:assert/strict';
import test from 'node:test';
import { fileURLToPath } from 'node:url';
import { appStyles } from './test-support/app-styles.mjs';
import { build, noLazyChunks } from './test-support/cached-build.mjs';
import { freshPage } from './test-support/shared-chrome.mjs';

const HARNESS = `
  import "./process-shim";
  import "./ui/tokens.css";
  import { createRoot } from "react-dom/client";
  import { SessionSidebar } from "./session-sidebar";
  import { WorkbenchSidePanel } from "./workbench-side-view-layout";

  window.mixdogDesktop = {
    sections: { core: async () => false, snapshot: async () => ({ status: "ready", entries: [] }), subscribe: () => () => {} },
    invokeCapability: async () => ({ value: { order: [] } }),
  };
  const now = Date.now();
  const sessions = ["one", "two"].map((id, index) => ({
    id, title: "Session " + id + " with a title longer than its row", preview: "", updatedAt: now - index * 60000,
    activityAt: now - index * 60000, messageCount: 2, cwd: "D:/x", classification: "task", projectPath: null, working: false,
  }));
  const noop = () => {};
  const none = async () => {};
  const views = ["sessions"];
  const descriptors = new Map(views.map((id) => [id, { id, label: id, icon: () => null }]));
  createRoot(document.getElementById("root")).render(
    <div className="sidebar-drawer-frame" data-state="open" data-motion="instant">
      <WorkbenchSidePanel side="left" open groups={[views]} activeRoot="sessions" onSelect={noop} descriptors={descriptors}
        renderView={() => (
          <SessionSidebar open sessions={sessions} sessionsReady projects={[]} selection={{ kind: "new" }}
            onNewTask={noop} onNewStudio={noop} onResumeSession={noop} onRenameSession={none} onArchiveSession={none}
            onFavoriteSession={none} onDeleteSession={none} onMoveSessionToProject={none} />
        )} />
    </div>
  );
`;

test('the session list, its header buttons and its rows stay inside the side panel of a PC window at every width', async (t) => {
  const assets = ['.woff', '.woff2', '.ttf', '.svg', '.png', '.jpg'].map((name) => [name, 'dataurl']);
  const [bundle, styles] = await Promise.all([
    build({
      stdin: { resolveDir: fileURLToPath(new URL('.', import.meta.url)), loader: 'tsx', contents: HARNESS },
      bundle: true,
      write: false,
      logLevel: 'error',
      format: 'iife',
      jsx: 'automatic',
      outdir: 'sidebar-narrow-sheet',
      define: { 'process.env.NODE_ENV': '"production"', 'import.meta.url': '"http://mixdog.test/assets/index.js"' },
      loader: { ...Object.fromEntries(assets), '.webm': 'file' },
      plugins: [noLazyChunks],
    }),
    appStyles(),
  ]);
  const text = (type) => bundle.outputFiles.filter((file) => file.path.endsWith(type)).map((file) => file.text);
  const page = await freshPage(t);
  await page.setRequestInterception(true);
  page.on('request', (request) =>
    request.respond({
      contentType: 'text/html',
      body: '<!doctype html><html data-mixdog-theme="basic"><body><div id="root" style="display:flex;height:100vh"></div></body></html>',
    })
  );
  await page.setViewport({ width: 700, height: 700 });
  await page.goto('http://mixdog.test/');
  await page.addStyleTag({ content: [styles, ...text('.css')].join('\n') });
  await page.addScriptTag({ content: text('.js').join('\n') });
  await page.waitForSelector('.session-row');
  for (const width of [500, 700, 760, 761, 1000]) {
    await page.setViewport({ width, height: 700 });
    const seen = await page.evaluate(() => {
      const panel = document.querySelector('.workbench-side-panel').getBoundingClientRect();
      const parts = [...document.querySelectorAll('.session-panel-header button, .session-row, .session-row *')]
        .map((node) => [node.className?.baseVal ?? node.className, node.getBoundingClientRect()])
        .filter(([, box]) => box.width > 0);
      return {
        parts: parts.length,
        cut: parts
          .filter(([, box]) => box.left < panel.left || box.right > panel.right)
          .map(([name, box]) => `${name}: ${box.left}-${box.right} in ${panel.left}-${panel.right}`),
      };
    });
    assert.ok(seen.parts > 6, `${width}px: ${seen.parts} parts`);
    assert.deepEqual(seen.cut, [], `${width}px`);
  }
});
