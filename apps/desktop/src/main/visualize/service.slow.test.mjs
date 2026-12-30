import assert from 'node:assert/strict';
import {
  existsSync,
  mkdirSync,
  mkdtempSync,
  readdirSync,
  readFileSync,
  realpathSync,
  renameSync,
  rmSync,
  statSync,
  symlinkSync,
  utimesSync,
  writeFileSync,
} from 'node:fs';
import { tmpdir } from 'node:os';
import { isAbsolute, join } from 'node:path';
import test from 'node:test';

import { filePreviewServable, registerFilePreview, resolveFilePreview } from '../file-preview.ts';
import { createCoreLocalPages, setCoreLocalPages } from '../core-local-pages.ts';
import { localPageUrl, pageAssetType } from './test-fixtures/page-server-stand-in.ts';
import { VisualizeBridgeServer } from './bridge-server.ts';
import { createDesktopVisualize } from './host.ts';
import { createVisualizeService } from './service.ts';
import { remoteVisualizeState } from '../../shared/visualize.ts';
import { parseVisualizeRequest, resolveCaptureOutput } from './targets.ts';
import { visualizeOverlayScript } from './overlay-script.ts';

// The core page server stands behind coreLocalPages(); here the visualize tests' stand-in answers the same calls.
setCoreLocalPages(
  createCoreLocalPages(async (name, args) => {
    if (name === 'localPageUrlIn') {
      const [root, rel] = args;
      return localPageUrl(root, rel);
    }
    if (name === 'localPageAssetType') return pageAssetType(...args);
    if (name === 'localPageVirtualIn') return localPageUrl('', 'index.html');
    throw new Error(`unexpected core call ${name}`);
  })
);

function workspace() {
  const root = mkdtempSync(join(tmpdir(), 'mixdog-visualize-'));
  const cwd = join(root, 'project');
  mkdirSync(join(cwd, 'site'), { recursive: true });
  writeFileSync(join(cwd, 'site', 'index.html'), '<h1>hi</h1>');
  writeFileSync(join(cwd, 'report.docx'), 'docx');
  writeFileSync(join(cwd, 'chart.png'), 'png');
  writeFileSync(join(cwd, 'paper.pdf'), 'pdf');
  writeFileSync(join(cwd, 'notes.txt'), 'text');
  writeFileSync(join(root, 'secret.html'), '<p>outside</p>');
  return { root, cwd, cleanup: () => rmSync(root, { recursive: true, force: true }) };
}

function fakeDeps(overrides = {}) {
  const events = [];
  const watched = new Map();
  const prepared = [];
  let browser = true;
  const deps = {
    windowAvailable: () => true,
    browserAvailable: () => browser,
    async preparePane(target) {
      prepared.push(target.kind);
      return `fake://${target.kind}/${target.label}?${prepared.length}`;
    },
    publish: (event) => events.push(event),
    watch(path, onChange) {
      watched.set(path, onChange);
      return () => watched.delete(path);
    },
    async annotate(_sessionId, tab, marks) {
      return tab.panes.flatMap((pane, index) =>
        pane.kind === 'html'
          ? [
              {
                pane: pane.label,
                result: {
                  invalid: [],
                  marks: marks
                    .filter((mark) => mark.pane === index)
                    .map((mark) => ({ selector: mark.selector, label: mark.label ?? '', count: 1 })),
                },
              },
            ]
          : []
      );
    },
    capture: async () => Buffer.from('PNGDATA'),
    delay: async () => {},
    reloadDebounceMs: 5,
    ...overrides,
  };
  return { deps, events, watched, prepared, setBrowser: (value) => (browser = value) };
}

test('requests are validated before anything runs', () => {
  const cwd = tmpdir();
  assert.throws(() => parseVisualizeRequest(null), /must be an object/);
  assert.throws(() => parseVisualizeRequest({ sessionId: '../x', cwd, action: 'open' }), /sessionId is invalid/);
  assert.throws(() => parseVisualizeRequest({ sessionId: 's1', cwd: 'relative', action: 'open' }), /absolute/);
  assert.throws(() => parseVisualizeRequest({ sessionId: 's1', cwd, action: 'zap' }), /action must be/);
  assert.throws(() => parseVisualizeRequest({ sessionId: 's1', cwd, action: 'open', input: { targets: [] } }), /1-3/);
  assert.throws(
    () => parseVisualizeRequest({ sessionId: 's1', cwd, action: 'open', input: { targets: ['a', 'b', 'c', 'd'] } }),
    /1-3/
  );
  assert.throws(
    () =>
      parseVisualizeRequest({
        sessionId: 's1',
        cwd,
        action: 'annotate',
        input: { tab: 'v1', clear: true, remove: ['a'] },
      }),
    /exactly one/
  );
  assert.throws(
    () =>
      parseVisualizeRequest({ sessionId: 's1', cwd, action: 'annotate', input: { tab: 'v1', add: [{ label: 'x' }] } }),
    /selector/
  );
  assert.deepEqual(
    parseVisualizeRequest({
      sessionId: 's1',
      cwd,
      action: 'annotate',
      input: { tab: 'v1', add: [{ selector: '#a', label: 'Hero' }] },
    }).op,
    { add: [{ selector: '#a', label: 'Hero' }] }
  );
  assert.equal(parseVisualizeRequest({ sessionId: 's1', cwd, action: 'close' }).tab, undefined);
});

test("a sub-agent's or room member's open lands in its owner conversation's panel", async () => {
  const { cwd, cleanup } = workspace();
  const { deps, events } = fakeDeps({
    ownerSessionId: (sessionId) => ({ sess_child: 'sess_lead', sess_member: 'sess_room' })[sessionId] ?? sessionId,
  });
  const service = createVisualizeService(deps);
  try {
    const opened = await service.execute({
      sessionId: 'sess_child',
      cwd,
      action: 'open',
      input: { targets: ['site/index.html'] },
    });
    assert.match(opened.text, /\bas tab v1\b/);
    assert.match(
      opened.text,
      /\nShown in the side panel of session sess_lead \(the conversation this agent works for\)\.$/
    );
    assert.equal(events.at(-1).sessionId, 'sess_lead', 'published to the listed owner');
    assert.equal(events.at(-1).reveal, true);
    assert.deepEqual(
      service.snapshot().map((state) => [state.sessionId, state.tabs.map((tab) => tab.id)]),
      [['sess_lead', ['v1']]],
      'no tab under the unlisted child session'
    );
    assert.equal(opened.ownerSessionId, 'sess_lead', 'the owner rides as a field for the chat cards');
    // The owner's card of the tab reopens the file from any folder: the answer names it as resolved, beside the
    // target as asked.
    assert.equal(opened.tabs[0].target, 'site/index.html');
    assert.equal(opened.tabs[0].paths.length, 1);
    assert.ok(isAbsolute(opened.tabs[0].paths[0]), opened.tabs[0].paths[0]);
    assert.equal(realpathSync(opened.tabs[0].paths[0]), realpathSync(join(cwd, 'site/index.html')));
    // Its later actions find the tab under the owner too.
    const closed = await service.execute({ sessionId: 'sess_child', cwd, action: 'close', input: { tab: 'v1' } });
    assert.match(closed.text, /^Closed visualize tab v1\./);
    // A room member's opens go to the room's own conversation.
    await service.execute({ sessionId: 'sess_member', cwd, action: 'open', input: { targets: ['chart.png'] } });
    assert.equal(events.at(-1).sessionId, 'sess_room');
    // A top-level session is its own owner: no note.
    const own = await service.execute({ sessionId: 's1', cwd, action: 'open', input: { targets: ['chart.png'] } });
    assert.doesNotMatch(own.text, /Shown in the side panel of session/);
    assert.equal(own.ownerSessionId, undefined);
  } finally {
    service.dispose();
    await service.settled();
    cleanup();
  }
});

