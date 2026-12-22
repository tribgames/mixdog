import assert from 'node:assert/strict';
import fs, { mkdirSync, mkdtempSync, rmSync, symlinkSync, writeFileSync } from 'node:fs';
import fsp from 'node:fs/promises';
import { syncBuiltinESMExports } from 'node:module';
import { tmpdir } from 'node:os';
import { join, sep } from 'node:path';
import test, { mock } from 'node:test';

import { waitUntil } from '../bounded-wait.mjs';
import { captureTabBody, cardThumbnail, settledBodyCapture, settledBodyImage } from './host.ts';
import { PAGE_SETTLE_LIMIT_MS } from './page-content.ts';
import { createVisualizeService } from './service.ts';

function workspace() {
  const root = mkdtempSync(join(tmpdir(), 'mixdog-visualize-thumb-'));
  const cwd = join(root, 'project');
  mkdirSync(join(cwd, 'site'), { recursive: true });
  writeFileSync(join(cwd, 'site', 'index.html'), '<h1>hi</h1>');
  writeFileSync(join(cwd, 'chart.png'), 'png');
  writeFileSync(join(cwd, 'paper.pdf'), 'pdf');
  return { root, cwd, cleanup: () => rmSync(root, { recursive: true, force: true }) };
}

function fakeDeps(overrides = {}) {
  const events = [];
  const hostEvents = [];
  const deps = {
    windowAvailable: () => true,
    browserAvailable: () => true,
    preparePane: async (target) => `fake://${target.kind}/${target.label}`,
    publish: (event) => events.push(event),
    publishHost: (event) => hostEvents.push(event),
    watch: () => () => {},
    annotate: async () => [],
    capture: async () => Buffer.from('PNGDATA'),
    delay: async () => {},
    reloadDebounceMs: 5,
    ...overrides,
  };
  return { deps, events, hostEvents };
}

/** Thumbnail jobs the test resolves by hand. */
function heldThumbnails() {
  const jobs = [];
  return {
    jobs,
    thumbnail(_sessionId, tab, _targets, signal) {
      return new Promise((resolve) => jobs.push({ tab: tab.id, revision: tab.revision, signal, resolve }));
    },
  };
}

// Polls until the service reaches the state; the deadline only bounds a real
// hang (a loaded CI runner can take seconds to run the queued file work).
async function until(check) {
  const deadline = Date.now() + 30_000;
  while (!check() && Date.now() < deadline) await new Promise((resolve) => setTimeout(resolve, 2));
  assert.ok(check(), 'condition never held');
}

const dataUrl = (text) => `data:image/png;base64,${Buffer.from(text).toString('base64')}`;

test('a reload aborts the in-flight thumbnail job; its stale picture is never published', async () => {
  const { cwd, cleanup } = workspace();
  const held = heldThumbnails();
  const { deps, events } = fakeDeps({ thumbnail: held.thumbnail });
  const service = createVisualizeService(deps);
  try {
    await service.execute({ sessionId: 's1', cwd, action: 'open', input: { targets: ['site/index.html'] } });
    await until(() => held.jobs.length === 1);
    const [stale] = held.jobs;
    assert.equal(stale.signal.aborted, false);
    // A reload while the first picture is still being taken.
    await service.command({ sessionId: 's1', tabId: 'v1', action: 'network', allow: false });
    await until(() => held.jobs.length === 2);
    assert.equal(stale.signal.aborted, true, 'the old job is told to stop while it runs');
    assert.equal(held.jobs[1].signal.aborted, false);
    assert.ok(held.jobs[1].revision > stale.revision);
    stale.resolve(Buffer.from('PNG-OLD'));
    held.jobs[1].resolve(Buffer.from('PNG-NEW'));
    await service.settled();
    assert.equal(events.at(-1).state.tabs[0].thumbnail, dataUrl('PNG-NEW'));
    assert.equal(
      events.some((event) => event.state?.tabs[0]?.thumbnail === dataUrl('PNG-OLD')),
      false
    );
    // Closing the tab aborts its running job too.
    await service.command({ sessionId: 's1', tabId: 'v1', action: 'network', allow: true });
    await until(() => held.jobs.length === 3);
    await service.command({ sessionId: 's1', tabId: 'v1', action: 'close' });
    assert.equal(held.jobs[2].signal.aborted, true);
    held.jobs[2].resolve(Buffer.from('PNG-LATE'));
    await service.settled();
  } finally {
    service.dispose();
    cleanup();
  }
});