test('open reuses tabs, splits panes, reloads on change, and closes', async () => {
  const { cwd, cleanup } = workspace();
  const { deps, events, watched } = fakeDeps();
  const service = createVisualizeService(deps);
  try {
    const first = await service.execute({
      sessionId: 's1',
      cwd,
      action: 'open',
      input: { targets: ['site/index.html'] },
    });
    assert.deepEqual(first.tabs, [{ id: 'v1', label: 'site', kind: 'html', target: 'site/index.html' }]);
    assert.match(first.text, /site\/index\.html \(html\)/);
    const opened = events.at(-1);
    assert.equal(opened.reveal, true);
    assert.equal(opened.state.active, 'v1');
    assert.equal(opened.state.tabs[0].panes[0].kind, 'html');

    const split = await service.execute({
      sessionId: 's1',
      cwd,
      action: 'open',
      input: { targets: ['report.docx', 'paper.pdf', 'chart.png'], label: 'Compare' },
    });
    assert.deepEqual(split.tabs, [
      { id: 'v2', label: 'Compare', kind: 'split', target: 'report.docx | paper.pdf | chart.png' },
    ]);
    assert.deepEqual(
      events.at(-1).state.tabs[1].panes.map((pane) => [pane.kind, pane.label]),
      [
        ['document', 'report.docx'],
        ['pdf', 'paper.pdf'],
        ['image', 'chart.png'],
      ]
    );

    // Same targets again: the existing tab comes back, not a new one.
    const again = await service.execute({
      sessionId: 's1',
      cwd,
      action: 'open',
      input: { targets: ['site/index.html'] },
    });
    assert.equal(again.tabs[0].id, 'v1');
    assert.equal(service.snapshot()[0].tabs.length, 2);

    // A watched file change reloads that tab (debounced) in place: the
    // event names the updated tab and asks for no reveal (only an open does).
    const before = service.snapshot()[0].tabs.find((tab) => tab.id === 'v1').revision;
    const change = [...watched.entries()].find(([path]) => path.endsWith('index.html'))[1];
    const eventsBefore = events.length;
    writeFileSync(join(cwd, 'site', 'index.html'), '<h1>changed</h1>');
    change();
    change();
    await service.settled();
    const reloaded = events.slice(eventsBefore).findLast((event) => event.updated);
    assert.equal(reloaded.updated, 'v1');
    assert.equal(reloaded.reveal, undefined);
    assert.equal(
      events.slice(eventsBefore).some((event) => event.reveal),
      false
    );
    assert.equal(reloaded.state.tabs.find((tab) => tab.id === 'v1').revision, before + 1);

    // Other sessions never see this session's tabs.
    assert.match(
      (await service.execute({ sessionId: 's2', cwd, action: 'close', input: {} })).text,
      /No visualize tabs/
    );
    await assert.rejects(
      service.execute({ sessionId: 's2', cwd, action: 'close', input: { tab: 'v1' } }),
      /no visualize tab "v1"/
    );

    const closed = await service.execute({ sessionId: 's1', cwd, action: 'close', input: { tab: 'v2' } });
    assert.deepEqual(
      closed.tabs.map((tab) => tab.id),
      ['v1']
    );
    assert.equal(watched.size, 1);
    const all = await service.execute({ sessionId: 's1', cwd, action: 'close', input: {} });
    assert.match(all.text, /Closed 1 visualize tab/);
    assert.equal(watched.size, 0);
    assert.deepEqual(events.at(-1).state.tabs, []);
  } finally {
    service.dispose();
    await service.settled();
    cleanup();
  }
});

test('web URLs go to the browser panel alone; failures are errors', async () => {
  const { cwd, cleanup } = workspace();
  const { deps, events, setBrowser } = fakeDeps();
  const service = createVisualizeService(deps);
  try {
    const opened = await service.execute({
      sessionId: 's1',
      cwd,
      action: 'open',
      input: { targets: ['http://localhost:3000/'] },
    });
    assert.equal(opened.tabs[0].kind, 'url');
    assert.deepEqual(events.at(-1), {
      sessionId: 's1',
      openUrl: 'http://localhost:3000/',
      openRequestId: events.at(-1).openRequestId,
    });
    assert.ok(events.at(-1).openRequestId);
    // No page exists yet in this fake panel: the result never offers the
    // visualize id as a browser tab (the browser tool's `v1` is its first page).
    assert.doesNotMatch(opened.text, /\(tab v1\)/);
    assert.match(opened.text, /list_tabs/);
    await assert.rejects(
      service.execute({
        sessionId: 's1',
        cwd,
        action: 'open',
        input: { targets: ['http://localhost:3000/', 'chart.png'] },
      }),
      /opens alone/
    );
    await assert.rejects(
      service.execute({ sessionId: 's1', cwd, action: 'capture', input: { tab: opened.tabs[0].id, output: 'a.png' } }),
      /browser tool/
    );
    setBrowser(false);
    await assert.rejects(
      service.execute({ sessionId: 's1', cwd, action: 'open', input: { targets: ['https://example.com'] } }),
      /Browser Use/
    );
    // A failed file resolution leaves no tab behind.
    await assert.rejects(
      service.execute({ sessionId: 's1', cwd, action: 'open', input: { targets: ['chart.png', '../missing.html'] } }),
      /target not found/
    );
    assert.equal(service.snapshot().length, 0);
  } finally {
    service.dispose();
    await service.settled();
    cleanup();
  }
});