test('repeated activation never starts a second thumbnail job or a no-op publish', async () => {
  const { cwd, cleanup } = workspace();
  const held = heldThumbnails();
  const { deps, events } = fakeDeps({ thumbnail: held.thumbnail });
  const service = createVisualizeService(deps);
  const activate = (tabId) => service.command({ sessionId: 's1', tabId, action: 'activate' });
  try {
    await service.execute({ sessionId: 's1', cwd, action: 'open', input: { targets: ['chart.png'] } });
    await service.execute({ sessionId: 's1', cwd, action: 'open', input: { targets: ['paper.pdf'] } });
    await until(() => held.jobs.length === 2);
    // v1's picture is still being taken: switching to it (again and again)
    // starts nothing new.
    await activate('v1');
    await activate('v2');
    await activate('v1');
    await new Promise((resolve) => setImmediate(resolve));
    assert.deepEqual(
      held.jobs.map((job) => job.tab),
      ['v1', 'v2']
    );
    // Activating the tab already shown publishes nothing.
    const published = events.length;
    await activate('v1');
    await activate('v1');
    assert.equal(events.length, published);
    assert.equal(held.jobs.length, 2);

    held.jobs[0].resolve(Buffer.from('PNG-v1'));
    held.jobs[1].resolve(Buffer.from('PNG-v2'));
    await service.settled();
    const tabs = events.at(-1).state.tabs;
    assert.deepEqual(
      tabs.map((tab) => tab.thumbnail),
      [dataUrl('PNG-v1'), dataUrl('PNG-v2')]
    );

    // A new picture identical to the current one is not published again.
    await service.command({ sessionId: 's1', tabId: 'v2', action: 'network', allow: false });
    await until(() => held.jobs.length === 3);
    const afterReload = events.length;
    held.jobs[2].resolve(Buffer.from('PNG-v2'));
    await service.settled();
    assert.equal(events.length, afterReload);
  } finally {
    service.dispose();
    cleanup();
  }
});

test('publishing never resolves paths synchronously; remote targets use the cwd resolved at prepare time', async () => {
  const { root, cwd, cleanup } = workspace();
  // A linked working directory: remote targets are relative to its real path.
  const linked = join(root, 'linked');
  symlinkSync(cwd, linked, 'junction');
  const { deps, hostEvents } = fakeDeps();
  const service = createVisualizeService(deps);
  const original = { sync: fs.realpathSync, native: fs.realpathSync.native };
  let fromService = 0;
  const counted = (impl) =>
    function (...args) {
      if (/visualize[\\/]service\.ts/.test(new Error().stack ?? '')) fromService += 1;
      return impl.apply(this, args);
    };
  fs.realpathSync = counted(original.sync);
  fs.realpathSync.native = counted(original.native);
  syncBuiltinESMExports();
  try {
    await service.execute({ sessionId: 's1', cwd: linked, action: 'open', input: { targets: ['site/index.html'] } });
    await service.execute({
      sessionId: 's1',
      cwd: linked,
      action: 'open',
      input: { content: { kind: 'svg', source: '<svg/>' } },
    });
    await service.command({ sessionId: 's1', tabId: 'v1', action: 'activate' });
    await service.command({ sessionId: 's1', tabId: 'v1', action: 'network', allow: false });
    service.hostSnapshot();
    const hostTab = hostEvents.at(-1).state.tabs.find((tab) => tab.id === 'v1');
    assert.equal(hostTab.panes[0].remoteTarget, 'site/index.html');
    assert.equal(service.snapshot()[0].tabs[0].panes[0].file, 'site/index.html');
    await service.command({ sessionId: 's1', tabId: 'v1', action: 'close' });
    assert.equal(fromService, 0);
  } finally {
    fs.realpathSync = original.sync;
    syncBuiltinESMExports();
    service.dispose();
    cleanup();
  }
});

test('a reload resolved against an older cwd never overwrites the cwd a reopen committed meanwhile', async () => {
  const { root, cwd, cleanup } = workspace();
  const { deps, hostEvents } = fakeDeps();
  const service = createVisualizeService(deps);
  const original = fsp.realpath;
  const held = [];
  let holding = false;
  // Hold the reload's own target resolution until the reopen has committed.
  fsp.realpath = function (path, ...rest) {
    if (
      holding &&
      String(path) === join(cwd, 'site', 'index.html') &&
      /resolveTargetWithin/.test(new Error().stack ?? '')
    ) {
      return new Promise((resolve, reject) =>
        held.push(() => original.call(this, path, ...rest).then(resolve, reject))
      );
    }
    return original.call(this, path, ...rest);
  };
  syncBuiltinESMExports();
  try {
    await service.execute({ sessionId: 's1', cwd, action: 'open', input: { targets: ['site/index.html'] } });
    holding = true;
    const reloading = service.command({ sessionId: 's1', tabId: 'v1', action: 'network', allow: false });
    await until(() => held.length === 1);
    holding = false;
    // The same file reopened from the parent folder: same tab, new cwd.
    await service.execute({
      sessionId: 's1',
      cwd: root,
      action: 'open',
      input: { targets: ['project/site/index.html'] },
    });
    held.shift()();
    await reloading;
    await service.settled();
    service.hostSnapshot();
    const hostTab = hostEvents.at(-1).state.tabs.find((tab) => tab.id === 'v1');
    assert.equal(hostTab.panes[0].remoteTarget, 'project/site/index.html');
    assert.equal(service.snapshot()[0].tabs[0].panes[0].file, 'project/site/index.html');
  } finally {
    fsp.realpath = original;
    syncBuiltinESMExports();
    service.dispose();
    cleanup();
  }
});

test('a delayed open never commits over a later reload, and never lets an older reload through after it', async () => {
  const { cwd, cleanup } = workspace();
  const held = [];
  let holding = false;
  let changed = () => {};
  const { deps, events } = fakeDeps({
    reloadDebounceMs: 0,
    watch: (_path, onChange) => {
      changed = onChange;
      return () => {};
    },
    // Each load's pane names the load it came from; held ones wait for release.
    preparePane: () =>
      holding
        ? new Promise((resolve) => held.push((name) => resolve(`fake://${name}`)))
        : Promise.resolve('fake://load-1'),
  });
  const service = createVisualizeService(deps);
  const shownUrl = () => events.at(-1).state.tabs.find((tab) => tab.id === 'v1').panes[0].url;
  try {
    await service.execute({ sessionId: 's1', cwd, action: 'open', input: { targets: ['site/index.html'] } });
    holding = true;
    // Started in order: open (2), reload (3), reload (4).
    const opening = service.execute({ sessionId: 's1', cwd, action: 'open', input: { targets: ['site/index.html'] } });
    await until(() => held.length === 1);
    changed();
    await until(() => held.length === 2);
    changed();
    await until(() => held.length === 3);
    held[2]('load-4');
    await until(() => shownUrl() === 'fake://load-4');
    held[0]('open-2');
    await opening;
    assert.equal(shownUrl(), 'fake://load-4', 'the older open is dropped');
    held[1]('reload-3');
    await service.settled();
    assert.equal(shownUrl(), 'fake://load-4', 'the older reload stays dropped after the open');
  } finally {
    service.dispose();
    cleanup();
  }
});

test('a dropped open leaves the session cwd of the newer open, so a closed tab reopens from history', async () => {
  const { root, cwd, cleanup } = workspace();
  const held = [];
  let holding = false;
  const { deps, events } = fakeDeps({
    preparePane: () =>
      holding ? new Promise((resolve) => held.push(() => resolve('fake://held'))) : Promise.resolve('fake://pane'),
  });
  const service = createVisualizeService(deps);
  try {
    await service.execute({ sessionId: 's1', cwd, action: 'open', input: { targets: ['site/index.html'] } });
    holding = true;
    // From the parent folder, delayed: it finishes after the child-cwd open below.
    const parentOpen = service.execute({
      sessionId: 's1',
      cwd: root,
      action: 'open',
      input: { targets: ['project/site/index.html'] },
    });
    await until(() => held.length === 1);
    holding = false;
    await service.execute({ sessionId: 's1', cwd, action: 'open', input: { targets: ['site/index.html'] } });
    held[0]();
    await parentOpen;
    const [entry] = events.at(-1).state.history;
    await service.command({ sessionId: 's1', tabId: 'v1', action: 'close' });
    assert.deepEqual(events.at(-1).state.tabs, []);
    await service.command({ sessionId: 's1', action: 'history', entry: entry.id });
    const [tab] = events.at(-1).state.tabs;
    assert.equal(tab.panes[0].file, 'site/index.html');
  } finally {
    service.dispose();
    cleanup();
  }
});

test('a reload stops the old picture when it invalidates the revision, before its snapshot I/O', async () => {
  const { root, cwd, cleanup } = workspace();
  const held = heldThumbnails();
  const { deps, events } = fakeDeps({
    thumbnail: held.thumbnail,
    versions: { directory: join(root, 'app-data', 'versions') },
  });
  const service = createVisualizeService(deps);
  const original = fsp.readFile;
  let armed = false;
  let release = null;
  // Hold the version snapshot's read of the page file.
  fsp.readFile = function (path, ...rest) {
    if (armed && /index\.html$/.test(String(path))) {
      armed = false;
      return new Promise((resolve, reject) => {
        release = () => original.call(this, path, ...rest).then(resolve, reject);
      });
    }
    return original.call(this, path, ...rest);
  };
  syncBuiltinESMExports();
  try {
    await service.execute({ sessionId: 's1', cwd, action: 'open', input: { targets: ['site/index.html'] } });
    await until(() => held.jobs.length === 1);
    const [stale] = held.jobs;
    const published = events.length;
    armed = true;
    const reloading = service.command({ sessionId: 's1', tabId: 'v1', action: 'network', allow: false });
    await until(() => release !== null);
    assert.equal(stale.signal.aborted, true, 'the old capture stops before the snapshot is written');
    assert.equal(events.length, published, 'the reload has not published yet');
    release();
    await reloading;
    stale.resolve(Buffer.from('PNG-OLD'));
    await until(() => held.jobs.length === 2);
    held.jobs[1].resolve(Buffer.from('PNG-NEW'));
    await service.settled();
    assert.equal(events.at(-1).state.tabs[0].thumbnail, dataUrl('PNG-NEW'));
  } finally {
    fsp.readFile = original;
    syncBuiltinESMExports();
    service.dispose();
    cleanup();
  }
});