test('a parent folder swapped for a link outside its recorded root stops serving and closes the tab', async () => {
  const { root, cwd, cleanup } = workspace();
  mkdirSync(join(cwd, 'media'));
  writeFileSync(join(cwd, 'media', 'pic.png'), 'inside');
  mkdirSync(join(root, 'outside'));
  writeFileSync(join(root, 'outside', 'pic.png'), 'outside');
  const { deps, events, watched } = fakeDeps();
  const service = createVisualizeService(deps);
  try {
    const realCwd = realpathSync(cwd);
    const preview = registerFilePreview(join(realCwd, 'media', 'pic.png'), 'v1', { root: realCwd });
    const record = resolveFilePreview(new URL(preview.url).pathname.split('/')[1]);
    assert.equal(await filePreviewServable(record), true);
    await service.execute({ sessionId: 's1', cwd, action: 'open', input: { targets: ['media/pic.png'] } });
    assert.equal(service.snapshot()[0].tabs.length, 1);

    renameSync(join(cwd, 'media'), join(cwd, 'media-old'));
    symlinkSync(join(root, 'outside'), join(cwd, 'media'), 'junction');
    // Serving re-resolves the registered path and fails closed.
    assert.equal(await filePreviewServable(record), false);
    // The reload re-resolves the target inside the root recorded at open and
    // closes the tab instead of adopting the folder the link points to.
    [...watched.values()][0]();
    await service.settled();
    assert.deepEqual(events.at(-1).state.tabs, []);
    assert.deepEqual(
      service.snapshot().flatMap((state) => state.tabs),
      []
    );
    assert.deepEqual(
      service.snapshot()[0].history.map((item) => item.open),
      [false]
    );
    assert.equal(watched.size, 0);
  } finally {
    service.dispose();
    await service.settled();
    cleanup();
  }
});

test('a restore after the page folder was swapped for a link to another folder writes nothing there', async () => {
  const { root, cwd, cleanup } = workspace();
  const design = join(root, 'elsewhere', 'design');
  const unrelated = join(root, 'unrelated');
  mkdirSync(design, { recursive: true });
  mkdirSync(unrelated);
  const pic = join(design, 'pic.png');
  writeFileSync(pic, 'one');
  writeFileSync(join(unrelated, 'pic.png'), 'victim');
  const { deps, events, watched } = fakeDeps({ versions: { directory: join(root, 'app-data', 'visualize-versions') } });
  const service = createVisualizeService(deps);
  const latest = () => events.filter((event) => event.state).at(-1).state.tabs[0];
  const command = (rest) => service.command({ sessionId: 's1', tabId: 'v1', ...rest });
  try {
    await service.execute({ sessionId: 's1', cwd, action: 'open', input: { targets: [pic] } });
    writeFileSync(pic, 'two');
    [...watched.values()][0]();
    await service.settled();
    assert.deepEqual(
      latest().versions.map((version) => version.n),
      [1, 2]
    );
    await command({ action: 'version', version: 1 });
    // The page's folder now links to a folder the tab never recorded.
    renameSync(design, `${design}-old`);
    symlinkSync(unrelated, design, 'junction');
    await assert.rejects(
      command({ action: 'restore', version: 1 }),
      /v1 was not restored: target resolves outside the folder recorded for it/
    );
    assert.equal(readFileSync(join(unrelated, 'pic.png'), 'utf8'), 'victim', 'the unrelated file is untouched');
    assert.deepEqual(readdirSync(unrelated), ['pic.png']);
    assert.equal(readFileSync(join(`${design}-old`, 'pic.png'), 'utf8'), 'two');
  } finally {
    service.dispose();
    await service.settled();
    cleanup();
  }
});

test('a two-folder tab confirms each style.css by its own folder: one never authorizes the other', async () => {
  const { root, cwd, cleanup } = workspace();
  const { deps, events, watched } = fakeDeps({ versions: { directory: join(root, 'app-data', 'visualize-versions') } });
  const service = createVisualizeService(deps);
  const folder = (name) => join(root, 'elsewhere', name);
  const page = (name) => join(folder(name), 'index.html');
  const css = (name) => join(folder(name), 'style.css');
  for (const name of ['a', 'b']) {
    mkdirSync(folder(name), { recursive: true });
    writeFileSync(page(name), `<link rel="stylesheet" href="style.css"><h1>${name} one</h1>`);
    writeFileSync(css(name), 'h1{color:red}');
  }
  const latest = () => events.filter((event) => event.state).at(-1).state.tabs[0];
  const command = (rest) => service.command({ sessionId: 's1', tabId: 'v1', ...rest });
  const files = () => ['a', 'b'].flatMap((name) => [readFileSync(page(name), 'utf8'), readFileSync(css(name), 'utf8')]);
  try {
    await service.execute({ sessionId: 's1', cwd, action: 'open', input: { targets: [page('a'), page('b')] } });
    for (const name of ['a', 'b'])
      writeFileSync(page(name), `<link rel="stylesheet" href="style.css"><h1>${name} two</h1>`);
    writeFileSync(css('a'), 'h1{color:blue}');
    [...watched.values()][0]();
    await service.settled();
    assert.deepEqual(
      latest().versions.map((version) => version.n),
      [1, 2]
    );
    await command({ action: 'version', version: 1 });
    // Only a's stylesheet differs from v1, named with its folder (b keeps one too).
    assert.deepEqual(latest().restoreAssets, ['style.css (a)']);

    // b's stylesheet changes after the confirm listed only a's.
    writeFileSync(css('b'), 'h1{color:green}');
    const before = files();
    await assert.rejects(
      command({ action: 'restore', version: 1, assets: ['style.css (a)'] }),
      /v1 was not restored: it would also overwrite style\.css \(b\), which the confirmation did not list/
    );
    assert.deepEqual(files(), before, "a's confirmation wrote nothing, b's file least of all");
    // The reverse: b's confirmation does not authorize a's file.
    await assert.rejects(
      command({ action: 'restore', version: 1, assets: ['style.css (b)'] }),
      /it would also overwrite style\.css \(a\),/
    );
    // A bare name authorizes neither root's file.
    await assert.rejects(command({ action: 'restore', version: 1, assets: ['style.css'] }), /was not restored/);
    assert.deepEqual(files(), before);
    assert.deepEqual(latest().restoreAssets, ['style.css (a)', 'style.css (b)']);

    // b back as v1 kept it: restoring with a's confirmation writes a's file only.
    writeFileSync(css('b'), 'h1{color:red}');
    const old = new Date(Date.now() - 60_000);
    utimesSync(css('b'), old, old);
    const bStamp = statSync(css('b')).mtimeMs;
    await command({ action: 'restore', version: 1, assets: ['style.css (a)'] });
    assert.equal(readFileSync(css('a'), 'utf8'), 'h1{color:red}');
    assert.match(readFileSync(page('a'), 'utf8'), /a one/);
    assert.equal(statSync(css('b')).mtimeMs, bStamp, "b's stylesheet was not written");
  } finally {
    service.dispose();
    await service.settled();
    cleanup();
  }
});

test('a rejected capture output creates no folder outside cwd through a link', async () => {
  const { root, cwd, cleanup } = workspace();
  try {
    mkdirSync(join(root, 'elsewhere'));
    symlinkSync(join(root, 'elsewhere'), join(cwd, 'out-link'), 'junction');
    await assert.rejects(resolveCaptureOutput(cwd, 'out-link/deep/er/shot.png'), /outside the working directory/);
    assert.equal(existsSync(join(root, 'elsewhere', 'deep')), false);
  } finally {
    cleanup();
  }
});