test('settled() waits for the card picture file, so none lands while the versions folder is removed', async () => {
  const { root, cwd, cleanup } = workspace();
  const directory = join(root, 'app-data', 'versions');
  const { deps } = fakeDeps({ thumbnail: async () => Buffer.from('PNG-CARD'), versions: { directory } });
  const service = createVisualizeService(deps);
  const original = fsp.writeFile;
  const held = [];
  // Hold the picture file (`<version folder>.png`) until the test lets it land.
  fsp.writeFile = function (path, ...rest) {
    if (!/[\\/]\d+\.png$/.test(String(path))) return original.call(this, path, ...rest);
    return new Promise((resolve, reject) => {
      held.push(() => original.call(this, path, ...rest).then(resolve, reject));
    });
  };
  syncBuiltinESMExports();
  try {
    await service.execute({ sessionId: 's1', cwd, action: 'open', input: { targets: ['site/index.html'] } });
    await until(() => held.length === 1);
    let settled = false;
    const waiting = service.settled().then(() => {
      settled = true;
    });
    await new Promise((resolve) => setImmediate(resolve));
    assert.equal(settled, false, 'settled() returned while the picture file was still being written');
    held.shift()();
    await waiting;
    const pictures = fs.readdirSync(directory, { recursive: true }).filter((name) => /\.png$/.test(String(name)));
    assert.equal(pictures.length, 1, 'the picture exists once settled() returns');
  } finally {
    fsp.writeFile = original;
    syncBuiltinESMExports();
    service.dispose();
    cleanup();
  }
});

test('settled() still waits for the picture file of a tab closed while it was being written', async () => {
  const { root, cwd, cleanup } = workspace();
  const directory = join(root, 'app-data', 'versions');
  const { deps } = fakeDeps({ thumbnail: async () => Buffer.from('PNG-CARD'), versions: { directory } });
  const service = createVisualizeService(deps);
  const original = fsp.writeFile;
  const held = [];
  fsp.writeFile = function (path, ...rest) {
    if (!/[\\/]\d+\.png$/.test(String(path))) return original.call(this, path, ...rest);
    return new Promise((resolve, reject) => {
      held.push(() => original.call(this, path, ...rest).then(resolve, reject));
    });
  };
  syncBuiltinESMExports();
  try {
    await service.execute({ sessionId: 's1', cwd, action: 'open', input: { targets: ['site/index.html'] } });
    await until(() => held.length === 1);
    // Closed while the picture file is mid-write; the folder removal waits for it.
    await service.command({ sessionId: 's1', tabId: 'v1', action: 'close' });
    let settled = false;
    const waiting = service.settled().then(() => {
      settled = true;
    });
    await new Promise((resolve) => setTimeout(resolve, 20));
    assert.equal(settled, false, 'settled() returned while a closed tab still had a file being written');
    held.shift()();
    await waiting;
    // (The empty session folder may remain; the tab's folder and picture may not.)
    assert.deepEqual(
      fs.readdirSync(directory, { recursive: true }).filter((name) => String(name).includes(sep)),
      [],
      'no tab folder or picture file is left'
    );
  } finally {
    fsp.writeFile = original;
    syncBuiltinESMExports();
    service.dispose();
    cleanup();
  }
});

/** A window whose tab body is on screen; every capture is a fresh frame of
 *  `frames()` (an animation when they all differ). */
function captureWindow(frames, onCapture = () => {}) {
  const log = { captures: 0, fullBitmaps: 0, sampledWidths: [] };
  const window = {
    isDestroyed: () => false,
    webContents: {
      executeJavaScript: async () => ({ x: 0, y: 0, width: 800, height: 600 }),
      getZoomFactor: () => 1,
      mainFrame: { framesInSubtree: [] },
      async capturePage() {
        log.captures += 1;
        const frame = frames(log.captures);
        onCapture(log.captures);
        return {
          frame,
          isEmpty: () => false,
          getSize: () => ({ width: 800, height: 600 }),
          toBitmap: () => {
            log.fullBitmaps += 1;
            return Buffer.alloc(800 * 600 * 4, frame);
          },
          resize: ({ width }) => {
            log.sampledWidths.push(width);
            return { toBitmap: () => Buffer.alloc(width * 4, frame) };
          },
        };
      },
    },
  };
  return { window, log };
}

const imageTab = { id: 'v1', label: 'x', revision: 0, panes: [{ kind: 'image', label: 'x', target: 'x', url: '' }] };
const noWait = async () => {};

test('an animated page costs a few downscaled comparisons and still yields a real capture', async () => {
  const { window, log } = captureWindow((n) => n);
  const image = await settledBodyImage(window, 's1', imageTab, new AbortController().signal, noWait);
  assert.ok(log.captures >= 2 && log.captures <= 4, `captures: ${log.captures}`);
  assert.equal(image.frame, log.captures, 'the last real capture is the picture');
  assert.equal(log.fullBitmaps, 0, 'no full-resolution bitmap is compared');
  assert.ok(log.sampledWidths.every((width) => width < 800));

  // A page that holds still settles on the second capture.
  const still = captureWindow(() => 7);
  const settled = await settledBodyImage(still.window, 's1', imageTab, new AbortController().signal, noWait);
  assert.equal(still.log.captures, 2);
  assert.equal(settled.frame, 7);
});

test('an aborted thumbnail job stops between capture rounds', async (t) => {
  // Fake the quiet interval's timer: it is never advanced, so only the abort can end the wait.
  mock.timers.enable({ apis: ['setTimeout'] });
  t.after(() => mock.timers.reset());
  const controller = new AbortController();
  // The job is superseded while its second capture is taken.
  const { window, log } = captureWindow(
    (n) => n,
    (n) => n === 2 && controller.abort()
  );
  const waits = [];
  const image = await settledBodyImage(window, 's1', imageTab, controller.signal, async (_ms, signal) => {
    waits.push(signal.aborted);
  });
  assert.equal(image, null);
  assert.equal(log.captures, 2, 'no capture after the abort');
  assert.deepEqual(waits, [false], 'no further round is waited for');

  // The default wait ends as soon as the job is aborted.
  const slow = new AbortController();
  const waiting = captureWindow((n) => n);
  const pending = settledBodyImage(waiting.window, 's1', imageTab, slow.signal);
  let finished = false;
  pending.then(() => (finished = true));
  await waitUntil(() => waiting.log.captures === 1, 'the first round to capture');
  assert.equal(finished, false, 'the quiet interval has not elapsed');
  slow.abort();
  // The quiet interval's timer is never advanced, so only the abort can end the job.
  assert.equal(await pending, null, 'the abort ended the wait without advancing its deadline');
});

test('settledBodyImage awaits in-page readiness before capturing and stops when aborted during readiness', async () => {
  const leaseUrl = `http://127.0.0.1:1/${'c'.repeat(32)}/index.html`;
  const htmlTab = {
    id: 'v1',
    label: 'ready',
    revision: 0,
    panes: [{ kind: 'html', label: 'index.html', target: 'index.html', url: leaseUrl }],
  };
  let releaseReady;
  let captures = 0;
  const pane = {
    url: leaseUrl,
    isDestroyed: () => false,
    executeJavaScript: async (script) => {
      if (script.includes('input[type="password"]')) return false;
      if (script.startsWith('document.readyState')) return true;
      await new Promise((resolve) => {
        releaseReady = resolve;
      });
      return true;
    },
  };
  pane.framesInSubtree = [pane];
  const window = {
    isDestroyed: () => false,
    webContents: {
      executeJavaScript: async () => ({ x: 0, y: 0, width: 800, height: 600 }),
      getZoomFactor: () => 1,
      mainFrame: { framesInSubtree: [pane] },
      async capturePage() {
        captures += 1;
        return {
          frame: 42,
          isEmpty: () => false,
          getSize: () => ({ width: 800, height: 600 }),
          toBitmap: () => Buffer.alloc(4, 42),
          resize: ({ width }) => ({ toBitmap: () => Buffer.alloc(width * 4, 42) }),
        };
      },
    },
  };
  const pending = settledBodyImage(window, 's1', htmlTab, new AbortController().signal, noWait);
  await new Promise((resolve) => setImmediate(resolve));
  assert.equal(captures, 0, 'does not capture before in-page readiness resolves');
  releaseReady();
  const captured = await pending;
  assert.equal(captured?.frame, 42);
  assert.equal(captures, 2, 'captures once in-page readiness resolves and settles');

  // Aborting while waiting on in-page readiness stops immediately without capturing.
  const abortController = new AbortController();
  captures = 0;
  const aborted = settledBodyImage(window, 's1', htmlTab, abortController.signal, noWait);
  await new Promise((resolve) => setImmediate(resolve));
  abortController.abort();
  assert.equal(await aborted, null);
  assert.equal(captures, 0);
});