test('rapid writes settle into one reload and one version, updated in place without a reveal', async (t) => {
  const { root, cwd, cleanup } = workspace();
  const { deps, events, watched, prepared } = fakeDeps({
    versions: { directory: join(root, 'app-data', 'visualize-versions') },
    reloadDebounceMs: 40,
  });
  const service = createVisualizeService(deps);
  const page = join(cwd, 'site', 'index.html');
  const latest = () => events.filter((event) => event.state).at(-1).state.tabs[0];
  try {
    await service.execute({ sessionId: 's1', cwd, action: 'open', input: { targets: ['site/index.html'] } });
    assert.deepEqual(
      latest().versions.map((version) => version.n),
      [1]
    );
    const opened = events.at(-1);
    assert.equal(opened.reveal, true, 'an open still reveals its tab');
    const preparedBefore = prepared.length;
    const revisionBefore = latest().revision;
    const eventsBefore = events.length;
    const change = [...watched.entries()].find(([path]) => path.endsWith('index.html'))[1];
    t.mock.timers.enable({ apis: ['setTimeout'] });
    for (let write = 1; write <= 5; write += 1) {
      writeFileSync(page, `<h1>write ${write}</h1>`);
      change();
      t.mock.timers.tick(8);
    }
    t.mock.timers.tick(40);
    t.mock.timers.reset();
    await service.settled();
    assert.equal(prepared.length - preparedBefore, 1, 'one reload for the burst');
    assert.equal(latest().revision, revisionBefore + 1);
    assert.deepEqual(
      latest().versions.map((version) => version.n),
      [1, 2],
      'one version per settled update'
    );
    const published = events.slice(eventsBefore);
    assert.equal(
      published.some((event) => event.reveal),
      false,
      'a content update never reveals'
    );
    assert.equal(published.filter((event) => event.updated === 'v1').length, 1);
  } finally {
    service.dispose();
    await service.settled();
    cleanup();
  }
});

test('a tab whose folder is deleted and recreated shows a removed state, then reloads and re-arms its watch', async () => {
  const { cwd, cleanup } = workspace();
  const { deps, events, watched } = fakeDeps({ reloadDebounceMs: 20 });
  let watches = 0;
  const watch = deps.watch;
  deps.watch = (path, onChange) => {
    watches += 1;
    return watch(path, onChange);
  };
  const service = createVisualizeService(deps);
  const site = join(cwd, 'site');
  const latest = () => events.filter((event) => event.state).at(-1).state.tabs[0];
  const until = async (done) => {
    while (!done()) await new Promise((resolve) => setTimeout(resolve, 20));
  };
  try {
    await service.execute({ sessionId: 's1', cwd, action: 'open', input: { targets: ['site/index.html'] } });
    const revision = latest().revision;
    const armed = watches;
    // The agent removes the whole folder: the one change event is all the dead watch reports.
    rmSync(site, { recursive: true, force: true });
    [...watched.values()][0]();
    await until(() => latest().missing === true);
    assert.equal(latest().revision, revision, 'the last view is not replaced by a broken one');
    assert.deepEqual(
      remoteVisualizeState({
        sessionId: 's1',
        active: 'v1',
        tabs: [{ ...latest(), remoteLabel: 'x', cwd, panes: [] }],
      }).tabs[0].missing,
      true,
      'a paired device is told too'
    );
    // Seconds later the file is written again; no watch event ever arrives.
    await new Promise((resolve) => setTimeout(resolve, 150));
    mkdirSync(site, { recursive: true });
    writeFileSync(join(site, 'index.html'), '<h1>back</h1>');
    await until(() => latest().missing !== true);
    assert.equal(latest().revision, revision + 1, 'the recreated file reloads the tab');
    assert.ok(watches > armed, 'the watch is armed again for the new folder');
    assert.equal(latest().problems, undefined);
  } finally {
    service.dispose();
    await service.settled();
    cleanup();
  }
});

test('version history: kept on change, shown read-only, compared, restored, path-free remotely', async () => {
  const { root, cwd, cleanup } = workspace();
  const versionsDir = join(root, 'app-data', 'visualize-versions');
  const { deps, events, watched } = fakeDeps({
    versions: { directory: versionsDir },
    // The URL names the file the pane loads, so a kept version is visible.
    preparePane: async (target) => `fake://${target.root}|${target.path}`,
  });
  const service = createVisualizeService(deps);
  const page = join(cwd, 'site', 'index.html');
  const open = (input = {}) =>
    service.execute({ sessionId: 's1', cwd, action: 'open', input: { targets: ['site/index.html'], ...input } });
  const command = (rest) => service.command({ sessionId: 's1', tabId: 'v1', ...rest });
  const latest = () => events.filter((event) => event.state).at(-1).state.tabs[0];
  const numbers = () => latest().versions.map((version) => version.n);
  const paneFile = (pane) => readFileSync(pane.url.split('|')[1], 'utf8');
  const reload = async () => {
    [...watched.entries()].find(([path]) => path.endsWith('index.html'))[1]();
    await service.settled();
  };
  try {
    let result = await open();
    assert.deepEqual(numbers(), [1]);
    assert.equal(latest().version, null);
    assert.doesNotMatch(result.text, /version/);

    await reload();
    assert.deepEqual(numbers(), [1], 'an unchanged reload keeps no version');
    writeFileSync(page, '<h1>two</h1>');
    await reload();
    assert.deepEqual(numbers(), [1, 2]);
    result = await open();
    assert.match(result.text, /2 versions kept \(v1–v2\)/);

    // An old version shows its kept bytes, read-only; live reloads wait.
    await command({ action: 'version', version: 1 });
    let tab = latest();
    assert.equal(tab.version, 1);
    assert.equal(tab.panes.length, 1);
    assert.equal(tab.panes[0].version, 1);
    assert.equal(paneFile(tab.panes[0]), '<h1>hi</h1>');
    assert.ok(tab.panes[0].url.startsWith(`fake://${realpathSync(versionsDir)}`), 'served from the app data folder');
    const paused = tab.revision;
    writeFileSync(page, '<h1>three</h1>');
    await reload();
    assert.equal(latest().revision, paused, 'live reloads pause while a kept version is shown');
    assert.deepEqual(numbers(), [1, 2]);

    // Compare: the kept version beside live.
    await command({ action: 'version', version: 1, compare: true });
    tab = latest();
    assert.equal(tab.compare, true);
    assert.deepEqual(
      tab.panes.map((pane) => pane.version ?? 'live'),
      [1, 'live']
    );
    assert.equal(paneFile(tab.panes[0]), '<h1>hi</h1>');
    assert.deepEqual(numbers(), [1, 2], 'the live side still waits');

    // Back to live catches up on the change made meanwhile.
    await command({ action: 'version', version: null });
    tab = latest();
    assert.equal(tab.version, null);
    assert.equal(tab.compare, undefined);
    assert.deepEqual(numbers(), [1, 2, 3]);
    assert.equal(paneFile(tab.panes[0]), '<h1>three</h1>');

    // Restore writes the kept bytes back; they become the newest version.
    await command({ action: 'version', version: 1 });
    await command({ action: 'restore', version: 1 });
    assert.equal(readFileSync(page, 'utf8'), '<h1>hi</h1>');
    tab = latest();
    assert.equal(tab.version, null);
    assert.deepEqual(
      tab.versions.map((version) => [version.n, version.label ?? '']),
      [
        [1, ''],
        [2, ''],
        [3, ''],
        [4, 'Restored from v1'],
      ]
    );

    // The tool opens a kept version on request, and names the kept ones.
    result = await open({ version: 2 });
    assert.match(result.text, /Showing kept version v2 of 4 \(v1–v4\), read-only/);
    assert.equal(latest().version, 2);
    // The tab was already opened (and published) live: a version it does not
    // keep is a note of the result, never an error after the fact.
    result = await open({ version: 9 });
    assert.match(result.text, /\bas tab v1\b/);
    assert.match(
      result.text,
      /Version not shown: tab v1 has no version 9; kept versions: 1, 2, 3, 4; tab v1 shows the live files\./
    );
    assert.equal(latest().version, null);

    // Remote clients: the versions and kept-version panes, never a host path.
    await command({ action: 'version', version: 2, compare: true });
    const host = service.hostSnapshot()[0];
    assert.equal(host.tabs[0].panes[0].root.startsWith(realpathSync(versionsDir)), true);
    assert.equal(host.tabs[0].panes[1].root, realpathSync(cwd));
    const remote = remoteVisualizeState(host);
    const json = JSON.stringify(remote);
    for (const path of [root, realpathSync(root)]) {
      assert.equal(json.includes(path) || json.includes(JSON.stringify(path).slice(1, -1)), false, 'no host path');
    }
    assert.deepEqual(
      remote.tabs[0].versions.map((version) => version.n),
      [1, 2, 3, 4]
    );
    assert.equal(remote.tabs[0].version, 2);
    assert.equal(remote.tabs[0].compare, true);
    assert.deepEqual(
      remote.tabs[0].panes.map((pane) => [pane.target, pane.version ?? 'live', pane.url]),
      [
        ['site/index.html', 2, ''],
        ['site/index.html', 'live', ''],
      ]
    );

    result = await service.execute({ sessionId: 's1', cwd, action: 'close', input: { tab: 'v1' } });
    assert.match(result.text, /Its 4 kept versions were discarded/);
  } finally {
    service.dispose();
    await service.settled();
    cleanup();
  }
});