test('settledBodyCapture checks password fields across framesInSubtree and fails closed on check errors before any bitmap', async () => {
  const leaseUrl = `http://127.0.0.1:1/${'a'.repeat(32)}/index.html`;
  const htmlTab = {
    id: 'v1',
    label: 'login',
    revision: 0,
    panes: [{ kind: 'html', label: 'index.html', target: 'index.html', url: leaseUrl }],
  };
  const makeWindow = (pane, children = []) => {
    let captures = 0;
    pane.framesInSubtree = [pane, ...children];
    const main = { url: 'app://panel/', isDestroyed: () => false, framesInSubtree: [] };
    main.framesInSubtree = [main, pane, ...children];
    const window = {
      isDestroyed: () => false,
      webContents: {
        executeJavaScript: async () => ({ x: 0, y: 0, width: 800, height: 600 }),
        getZoomFactor: () => 1,
        mainFrame: main,
        async capturePage() {
          captures += 1;
          return {
            isEmpty: () => false,
            getSize: () => ({ width: 800, height: 600 }),
            toBitmap: () => Buffer.alloc(4, 1),
            resize: ({ width }) => ({ toBitmap: () => Buffer.alloc(width * 4, 1) }),
          };
        },
      },
    };
    return { window, captures: () => captures };
  };

  // Visible password field inside nested srcdoc child frame is caught via pane.framesInSubtree.
  const srcdoc = {
    url: 'about:srcdoc',
    isDestroyed: () => false,
    executeJavaScript: async (script) => script.includes('input[type="password"]'),
  };
  const paneWithChild = {
    url: leaseUrl,
    isDestroyed: () => false,
    executeJavaScript: async (script) => !script.includes('input[type="password"]'),
  };
  const withChild = makeWindow(paneWithChild, [srcdoc]);
  assert.deepEqual(await settledBodyCapture(withChild.window, 's1', htmlTab, new AbortController().signal, noWait), {
    image: null,
    refused: true,
    settled: false,
  });
  assert.equal(withChild.captures(), 0, 'password check runs before any bitmap is taken');

  // Rejecting or returning non-false from the password check fails closed.
  const throwingPane = {
    url: leaseUrl,
    isDestroyed: () => false,
    executeJavaScript: async (script) => {
      if (script.includes('input[type="password"]')) throw new Error('frame detached');
      return true;
    },
  };
  const throwing = makeWindow(throwingPane);
  assert.deepEqual(await settledBodyCapture(throwing.window, 's1', htmlTab, new AbortController().signal, noWait), {
    image: null,
    refused: true,
    settled: false,
  });
  assert.equal(throwing.captures(), 0, 'rejected password check captures no bitmap');

  const ambiguousPane = {
    url: leaseUrl,
    isDestroyed: () => false,
    executeJavaScript: async (script) => (script.includes('input[type="password"]') ? undefined : true),
  };
  const ambiguous = makeWindow(ambiguousPane);
  assert.deepEqual(await settledBodyCapture(ambiguous.window, 's1', htmlTab, new AbortController().signal, noWait), {
    image: null,
    refused: true,
    settled: false,
  });
  assert.equal(ambiguous.captures(), 0, 'non-false password check result captures no bitmap');

  // A password field appearing during captureWindowRect (even on the final round)
  // is caught by the post-capture check and the captured image is dropped.
  let postCheckCount = 0;
  let frameSeq = 0;
  const latePasswordPane = {
    url: leaseUrl,
    isDestroyed: () => false,
    executeJavaScript: async (script) => {
      if (!script.includes('input[type="password"]')) return true;
      postCheckCount += 1;
      // Returns false before every capture, true immediately after the final (4th) capture.
      return postCheckCount === 8;
    },
  };
  const lateWin = makeWindow(latePasswordPane);
  lateWin.window.webContents.capturePage = async () => {
    frameSeq += 1;
    return {
      isEmpty: () => false,
      getSize: () => ({ width: 800, height: 600 }),
      toBitmap: () => Buffer.alloc(4, frameSeq),
      resize: ({ width }) => ({ toBitmap: () => Buffer.alloc(width * 4, frameSeq) }),
    };
  };
  assert.deepEqual(
    await settledBodyCapture(lateWin.window, 's1', htmlTab, new AbortController().signal, noWait),
    { image: null, refused: true, settled: false },
    'post-capture password check drops image even on final settle round'
  );
});

test('captureTabBody waits for revision-scoped ready before capturing a switched-in buffered tab (finding 4)', async () => {
  const leaseUrl = `http://127.0.0.1:1/${'d'.repeat(32)}/index.html`;
  const htmlTab = {
    id: 'v1',
    label: 'index.html',
    revision: 0,
    panes: [{ kind: 'html', label: 'index.html', target: 'index.html', url: leaseUrl }],
  };
  let isReady = false;
  let resolveReady;
  let captures = 0;
  const pane = {
    url: leaseUrl,
    isDestroyed: () => false,
    executeJavaScript: async () => true,
  };
  const window = {
    isDestroyed: () => false,
    isMinimized: () => false,
    isVisible: () => true,
    webContents: {
      executeJavaScript: async () => ({ x: 0, y: 0, width: 800, height: 600 }),
      getZoomFactor: () => 1,
      mainFrame: { framesInSubtree: [pane] },
      async capturePage() {
        captures += 1;
        return {
          isEmpty: () => false,
          getSize: () => ({ width: 10 }),
          toBitmap: () => Buffer.from('still'),
          toPNG: () => Buffer.from('CAPTURED-READY'),
        };
      },
    },
  };
  const pending = captureTabBody(window, 's1', htmlTab, {
    isReady: () => isReady,
    waitReady: () =>
      new Promise((resolve) => {
        resolveReady = () => {
          isReady = true;
          resolve(true);
        };
      }),
  });
  await new Promise((resolve) => setImmediate(resolve));
  assert.equal(captures, 0, 'does not capture immediately just because body rect is non-zero');
  resolveReady();
  assert.deepEqual(await pending, Buffer.from('CAPTURED-READY'));
  assert.equal(captures, 2, 'the picture held still across two captures');

  // The tab moves on while the capture waits: no picture of another revision is handed back as this one's.
  await assert.rejects(
    captureTabBody(window, 's1', htmlTab, { isReady: () => false, waitReady: async () => false }),
    /the tab changed while it was being captured/
  );
});