/** A tab on site/index.html (linking `css`) with v1 = (`one`, red) and
 *  v2 = (`two`, blue), for the restore tests. */
async function pageWithTwoVersions(cssRel, options = {}) {
  const space = workspace();
  const { deps, events, watched } = fakeDeps({
    versions: { directory: join(space.root, 'app-data', 'visualize-versions') },
    ...options,
  });
  const service = createVisualizeService(deps);
  const page = join(space.cwd, 'site', 'index.html');
  const css = join(space.cwd, 'site', ...cssRel.split('/'));
  mkdirSync(join(css, '..'), { recursive: true });
  const write = (word, color) => {
    writeFileSync(page, `<link rel="stylesheet" href="${cssRel}"><h1>${word}</h1>`);
    writeFileSync(css, `h1{color:${color}}`);
  };
  write('one', 'red');
  await service.execute({ sessionId: 's1', cwd: space.cwd, action: 'open', input: { targets: ['site/index.html'] } });
  write('two', 'blue');
  [...watched.values()][0]();
  await service.settled();
  return {
    ...space,
    service,
    page,
    css,
    events,
    watched,
    latest: () => events.filter((event) => event.state).at(-1).state.tabs[0],
    command: (rest) => service.command({ sessionId: 's1', tabId: 'v1', ...rest }),
  };
}

test('restore also writes the kept page assets that changed, once the confirm listed them', async () => {
  const { service, page, css, latest, command, cleanup } = await pageWithTwoVersions('style.css');
  try {
    assert.deepEqual(
      latest().versions.map((version) => version.n),
      [1, 2]
    );
    await command({ action: 'version', version: 1 });
    assert.deepEqual(latest().restoreAssets, ['site/style.css'], 'the confirm lists the shared stylesheet');
    assert.deepEqual(remoteVisualizeState(service.hostSnapshot()[0]).tabs[0].restoreAssets, ['site/style.css']);

    // A changed asset the confirm did not list refuses the whole restore.
    await assert.rejects(
      command({ action: 'restore', version: 1 }),
      /v1 was not restored: it would also overwrite site\/style\.css, which the confirmation did not list/
    );
    assert.match(readFileSync(page, 'utf8'), /two/);
    assert.equal(readFileSync(css, 'utf8'), 'h1{color:blue}');

    await command({ action: 'restore', version: 1, assets: ['site/style.css'] });
    assert.match(readFileSync(page, 'utf8'), /one/);
    assert.equal(readFileSync(css, 'utf8'), 'h1{color:red}', 'the page looks as it did');
    const tab = latest();
    assert.equal(tab.version, null);
    assert.equal(tab.restoreAssets, undefined);
    assert.deepEqual(
      tab.versions.map((version) => [version.n, version.label ?? '']),
      [
        [1, ''],
        [2, ''],
        [3, 'Restored from v1'],
      ]
    );
  } finally {
    service.dispose();
    await service.settled();
    cleanup();
  }
});

test('a restore writes nothing once a folder became a link outside cwd after validation', async () => {
  const { root, cwd, service, page, latest, command, cleanup } = await pageWithTwoVersions('css/style.css');
  const outside = join(root, 'outside');
  mkdirSync(outside);
  writeFileSync(join(outside, 'style.css'), 'outside');
  try {
    await command({ action: 'version', version: 1 });
    assert.deepEqual(latest().restoreAssets, ['site/css/style.css']);
    renameSync(join(cwd, 'site', 'css'), join(cwd, 'site', 'css-old'));
    symlinkSync(outside, join(cwd, 'site', 'css'), 'junction');
    await assert.rejects(
      command({ action: 'restore', version: 1, assets: ['site/css/style.css'] }),
      /v1 was not restored: site\/css\/style\.css is outside the working directory/
    );
    assert.equal(readFileSync(join(outside, 'style.css'), 'utf8'), 'outside');
    assert.deepEqual(readdirSync(outside), ['style.css']);
    assert.match(readFileSync(page, 'utf8'), /two/, 'fails closed: not even the page was written');
    assert.equal(latest().version, 1);
  } finally {
    service.dispose();
    await service.settled();
    cleanup();
  }
});

test('an absolute-path open puts no host path anywhere in the remote state', async () => {
  const { root, cwd, cleanup } = workspace();
  const hostEvents = [];
  const { deps } = fakeDeps({ publishHost: (event) => hostEvents.push(event) });
  const service = createVisualizeService(deps);
  const remote = () => [
    ...hostEvents.filter((event) => event.state).map((event) => remoteVisualizeState(event.state)),
    ...service.hostSnapshot().map(remoteVisualizeState),
  ];
  const leaks = (states) => {
    const json = JSON.stringify(states);
    // Both separators: JSON escapes backslashes, so check raw and escaped forms.
    return [root, realpathSync(root), cwd].some(
      (path) => json.includes(path) || json.includes(JSON.stringify(path).slice(1, -1))
    );
  };
  try {
    const page = join(cwd, 'site', 'index.html');
    await service.execute({ sessionId: 's1', cwd, action: 'open', input: { targets: [page] } });
    await service.execute({
      sessionId: 's1',
      cwd,
      action: 'open',
      input: { targets: [join(cwd, 'chart.png'), 'paper.pdf'], label: 'Charts from C:\\work\\charts' },
    });
    await service.execute({
      sessionId: 's1',
      cwd,
      action: 'open',
      input: { targets: [join(cwd, 'report.docx')], label: 'see C:\\Users\\me\\report.docx' },
    });
    await service.execute({ sessionId: 's1', cwd, action: 'open', input: { targets: ['chart.png'], label: 'Chart' } });
    const states = remote();
    assert.equal(leaks(states), false, 'no absolute host path in any remote field');
    const tabs = states.at(-1).tabs;
    assert.deepEqual(
      tabs.map((tab) => [tab.label, tab.panes.map((pane) => pane.target)]),
      [
        ['site', ['site/index.html']],
        ['chart.png · paper.pdf', ['chart.png', 'paper.pdf']],
        ['report.docx', ['report.docx']],
        ['Chart', ['chart.png']],
      ]
    );
    // The daemon's copy still has the files it serves.
    assert.equal(service.hostSnapshot()[0].tabs[0].panes[0].path, realpathSync(page));
  } finally {
    service.dispose();
    await service.settled();
    cleanup();
  }
});

function desktopHarness() {
  const { cwd, cleanup } = workspace();
  const screen = { minimized: false, bodyShown: false, remoteViewer: false };
  const injected = [];
  const network = {};
  const frame = {
    url: '',
    isDestroyed: () => false,
    async executeJavaScript(script) {
      injected.push(script);
      return { invalid: [], marks: [] };
    },
  };
  const window = {
    isDestroyed: () => false,
    isMinimized: () => screen.minimized,
    isVisible: () => true,
    webContents: {
      id: 7,
      isDestroyed: () => false,
      getZoomFactor: () => 1,
      capturePage: async () => ({ isEmpty: () => false, toPNG: () => Buffer.from('PNG') }),
      once() {},
      on(name, listener) {
        if (name === 'will-frame-navigate') network.navigate = listener;
      },
      session: {
        webRequest: {
          onBeforeRequest: (_filter, listener) => (network.before = listener),
          onCompleted: (_filter, listener) => (network.completed = listener),
          onErrorOccurred: (_filter, listener) => (network.failed = listener),
        },
      },
      send(_channel, event) {
        const pane = event.state?.tabs[0]?.panes[0];
        if (pane) frame.url = pane.url;
      },
      // The rect query and the hit-test query answer differently: a rect, or whether the body is uncovered.
      executeJavaScript: async (script) => {
        if (script.includes('elementFromPoint')) return screen.bodyShown ? true : null;
        return screen.bodyShown ? { x: 0, y: 0, width: 10, height: 10 } : null;
      },
      mainFrame: { framesInSubtree: [frame] },
    },
  };
  const remoteEvents = [];
  const service = createDesktopVisualize({
    window: () => window,
    invokeDesktopOperation: async () => {
      throw new Error('unused');
    },
    browserAvailable: () => true,
    publishRemote: (event) => remoteEvents.push(event),
    remoteViewing: async (sessionId) => screen.remoteViewer && sessionId === 's1',
  });
  const open = async () => {
    await service.execute({ sessionId: 's1', cwd, action: 'open', input: { targets: ['site/index.html'] } });
    assert.ok(frame.url.startsWith('http://127.0.0.1:'));
  };
  const annotate = () =>
    service.execute({ sessionId: 's1', cwd, action: 'annotate', input: { tab: 'v1', add: [{ selector: 'h1' }] } });
  const problems = () => remoteEvents.at(-1).state.tabs[0].problems;
  const cancelled = (details) => {
    let result;
    network.before({ webContentsId: 7, referrer: '', resourceType: 'xhr', ...details }, (answer) => (result = answer));
    return result.cancel;
  };
  return { cwd, cleanup, screen, injected, network, frame, remoteEvents, service, open, annotate, problems, cancelled };
}