test('ready never cancels a running same-revision job and a failed ready capture does not lock the revision (finding 2)', async () => {
  const { cwd, cleanup } = workspace();
  let onscreenCalls = 0;
  let releaseRunning;
  let abortedRunning = false;
  let mode = 'hold-first';
  const { deps, events } = fakeDeps({
    async thumbnail(_sessionId, tab, _targets, signal) {
      onscreenCalls += 1;
      if (mode === 'hold-first') {
        signal.addEventListener('abort', () => {
          abortedRunning = true;
        });
        await new Promise((resolve) => {
          releaseRunning = resolve;
        });
        return { png: Buffer.from(`PIC-${tab.revision}`) };
      }
      if (mode === 'fail-once') {
        mode = 'succeed';
        return null;
      }
      return { png: Buffer.from(`RECOVERED-${tab.revision}`) };
    },
  });
  const service = createVisualizeService(deps);
  try {
    // 1. In-flight job for revision R is NOT cancelled when ready arrives for the same revision R.
    await service.execute({ sessionId: 's1', cwd, action: 'open', input: { targets: ['site/index.html'] } });
    await waitUntil(() => onscreenCalls === 1, 'initial capture started');
    const rev = events.at(-1).state.tabs[0].revision;
    await service.command({ sessionId: 's1', tabId: 'v1', action: 'ready', revision: rev });
    assert.equal(abortedRunning, false, 'ready does not abort an in-flight job for the same revision');
    assert.equal(onscreenCalls, 1, 'ready does not start a duplicate job while one is running');
    releaseRunning();
    await service.settled();
    assert.equal(events.at(-1).state.tabs[0].thumbnail, dataUrl(`PIC-${rev}`));

    // 2. A failed ready capture does NOT lock the revision: a later ready (e.g. renderer reload) succeeds.
    mode = 'fail-once';
    onscreenCalls = 0;
    await service.execute({
      sessionId: 's1',
      cwd,
      action: 'open',
      input: { content: { kind: 'html', source: '<p>retry</p>', title: 'retry' } },
    });
    await service.settled();
    const tab2 = () => events.at(-1).state.tabs.find((t) => t.id === 'v2');
    assert.equal(onscreenCalls, 1);
    assert.equal(tab2().thumbnail, undefined);

    // First ready capture fails (returns null); revision stays unsettled.
    mode = 'fail-once';
    await service.command({ sessionId: 's1', tabId: 'v2', action: 'ready', revision: tab2().revision });
    await service.settled();
    assert.equal(onscreenCalls, 2);
    assert.equal(tab2().thumbnail, undefined);

    // Second ready (after renderer reload) captures and settles the revision.
    await service.command({ sessionId: 's1', tabId: 'v2', action: 'ready', revision: tab2().revision });
    await service.settled();
    assert.equal(onscreenCalls, 3);
    assert.equal(tab2().thumbnail, dataUrl(`RECOVERED-${tab2().revision}`));

    // Once a picture is stored, subsequent ready reports do not recapture.
    await service.command({ sessionId: 's1', tabId: 'v2', action: 'ready', revision: tab2().revision });
    await service.settled();
    assert.equal(onscreenCalls, 3, 'settled revision with stored picture is not recaptured');
  } finally {
    service.dispose();
    cleanup();
  }
});

test('a picture of a page still loading is shown and replaced once the page is ready', async () => {
  const { cwd, cleanup } = workspace();
  let calls = 0;
  const { deps, events } = fakeDeps({
    async thumbnail() {
      calls += 1;
      return calls === 1 ? { png: Buffer.from('LOADING'), provisional: true } : { png: Buffer.from('LOADED') };
    },
  });
  const service = createVisualizeService(deps);
  try {
    await service.execute({ sessionId: 's1', cwd, action: 'open', input: { targets: ['site/index.html'] } });
    await service.settled();
    const tab = () => events.at(-1).state.tabs[0];
    assert.equal(tab().thumbnail, dataUrl('LOADING'), 'the card is not left empty while the page loads');
    await service.command({ sessionId: 's1', tabId: 'v1', action: 'ready', revision: tab().revision });
    await service.settled();
    assert.equal(tab().thumbnail, dataUrl('LOADED'));
    await service.command({ sessionId: 's1', tabId: 'v1', action: 'ready', revision: tab().revision });
    await service.settled();
    assert.equal(calls, 2, 'a settled picture is not taken again');
  } finally {
    service.dispose();
    cleanup();
  }
});