test('outside network is refused for visualize pages only, filed as problems, and lifted per tab by the toggle', async () => {
  const { cleanup, frame, remoteEvents, service, open, problems, cancelled } = desktopHarness();
  try {
    await open();
    assert.equal(remoteEvents.at(-1).state.tabs[0].networkAllowed, true, 'allowed by default');
    // A paired device's view carries it too: its frame drops the block on it.
    assert.equal(remoteVisualizeState(remoteEvents.at(-1).state).tabs[0].networkAllowed, true);
    await service.command({ sessionId: 's1', tabId: 'v1', action: 'network', allow: false });
    const page = { url: frame.url, isDestroyed: () => false, parent: null };
    const child = { url: 'https://ads.example/frame.html', isDestroyed: () => false, parent: page };
    const appFrame = { url: 'file:///C:/app/index.html', isDestroyed: () => false, parent: null };
    assert.equal(
      cancelled({
        webContentsId: 99,
        frame: { url: frame.url, isDestroyed: () => false, parent: null },
        url: 'https://cdn.example.com/lib.js',
      }),
      true,
      'a lease page is judged by its frame, in whichever window it was opened'
    );
    assert.equal(cancelled({ frame: page, url: 'https://cdn.example.com/lib.js', resourceType: 'script' }), true);
    assert.equal(cancelled({ frame: page, url: 'wss://live.example.com/socket', resourceType: 'webSocket' }), true);
    assert.equal(
      cancelled({ frame: child, url: 'https://tracker.example/p.gif', resourceType: 'image' }),
      true,
      'a nested frame'
    );
    assert.equal(
      cancelled({ frame: null, referrer: frame.url, url: 'http://localhost:3000/api', resourceType: 'xhr' }),
      true,
      'by referrer'
    );
    assert.equal(
      cancelled({ frame: page, url: new URL('app.js', frame.url).href, resourceType: 'script' }),
      false,
      'its own lease'
    );
    assert.equal(cancelled({ frame: appFrame, url: 'https://api.github.com/user' }), false, 'the app UI');
    assert.equal(cancelled({ frame: null, url: 'https://example.com/' }), false, 'a request of no visualize page');
    assert.equal(
      cancelled({
        frame: { url: 'http://127.0.0.1:1/other/x.html', isDestroyed: () => false, parent: null },
        url: 'https://example.com/',
      }),
      false
    );
    assert.deepEqual(
      problems()
        .filter((problem) => problem.kind === 'blocked-network')
        .map((problem) => problem.message),
      [
        'cdn.example.com (xhr)',
        'cdn.example.com (script)',
        'live.example.com (webSocket)',
        'tracker.example (image)',
        'localhost:3000 (xhr)',
      ]
    );
    assert.equal(remoteEvents.at(-1).state.tabs[0].networkAllowed, undefined);
    assert.equal(remoteVisualizeState(remoteEvents.at(-1).state).tabs[0].networkAllowed, undefined);

    // A paired device's page frame enforces the same block with a CSP and files
    // each refusal as the very same problem; a local address files nothing.
    const filed = problems().length;
    await service.command({
      sessionId: 's1',
      tabId: 'v1',
      action: 'blocked',
      pane: 0,
      url: 'https://fonts.example/f.woff2',
      resource: 'font',
    });
    await service.command({
      sessionId: 's1',
      tabId: 'v1',
      action: 'blocked',
      pane: 0,
      url: 'data:,x',
      resource: 'image',
    });
    assert.equal(problems().length, filed + 1);
    assert.deepEqual([problems().at(-1).kind, problems().at(-1).message], ['blocked-network', 'fonts.example (font)']);

    // The user's toggle lifts the block for this tab alone, reloads it (the
    // blocked problems are gone) and can be turned off again.
    const revision = remoteEvents.at(-1).state.tabs[0].revision;
    await service.command({ sessionId: 's1', tabId: 'v1', action: 'network', allow: true });
    assert.equal(remoteEvents.at(-1).state.tabs[0].networkAllowed, true);
    assert.equal(remoteEvents.at(-1).state.tabs[0].revision, revision + 1);
    assert.equal(problems(), undefined);
    // A network-enabled tab still files a genuine CSP refusal of the paired device's frame
    // (the relay preview CSP refuses wss:) as a blocked-network problem.
    await service.command({
      sessionId: 's1',
      tabId: 'v1',
      action: 'blocked',
      pane: 0,
      url: 'wss://live.example/socket',
      resource: 'webSocket',
    });
    assert.deepEqual(
      problems().map((problem) => [problem.kind, problem.message]),
      [['blocked-network', 'live.example (webSocket)']]
    );
    const reloaded = { url: frame.url, isDestroyed: () => false, parent: null };
    assert.notEqual(reloaded.url, page.url, 'a reload serves a fresh lease');
    assert.equal(
      cancelled({ frame: reloaded, url: 'https://cdn.example.com/lib.js', resourceType: 'script' }),
      false,
      'allowed'
    );
    assert.equal(
      cancelled({ frame: page, url: 'https://cdn.example.com/lib.js', resourceType: 'script' }),
      false,
      'the earlier lease too'
    );
    await service.command({ sessionId: 's1', tabId: 'v1', action: 'network', allow: false });
    assert.equal(remoteEvents.at(-1).state.tabs[0].networkAllowed, undefined);
    assert.equal(
      cancelled({
        frame: { ...reloaded, url: frame.url },
        url: 'https://cdn.example.com/lib.js',
        resourceType: 'script',
      }),
      true,
      'blocked again'
    );
  } finally {
    service.dispose();
    await service.settled();
    cleanup();
  }
});

test('a pane frame stays blocked and owned after it navigates itself, and the app frames are never affected', async () => {
  const { cleanup, frame, network, service, open, problems, cancelled } = desktopHarness();
  try {
    await open();
    await service.command({ sessionId: 's1', tabId: 'v1', action: 'network', allow: false });
    const topFrame = { url: 'file:///C:/app/index.html', isDestroyed: () => false, parent: null };
    const paneFrame = (url) => ({ url, frameTreeNodeId: 41, isDestroyed: () => false, parent: topFrame });
    const evil = { url: 'https://evil.example/x', resourceType: 'xhr' };
    assert.equal(cancelled({ frame: paneFrame(frame.url), ...evil }), true, 'seen at its lease: claimed');
    assert.equal(
      cancelled({ frame: paneFrame('blob:http://127.0.0.1:1/9f8e'), ...evil }),
      true,
      'after a blob: navigation'
    );
    assert.equal(cancelled({ frame: paneFrame('data:text/html,<p>x'), ...evil }), true, 'after a data: navigation');
    assert.equal(cancelled({ frame: paneFrame('about:blank'), ...evil }), true, 'after an about: navigation');
    assert.equal(
      cancelled({
        frame: {
          url: 'blob:http://127.0.0.1:1/other',
          frameTreeNodeId: 77,
          isDestroyed: () => false,
          parent: topFrame,
        },
        ...evil,
      }),
      false,
      'a blob: frame that was never a pane'
    );
    assert.equal(cancelled({ frame: topFrame, ...evil }), false, 'the app UI');
    const navigate = (url, over = {}) => {
      const event = { isMainFrame: false, frame: paneFrame(frame.url), url, initiator: paneFrame(frame.url), ...over };
      event.preventDefault = () => (event.prevented = true);
      network.navigate(event);
      return event.prevented === true;
    };
    assert.equal(navigate('blob:http://127.0.0.1:1/9f8e'), true);
    assert.equal(navigate('data:text/html;base64,PHA+eDwvcD4='), true);
    assert.equal(navigate('https://example.com/'), true);
    assert.equal(navigate(new URL('other.html', frame.url).href), false, 'within its lease');
    assert.equal(navigate('about:blank'), false);
    assert.equal(navigate('https://example.com/', { isMainFrame: true }), false, 'the app window itself');
    assert.equal(
      navigate('https://example.com/', { frame: { ...topFrame, frameTreeNodeId: 5 }, initiator: topFrame }),
      false,
      'a frame of no pane'
    );
    assert.deepEqual(
      problems()
        .filter((problem) => problem.kind === 'blocked-navigation')
        .map((problem) => problem.message.slice(0, 5)),
      ['blob:', 'data:', 'https']
    );
    // The app pointing the iframe elsewhere (initiator: the main frame) is its
    // own business and releases the frame; pointing it back reclaims it.
    assert.equal(navigate('file:///C:/app/paper.pdf', { initiator: topFrame }), false);
    assert.equal(cancelled({ frame: paneFrame('blob:http://127.0.0.1:1/9f8e'), ...evil }), false, 'released');
    assert.equal(navigate(frame.url, { initiator: topFrame }), false);
    assert.equal(cancelled({ frame: paneFrame('blob:http://127.0.0.1:1/9f8e'), ...evil }), true, 'reclaimed');
  } finally {
    service.dispose();
    await service.settled();
    cleanup();
  }
});

/** Deps whose HTML panes get page-server-shaped URLs with a fresh lease each time. */
function leaseDeps(overrides = {}) {
  let leases = 0;
  const fake = fakeDeps({
    async preparePane(target) {
      leases += 1;
      return `http://127.0.0.1:4321/${String(leases).padStart(32, '0')}/${target.target}`;
    },
    ...overrides,
  });
  return fake;
}

const OPEN_PAGE = { sessionId: 's1', action: 'open', input: { targets: ['site/index.html'] } };

test('remote state carries page problems without host paths or page-server URLs', async () => {
  const { root, cwd, cleanup } = workspace();
  const hostEvents = [];
  const { deps } = leaseDeps({ publishHost: (event) => hostEvents.push(event) });
  const service = createVisualizeService(deps);
  try {
    await service.execute({ ...OPEN_PAGE, cwd });
    const url = service.snapshot()[0].tabs[0].panes[0].url;
    const prefix = url.slice(0, url.indexOf('/site/') + 1);
    service.reportConsole({
      level: 'error',
      message: `Failed to fetch ${prefix}data.json from ${join(cwd, 'site', 'index.html')} via C:\\Users\\me\\secret.txt`,
      sourceId: `${prefix}site/app.js`,
      lineNumber: 9,
      frameUrl: url,
    });
    const states = [
      ...hostEvents.filter((event) => event.state).map((event) => remoteVisualizeState(event.state)),
      ...service.hostSnapshot().map(remoteVisualizeState),
    ];
    const json = JSON.stringify(states);
    for (const leak of [root, realpathSync(root), cwd, '127.0.0.1', '4321', 'Users']) {
      assert.equal(json.includes(leak) || json.includes(JSON.stringify(leak).slice(1, -1)), false, `leaked ${leak}`);
    }
    const [problem] = states.at(-1).tabs[0].problems;
    assert.equal(problem.source, 'site/app.js');
    assert.match(problem.message, /^Failed to fetch data\.json from /);
    assert.match(problem.message, /secret\.txt$/);
    assert.deepEqual(Object.keys(problem).sort(), ['count', 'kind', 'line', 'message', 'pane', 'source']);
    // A state without problems stays as it was.
    assert.equal('problems' in states[0].tabs[0], false);

    // The client view also reduces whatever a host state still carries.
    const host = service.hostSnapshot()[0];
    const raw = {
      ...host,
      tabs: [
        {
          ...host.tabs[0],
          problems: [{ ...problem, message: `x ${prefix}a.css`, source: `${prefix}a.css`, path: join(cwd, 'x') }],
        },
      ],
    };
    const client = remoteVisualizeState(raw).tabs[0].problems[0];
    assert.deepEqual([client.message, client.source, 'path' in client], ['x a.css', 'a.css', false]);
  } finally {
    service.dispose();
    await service.settled();
    cleanup();
  }
});

test('check requests are validated', () => {
  const cwd = tmpdir();
  assert.deepEqual(parseVisualizeRequest({ sessionId: 's1', cwd, action: 'check', input: { tab: 'v2' } }).tab, 'v2');
  assert.throws(() => parseVisualizeRequest({ sessionId: 's1', cwd, action: 'check', input: {} }), /tab must be/);
  assert.throws(
    () => parseVisualizeRequest({ sessionId: 's1', cwd, action: 'zap' }),
    /annotate, capture, export, check/
  );
});

test('the overlay script carries its operation as JSON only', () => {
  const script = visualizeOverlayScript([{ selector: '"]); alert(1); //', label: '</script>' }]);
  assert.match(script, /\(\[\{"selector":"\\"\]\); alert\(1\); \/\/","label":"\\u003c\/script>"\}\]\)$/);
  assert.equal(script.includes('</script'), false);
  assert.match(script, /attachShadow/);
});

test('the visualize bridge publishes its discovery file and answers flat results', async () => {
  const dataDirectory = mkdtempSync(join(tmpdir(), 'mixdog-visualize-bridge-'));
  const discoveryPath = join(dataDirectory, 'visualize-bridge.json');
  const { cwd, cleanup } = workspace();
  const { deps } = fakeDeps();
  const service = createVisualizeService(deps);
  const { promise: readyPromise, resolve: ready } = Promise.withResolvers();
  const server = new VisualizeBridgeServer({
    dataDirectory,
    execute: (command) => service.execute(command),
    onReady: ready,
  });
  try {
    server.start();
    await readyPromise;
    const discovery = JSON.parse(readFileSync(discoveryPath, 'utf8'));
    const post = (body, token = discovery.token) =>
      fetch(`http://127.0.0.1:${discovery.port}/command`, {
        method: 'POST',
        headers: { authorization: `Bearer ${token}`, 'content-type': 'application/json' },
        body: JSON.stringify(body),
      });
    const request = { sessionId: 's1', cwd, action: 'open', input: { targets: ['site/index.html'] } };
    assert.equal((await post(request, 'wrong')).status, 401);
    const opened = await (await post(request)).json();
    assert.equal(opened.ok, true);
    assert.equal(opened.tabs[0].id, 'v1');
    assert.equal(typeof opened.text, 'string');
    assert.equal(opened.value, undefined);
    const outside = await (await post({ ...request, input: { targets: ['../secret.html'] } })).json();
    assert.equal(outside.ok, true, 'a page outside the working directory opens');
    const failed = await (await post({ ...request, input: { targets: ['../missing.html'] } })).json();
    assert.equal(failed.ok, false);
    assert.match(failed.error, /target not found/);
  } finally {
    await server.stop();
    service.dispose();
    await service.settled();
    cleanup();
  }
  assert.equal(existsSync(discoveryPath), false);
  rmSync(dataDirectory, { recursive: true, force: true });
});

test('a deleted session releases its tabs, watchers, kept versions and remembered folder', async () => {
  const { root, cwd, cleanup } = workspace();
  const { deps, watched } = fakeDeps({ versions: { directory: join(root, 'app-data', 'visualize-versions') } });
  const service = createVisualizeService(deps);
  try {
    await service.execute({ sessionId: 's1', cwd, action: 'open', input: { targets: ['site/index.html'] } });
    await service.execute({ sessionId: 's2', cwd, action: 'open', input: { targets: ['chart.png'] } });
    await service.settled();
    assert.ok(watched.size >= 2);
    assert.equal(service.snapshot().length, 2);
    await service.releaseSession('s1');
    await service.settled();
    assert.deepEqual(
      service.snapshot().map((state) => state.sessionId),
      ['s2'],
      'only the deleted session is gone, with its closed-tab history'
    );
    assert.equal(service.tabView('s1', 'v1'), null);
    assert.equal(watched.size, 1, 'the deleted session no longer watches its files');
    assert.deepEqual(
      readdirSync(join(root, 'app-data', 'visualize-versions'), { recursive: true }).filter(
        (name) => /v1/.test(name) && /s1/.test(name)
      ),
      [],
      'its kept versions are removed'
    );
  } finally {
    service.dispose();
    await service.settled();
    cleanup();
  }
});