test('ready IPC drives at most one retake per revision and network remount waits for the new revision ready', async () => {
  const { cwd, cleanup } = workspace();
  let calls = 0;
  let capturedRevisions = [];
  let ready = false;
  const { deps, events } = fakeDeps({
    async thumbnail(_sessionId, tab) {
      calls += 1;
      capturedRevisions.push(tab.revision);
      if (!ready) return null;
      return { png: Buffer.from(`PNG-REV-${tab.revision}`) };
    },
  });
  const service = createVisualizeService(deps);
  try {
    await service.execute({ sessionId: 's1', cwd, action: 'open', input: { targets: ['site/index.html'] } });
    await service.settled();
    const initialRev = events.at(-1).state.tabs[0].revision;
    assert.equal(calls, 1);
    assert.equal(events.at(-1).state.tabs[0].thumbnail, undefined);

    // Stale revision ready report is ignored.
    await service.command({ sessionId: 's1', tabId: 'v1', action: 'ready', revision: initialRev + 99 });
    await service.settled();
    assert.equal(calls, 1, 'wrong revision ready report does not capture');

    // Frame swap completes for current revision: ready IPC triggers exactly one capture.
    ready = true;
    await service.command({ sessionId: 's1', tabId: 'v1', action: 'ready', revision: initialRev });
    await service.settled();
    assert.equal(calls, 2);
    assert.equal(events.at(-1).state.tabs[0].thumbnail, dataUrl(`PNG-REV-${initialRev}`));

    // Duplicate ready reports for the same revision do not recapture.
    await service.command({ sessionId: 's1', tabId: 'v1', action: 'ready', revision: initialRev });
    service.reportTabReady('s1', 'v1', initialRev);
    await service.settled();
    assert.equal(calls, 2, 'at most one ready-driven retake per revision');

    // Toggling network on a kept inline/shown tab does not eagerly
    // capture the old page under the new revision; it waits for the renderer ready report.
    await service.execute({
      sessionId: 's1',
      cwd,
      action: 'open',
      input: { content: { kind: 'html', source: '<p>inline</p>', title: 'inline' } },
    });
    await service.settled();
    const inlineTab = () => events.at(-1).state.tabs.find((t) => t.id === 'v2');
    const revBefore = inlineTab().revision;
    calls = 0;
    capturedRevisions = [];

    await service.command({
      sessionId: 's1',
      tabId: 'v2',
      action: 'network',
      allow: !inlineTab().networkAllowed,
    });
    await service.settled();
    const revAfter = inlineTab().revision;
    assert.ok(revAfter > revBefore, 'network toggle advances revision');
    assert.equal(calls, 0, 'remount does not eagerly capture the old page under the new revision');

    // Old revision ready report after remount is ignored.
    await service.command({ sessionId: 's1', tabId: 'v2', action: 'ready', revision: revBefore });
    await service.settled();
    assert.equal(calls, 0, 'old revision ready report after remount is ignored');

    // Ready report for the new revision takes the one capture for the remounted page.
    await service.command({ sessionId: 's1', tabId: 'v2', action: 'ready', revision: revAfter });
    await service.settled();
    assert.deepEqual(capturedRevisions, [revAfter]);
    assert.equal(inlineTab().thumbnail, dataUrl(`PNG-REV-${revAfter}`));
  } finally {
    service.dispose();
    cleanup();
  }
});

test('a shown page that never reports ready, or shows nothing yet, is left to an off-screen render', async (t) => {
  const leaseUrl = `http://127.0.0.1:1/${'e'.repeat(32)}/index.html`;
  const tab = {
    id: 'v1',
    label: 'index.html',
    revision: 0,
    panes: [{ kind: 'html', label: 'index.html', target: 'index.html', url: leaseUrl }],
  };
  let captures = 0;
  let drew = false;
  const pane = {
    url: leaseUrl,
    isDestroyed: () => false,
    executeJavaScript: async (script) => {
      if (script.includes('input[type="password"]')) return false;
      return script.includes('first-contentful-paint') ? drew : true;
    },
  };
  pane.framesInSubtree = [pane];
  const window = {
    isDestroyed: () => false,
    isMinimized: () => false,
    isVisible: () => true,
    webContents: {
      executeJavaScript: async () => ({ x: 0, y: 0, width: 800, height: 600 }),
      getZoomFactor: () => 1,
      mainFrame: { framesInSubtree: [pane] },
      async capturePage() {
        captures += 1;
        return {
          isEmpty: () => false,
          getSize: () => ({ width: 64, height: 40 }),
          toBitmap: () => Buffer.alloc(16, 255),
          toPNG: () => Buffer.from('FLAT'),
        };
      },
    },
  };
  const { signal } = new AbortController();
  const take = (ready) => cardThumbnail(window, 's1', tab, [{ kind: 'html', path: 'index.html' }], signal, ready);

  mock.timers.enable({ apis: ['setTimeout'] });
  t.after(() => mock.timers.reset());
  let waiting;
  const stuck = take({
    isReady: () => false,
    waitReady: (stop) =>
      new Promise((resolve) => {
        waiting = stop;
        stop.addEventListener('abort', () => resolve(false), { once: true });
      }),
  });
  await waitUntil(() => waiting, 'the capture to wait for the frame');
  mock.timers.tick(PAGE_SETTLE_LIMIT_MS);
  assert.deepEqual(await stuck, { png: null, fallbackOffscreen: true });
  assert.equal(captures, 0, 'the frame still on screen is an earlier revision');
  mock.timers.reset();

  const ready = { isReady: () => true, waitReady: async () => true };
  assert.deepEqual(await take(ready), { png: null, fallbackOffscreen: true }, 'nothing drawn yet');
  drew = true;
  assert.deepEqual(await take(ready), { png: Buffer.from('FLAT'), provisional: false }, 'a flat colour the page drew');
});
