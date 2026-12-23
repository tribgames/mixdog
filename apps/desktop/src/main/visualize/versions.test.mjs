import assert from 'node:assert/strict';
import {
  existsSync,
  linkSync,
  mkdirSync,
  mkdtempSync,
  readdirSync,
  readFileSync,
  realpathSync,
  renameSync,
  rmSync,
  symlinkSync,
  writeFileSync,
} from 'node:fs';
import fsp from 'node:fs/promises';
import { syncBuiltinESMExports } from 'node:module';
import { tmpdir } from 'node:os';
import { dirname, join } from 'node:path';
import test from 'node:test';

import { createCoreLocalPages, setCoreLocalPages } from '../core-local-pages.ts';
import { pageAssetType } from './test-fixtures/page-server-stand-in.ts';

import {
  changedRestoreAssets,
  createVisualizeVersionStore,
  keptAssetNames,
  keptTargets,
  pageReferences,
  VersionHistoryFullError,
  versionChanges,
  writeFileInside,
} from './versions.ts';

// The core page server stands behind coreLocalPages(); here the visualize tests' stand-in answers the same calls.
setCoreLocalPages(
  createCoreLocalPages(async (name, [root, file, dataRoot]) => {
    if (name === 'localPageAssetType') return pageAssetType(root, file, dataRoot);
    throw new Error(`unexpected core call ${name}`);
  })
);

function workspace() {
  const root = mkdtempSync(join(tmpdir(), 'mixdog-visualize-versions-'));
  const cwd = join(root, 'project');
  const store = join(root, 'app-data', 'visualize-versions');
  mkdirSync(join(cwd, 'site', 'css'), { recursive: true });
  mkdirSync(join(cwd, 'site', '.cache'), { recursive: true });
  return {
    root,
    cwd,
    store,
    write: (rel, text) => writeFileSync(join(cwd, ...rel.split('/')), text),
    source: (kind, rel) => ({ kind, path: realpathSync(join(cwd, ...rel.split('/'))), root: realpathSync(cwd) }),
    cleanup: () => rmSync(root, { recursive: true, force: true }),
  };
}

const read = (version, rel) => readFileSync(join(version.dir, ...rel.split('/')), 'utf8');

test('page references are the local styles, scripts and media only', () => {
  const html = `<link rel="stylesheet" href="css/a.css?v=2"><script src='app.js#x'></script>
    <img src=img/pic.png><a href="other.html">x</a><script src="https://cdn.test/x.js"></script>
    <link href="/abs.css"><img src="data:image/png;base64,AA"><video poster="poster%20one.png"></video>`;
  assert.deepEqual(pageReferences(html).sort(), ['app.js', 'css/a.css', 'img/pic.png', 'poster one.png']);
});

test('a version is kept only when the files changed, with the page assets it uses', async () => {
  const space = workspace();
  // Leftovers of an earlier run are wiped: tabs do not survive a restart.
  mkdirSync(join(space.store, 'stale'), { recursive: true });
  try {
    space.write(
      'site/index.html',
      '<link rel="stylesheet" href="css/site.css"><script src="app.js"></script><script src=".cache/x.js"></script>'
    );
    space.write('site/css/site.css', 'body{color:red}');
    space.write('site/app.js', 'one()');
    space.write('site/.cache/x.js', 'hidden');
    const store = createVisualizeVersionStore({ directory: space.store });
    const sources = [space.source('html', 'site/index.html')];

    const first = await store.snapshot('s1', 'v1', sources);
    assert.equal(first.n, 1);
    assert.equal(existsSync(join(space.store, 'stale')), false);
    assert.ok(realpathSync(first.dir).startsWith(realpathSync(space.store)), 'kept under the app data folder');
    assert.deepEqual(first.panes, ['site/index.html']);
    assert.equal(read(first, 'site/css/site.css'), 'body{color:red}');
    assert.equal(read(first, 'site/app.js'), 'one()');
    assert.equal(existsSync(join(first.dir, 'site', '.cache', 'x.js')), false, 'hidden assets are not kept');

    assert.equal(await store.snapshot('s1', 'v1', sources), null, 'unchanged files keep no version');
    // A changed stylesheet alone is a new version: the old one renders as it was.
    space.write('site/css/site.css', 'body{color:blue}');
    const second = await store.snapshot('s1', 'v1', sources);
    assert.equal(second.n, 2);
    assert.equal(read(first, 'site/css/site.css'), 'body{color:red}');
    assert.equal(read(second, 'site/css/site.css'), 'body{color:blue}');
    assert.deepEqual(
      store.list('s1', 'v1').map((version) => version.n),
      [1, 2]
    );

    // Concurrent snapshots of equal content land once.
    space.write('site/app.js', 'two()');
    const both = await Promise.all([store.snapshot('s1', 'v1', sources), store.snapshot('s1', 'v1', sources)]);
    assert.equal(both.filter(Boolean).length, 1);
    assert.equal(store.list('s1', 'v1').length, 3);

    await store.drop('s1', 'v1');
    assert.deepEqual(store.list('s1', 'v1'), []);
    assert.equal(existsSync(first.dir), false, 'a closed tab deletes its files');
  } finally {
    space.cleanup();
  }
});

test('panes from different folders keep their files apart and restore back where they came from', async () => {
  const space = workspace();
  try {
    const folders = ['a', 'b'].map((name) => {
      const folder = join(space.root, 'elsewhere', name);
      mkdirSync(folder, { recursive: true });
      writeFileSync(join(folder, 'index.html'), `<link rel="stylesheet" href="style.css"><h1>${name}</h1>`);
      writeFileSync(join(folder, 'style.css'), `h1{color:${name}}`);
      return realpathSync(folder);
    });
    const live = folders.map((root) => ({ kind: 'html', target: 'x', path: join(root, 'index.html'), root }));
    const store = createVisualizeVersionStore({ directory: space.store });
    const kept = await store.snapshot('s1', 'v1', live);
    assert.deepEqual(kept.roots, folders);
    assert.deepEqual(kept.panes, ['0/index.html', '1/index.html']);
    assert.deepEqual(kept.assets.sort(), ['0/style.css', '1/style.css']);
    assert.equal(read(kept, '1/style.css'), 'h1{color:b}');
    // Each kept pane is rooted in its own folder of the version.
    const shown = keptTargets(kept, live);
    assert.deepEqual(
      shown.map((target) => [target.root, target.path]),
      [
        [join(kept.dir, '0'), join(kept.dir, '0', 'index.html')],
        [join(kept.dir, '1'), join(kept.dir, '1', 'index.html')],
      ]
    );
    writeFileSync(join(folders[1], 'style.css'), 'changed');
    const changes = await versionChanges(
      kept,
      live.map((target) => target.path)
    );
    // Two roots keep a style.css: each is named with its root's folder.
    assert.deepEqual(
      changes.map((change) => [change.name, change.root, change.path, change.asset]),
      [['style.css (b)', folders[1], join(folders[1], 'style.css'), true]]
    );
    assert.deepEqual([...keptAssetNames(kept).values()].sort(), ['style.css (a)', 'style.css (b)']);
    // Folder names that collide too fall back to the kept paths.
    assert.deepEqual(
      [...keptAssetNames({ ...kept, roots: [join(folders[0], 'x'), join(folders[1], 'x')] }).values()].sort(),
      ['0/style.css', '1/style.css']
    );
    // A single root keeps its plain names.
    const single = await store.snapshot('s1', 'v2', [live[0]]);
    assert.deepEqual([...keptAssetNames(single).values()], ['style.css']);
  } finally {
    space.cleanup();
  }
});

test('the per-tab cap evicts oldest first but never the newest or the pinned version', async () => {
  const space = workspace();
  try {
    let pinned = 2;
    const store = createVisualizeVersionStore({
      directory: space.store,
      maxVersionsPerTab: 3,
      pinned: (_sessionId, tabId) => (tabId === 'v1' ? pinned : null),
    });
    const sources = () => [space.source('image', 'chart.png')];
    for (let index = 1; index <= 5; index += 1) {
      space.write('chart.png', `png-${index}`);
      await store.snapshot('s1', 'v1', sources());
    }
    const kept = store.list('s1', 'v1');
    assert.deepEqual(
      kept.map((version) => version.n),
      [2, 4, 5]
    );
    assert.equal(read(kept[0], 'chart.png'), 'png-2');
    pinned = null;
    space.write('chart.png', 'png-6');
    await store.snapshot('s1', 'v1', sources());
    assert.deepEqual(
      store.list('s1', 'v1').map((version) => version.n),
      [4, 5, 6]
    );
  } finally {
    space.cleanup();
  }
});

test('the session byte cap evicts the oldest versions across tabs; oversized panes keep none', async () => {
  const space = workspace();
  try {
    const store = createVisualizeVersionStore({ directory: space.store, maxSessionBytes: 25, maxSnapshotBytes: 12 });
    space.write('a.png', 'aaaaaaaaaa');
    await store.snapshot('s1', 'v1', [space.source('image', 'a.png')]);
    space.write('b.png', 'bbbbbbbbbb');
    await store.snapshot('s1', 'v2', [space.source('image', 'b.png')]);
    space.write('a.png', 'AAAAAAAAAA');
    await store.snapshot('s1', 'v1', [space.source('image', 'a.png')]);
    // 30 bytes > 25: v1's oldest goes; each tab keeps its newest.
    assert.deepEqual(
      store.list('s1', 'v1').map((version) => version.n),
      [2]
    );
    assert.deepEqual(
      store.list('s1', 'v2').map((version) => version.n),
      [1]
    );
    // Another session has its own budget.
    space.write('c.png', 'cccccccccc');
    await store.snapshot('s2', 'v1', [space.source('image', 'c.png')]);
    assert.equal(store.list('s1', 'v1').length + store.list('s1', 'v2').length, 2);

    space.write('big.png', 'x'.repeat(13));
    assert.equal(await store.snapshot('s1', 'v3', [space.source('image', 'big.png')]), null);
    assert.deepEqual(store.list('s1', 'v3'), []);
  } finally {
    space.cleanup();
  }
});

test('the session byte cap holds: when versions eviction may not drop fill it, the new snapshot is skipped', async () => {
  const space = workspace();
  try {
    let pinned = null;
    const store = createVisualizeVersionStore({
      directory: space.store,
      maxSessionBytes: 25,
      maxSnapshotBytes: 12,
      pinned: (_sessionId, tabId) => (tabId === 'v1' ? pinned : null),
    });
    const numbers = (tabId) => store.list('s1', tabId).map((version) => version.n);
    const total = () =>
      ['v1', 'v2', 'v3'].flatMap((tabId) => store.list('s1', tabId)).reduce((sum, version) => sum + version.bytes, 0);
    const keptFiles = () =>
      readdirSync(space.store, { recursive: true }).filter((entry) => String(entry).endsWith('.png'));
    for (const name of ['a', 'b', 'c']) space.write(`${name}.png`, name.repeat(10));
    await store.snapshot('s1', 'v1', [space.source('image', 'a.png')]);
    await store.snapshot('s1', 'v2', [space.source('image', 'b.png')]);

    // Each tab's newest stays, so a third tab's 10 bytes cannot fit in 25.
    await assert.rejects(store.snapshot('s1', 'v3', [space.source('image', 'c.png')]), VersionHistoryFullError);
    assert.deepEqual([numbers('v1'), numbers('v2'), numbers('v3')], [[1], [1], []]);
    assert.ok(total() <= 25);

    // The shown (pinned) version stays too: v1's next version has no room.
    pinned = 1;
    space.write('a.png', 'A'.repeat(10));
    await assert.rejects(store.snapshot('s1', 'v1', [space.source('image', 'a.png')]), VersionHistoryFullError);
    assert.deepEqual(numbers('v1'), [1], 'the version list is unchanged');
    assert.ok(total() <= 25);

    // Once v1's old version may go, the new one fits within the cap.
    pinned = null;
    const kept = await store.snapshot('s1', 'v1', [space.source('image', 'a.png')]);
    assert.equal(kept.n, 2);
    assert.deepEqual(numbers('v1'), [2]);
    assert.ok(total() <= 25);
    assert.equal(keptFiles().length, 2, 'skipped snapshots leave no files behind');
  } finally {
    space.cleanup();
  }
});

test('restore writes re-resolve the folder inside cwd, replace via a temp file, and never follow a link', async () => {
  const space = workspace();
  const outside = join(space.root, 'outside');
  mkdirSync(outside);
  writeFileSync(join(outside, 'site.css'), 'outside');
  try {
    const root = realpathSync(space.cwd);
    space.write('site/css/site.css', 'old');
    await writeFileInside(root, join(root, 'site', 'css', 'site.css'), Buffer.from('new'));
    assert.equal(readFileSync(join(space.cwd, 'site', 'css', 'site.css'), 'utf8'), 'new');
    assert.deepEqual(readdirSync(join(space.cwd, 'site', 'css')), ['site.css'], 'no temp file is left behind');

    // The folder swapped for a link outside since it was validated: refused.
    renameSync(join(space.cwd, 'site', 'css'), join(space.cwd, 'site', 'css-old'));
    symlinkSync(outside, join(space.cwd, 'site', 'css'), 'junction');
    await assert.rejects(
      writeFileInside(root, join(root, 'site', 'css', 'site.css'), Buffer.from('x')),
      /site\/css\/site\.css is outside the working directory/
    );
    // A link at the destination itself is refused, never followed.
    symlinkSync(outside, join(space.cwd, 'site', 'app.js'), 'junction');
    await assert.rejects(
      writeFileInside(root, join(root, 'site', 'app.js'), Buffer.from('x')),
      /site\/app\.js is a link/
    );
    await assert.rejects(
      writeFileInside(root, join(space.root, 'x.css'), Buffer.from('x')),
      /outside the working directory/
    );
    assert.deepEqual(readdirSync(outside), ['site.css'], 'nothing landed outside');
    assert.equal(readFileSync(join(outside, 'site.css'), 'utf8'), 'outside');
  } finally {
    space.cleanup();
  }
});

test('a file with another hard link outside cwd is never written in place', async () => {
  const space = workspace();
  const outside = join(space.root, 'outside');
  mkdirSync(outside);
  writeFileSync(join(outside, 'shared.css'), 'outside');
  try {
    const root = realpathSync(space.cwd);
    linkSync(join(outside, 'shared.css'), join(space.cwd, 'site', 'shared.css'));
    await assert.rejects(
      writeFileInside(root, join(root, 'site', 'shared.css'), Buffer.from('restored')),
      /site\/shared\.css has other hard links; not restored/
    );
    // The link appearing between validation and the open is caught on the handle too.
    space.write('site/solo.css', 'inside');
    await assert.rejects(
      writeFileInside(root, join(root, 'site', 'solo.css'), Buffer.from('restored'), {
        beforeOpen: () => linkSync(join(space.cwd, 'site', 'solo.css'), join(outside, 'solo.css')),
      }),
      /site\/solo\.css has other hard links; not restored/
    );
    assert.equal(readFileSync(join(outside, 'shared.css'), 'utf8'), 'outside', 'the outside file is unchanged');
    assert.equal(readFileSync(join(outside, 'solo.css'), 'utf8'), 'inside');
  } finally {
    space.cleanup();
  }
});

test('a parent swapped for a link between validation and the write changes no outside file', async () => {
  const space = workspace();
  const outside = join(space.root, 'outside');
  mkdirSync(outside);
  writeFileSync(join(outside, 'site.css'), 'outside');
  // A counter, not the clock: two swaps can land in the same millisecond.
  let swaps = 0;
  const swap = () => {
    swaps += 1;
    renameSync(join(space.cwd, 'site', 'css'), join(space.cwd, 'site', `css-old-${swaps}`));
    symlinkSync(outside, join(space.cwd, 'site', 'css'), 'junction');
  };
  try {
    const root = realpathSync(space.cwd);
    // An existing destination: the open lands on the outside file of the same name.
    space.write('site/css/site.css', 'inside');
    await assert.rejects(
      writeFileInside(root, join(root, 'site', 'css', 'site.css'), Buffer.from('restored'), { beforeOpen: swap }),
      /site\/css\/site\.css changed while it was restored; nothing was written/
    );
    assert.equal(readFileSync(join(outside, 'site.css'), 'utf8'), 'outside', 'the outside file is untouched');

    // A missing destination: created outside by the exclusive open, then removed.
    rmSync(join(space.cwd, 'site', 'css'), { recursive: true, force: true });
    mkdirSync(join(space.cwd, 'site', 'css'));
    await assert.rejects(
      writeFileInside(root, join(root, 'site', 'css', 'new.css'), Buffer.from('restored'), { beforeOpen: swap }),
      /site\/css\/new\.css changed while it was restored; nothing was written/
    );
    assert.deepEqual(readdirSync(outside), ['site.css'], 'no file is left outside');
    assert.equal(readFileSync(join(outside, 'site.css'), 'utf8'), 'outside');

    // Without a swap, a missing destination is created in place.
    rmSync(join(space.cwd, 'site', 'css'), { recursive: true, force: true });
    mkdirSync(join(space.cwd, 'site', 'css'));
    await writeFileInside(root, join(root, 'site', 'css', 'new.css'), Buffer.from('restored'));
    assert.equal(readFileSync(join(space.cwd, 'site', 'css', 'new.css'), 'utf8'), 'restored');
  } finally {
    space.cleanup();
  }
});

/** Opened files get no new space: a write covers only bytes the file already
 *  has, and space a file gives up is gone. `refuseAt` also fails that write
 *  (counted from 1). Returns the restore. */
function fillDisk({ refuseAt = 0 } = {}) {
  const original = fsp.open;
  const full = () => Object.assign(new Error('ENOSPC: no space left on device, write'), { code: 'ENOSPC' });
  let writes = 0;
  fsp.open = async (...args) => {
    const handle = await original(...args);
    let space = (await handle.stat()).size;
    const { truncate, write } = handle;
    const writeAt = async (data, offset, length, position) => {
      writes += 1;
      const fits = Math.min(length, Math.max(0, space - position));
      if (!fits) throw full();
      const result = await write.call(handle, data, offset, writes === refuseAt ? 1 : fits, position);
      if (writes === refuseAt) throw full();
      return result;
    };
    handle.write = writeAt;
    handle.writeFile = async (data) => {
      for (let at = 0; at < data.length; ) at += (await writeAt(data, at, data.length - at, at)).bytesWritten;
    };
    handle.truncate = async (length) => {
      await truncate.call(handle, length);
      space = Math.min(space, length);
    };
    return handle;
  };
  syncBuiltinESMExports();
  return () => {
    fsp.open = original;
    syncBuiltinESMExports();
  };
}

test('a full disk leaves the file a restore was rewriting as it was', async () => {
  const space = workspace();
  try {
    const root = realpathSync(space.cwd);
    const file = join(root, 'site', 'page.html');
    const current = () => readFileSync(file, 'utf8');
    space.write('site/page.html', 'the current page');

    let restore = fillDisk();
    try {
      await assert.rejects(writeFileInside(root, file, Buffer.from('a longer kept version of the page')), {
        code: 'ENOSPC',
      });
      assert.equal(current(), 'the current page');
      // A shorter version needs no new space.
      await writeFileInside(root, file, Buffer.from('kept'));
      assert.equal(current(), 'kept');
    } finally {
      restore();
    }

    space.write('site/page.html', 'the current page');
    restore = fillDisk({ refuseAt: 1 });
    try {
      await assert.rejects(writeFileInside(root, file, Buffer.from('KEPT')), { code: 'ENOSPC' });
      assert.equal(current(), 'the current page', 'bytes already replaced are put back');
    } finally {
      restore();
    }
  } finally {
    space.cleanup();
  }
});

test('a full disk leaves no partial file where a restore was creating one', async () => {
  const space = workspace();
  const restore = fillDisk();
  try {
    const root = realpathSync(space.cwd);
    await assert.rejects(writeFileInside(root, join(root, 'site', 'new.html'), Buffer.from('kept')), {
      code: 'ENOSPC',
    });
    assert.equal(existsSync(join(root, 'site', 'new.html')), false);
  } finally {
    restore();
    space.cleanup();
  }
});

const dataUrl = (text) => `data:image/png;base64,${Buffer.from(text).toString('base64')}`;
const tick = () => new Promise((resolve) => setImmediate(resolve));

/** Route the card picture writes (`<version folder>.png`) through
 *  `onWrite(land, path)`; every other write passes. Returns the restore. */
function interceptPictureWrites(onWrite) {
  const original = fsp.writeFile;
  fsp.writeFile = function (path, ...rest) {
    if (!/[\\/]\d+\.png$/.test(String(path))) return original.call(this, path, ...rest);
    return onWrite(() => original.call(this, path, ...rest), String(path));
  };
  syncBuiltinESMExports();
  return () => {
    fsp.writeFile = original;
    syncBuiltinESMExports();
  };
}

async function withHeldPictureWrites(body) {
  const space = workspace();
  const held = [];
  const restore = interceptPictureWrites(
    (land) =>
      new Promise((resolve, reject) => {
        held.push(() => land().then(resolve, reject));
      })
  );
  try {
    await body({ space, held, store: createVisualizeVersionStore({ directory: space.store }) });
  } finally {
    restore();
    space.cleanup();
  }
}

test("a card picture file is part of the tab's work: settled() waits for it", () =>
  withHeldPictureWrites(async ({ space, held, store }) => {
    space.write('chart.png', 'png-1');
    const version = await store.snapshot('s1', 'v1', [space.source('image', 'chart.png')]);
    assert.equal(store.keepThumbnail('s1', 'v1', 1, dataUrl('PIC-1')), true);
    assert.equal(store.list('s1', 'v1')[0].thumbnail, dataUrl('PIC-1'), 'in memory at once');

    let settled = false;
    const waiting = store.settled().then(() => {
      settled = true;
    });
    await tick();
    assert.equal(held.length, 1);
    assert.equal(settled, false, 'settled() returned before the picture file existed');
    held.shift()();
    await waiting;
    assert.equal(readFileSync(`${version.dir}.png`, 'utf8'), 'PIC-1');
  }));

test('a close while a card picture is being written waits for it, then removes everything', () =>
  withHeldPictureWrites(async ({ space, held, store }) => {
    space.write('chart.png', 'png-1');
    const version = await store.snapshot('s1', 'v1', [space.source('image', 'chart.png')]);
    assert.equal(store.keepThumbnail('s1', 'v1', 1, dataUrl('PIC-2')), true);
    await tick();
    assert.equal(held.length, 1);
    let dropped = false;
    const dropping = store.drop('s1', 'v1').then(() => {
      dropped = true;
    });
    await tick();
    assert.equal(dropped, false, 'drop() removed the tab folder under a running picture write');
    held.shift()();
    await dropping;
    assert.equal(existsSync(dirname(version.dir)), false, 'no folder or stray file is left');
  }));

test('a drop nobody awaits (as the service closes a tab) is still waited for by settled()', () =>
  withHeldPictureWrites(async ({ space, held, store }) => {
    space.write('chart.png', 'png-2');
    const second = await store.snapshot('s1', 'v2', [space.source('image', 'chart.png')]);
    store.keepThumbnail('s1', 'v2', 1, dataUrl('PIC-3'));
    await tick();
    assert.equal(held.length, 1);
    void store.drop('s1', 'v2');
    let settled = false;
    const closing = store.settled().then(() => {
      settled = true;
    });
    await tick();
    assert.equal(settled, false, 'settled() ignored the dropped tab still writing');
    held.shift()();
    await closing;
    assert.equal(existsSync(dirname(second.dir)), false, 'the closed tab left no folder or file');
  }));

test('a failed picture write is logged and blocks nothing; a version evicted while it waited gets no file', async () => {
  const space = workspace();
  const attempts = [];
  const restore = interceptPictureWrites((_land, path) => {
    attempts.push(path);
    return Promise.reject(new Error('disk full'));
  });
  const warn = console.warn;
  const warnings = [];
  console.warn = (...args) => warnings.push(args.join(' '));
  try {
    const store = createVisualizeVersionStore({ directory: space.store, maxVersionsPerTab: 1 });
    space.write('chart.png', 'png-1');
    await store.snapshot('s1', 'v1', [space.source('image', 'chart.png')]);
    assert.equal(store.keepThumbnail('s1', 'v1', 1, dataUrl('PIC-1')), true);
    await store.settled();
    assert.deepEqual(warnings, ['visualize card picture write failed: disk full']);
    assert.equal(attempts.length, 1);

    // Later work still runs; the picture queued behind the snapshot that evicts
    // its version is never written.
    space.write('chart.png', 'png-2');
    const second = store.snapshot('s1', 'v1', [space.source('image', 'chart.png')]);
    assert.equal(store.keepThumbnail('s1', 'v1', 1, dataUrl('PIC-LATE')), true);
    assert.equal((await second)?.n, 2);
    await store.settled();
    assert.deepEqual(
      store.list('s1', 'v1').map((version) => version.n),
      [2]
    );
    assert.equal(attempts.length, 1, 'the evicted version was not written');
  } finally {
    console.warn = warn;
    restore();
    space.cleanup();
  }
});

test('changedRestoreAssets and versionChanges skip reading live files whose size differs from kept snapshots', async () => {
  const space = workspace();
  const originalReadFile = fsp.readFile;
  const readPaths = [];
  fsp.readFile = function wrappedReadFile(path, ...rest) {
    readPaths.push(String(path));
    return originalReadFile.call(this, path, ...rest);
  };
  syncBuiltinESMExports();
  try {
    const store = createVisualizeVersionStore({ directory: space.store });
    space.write('index.html', '<link rel="stylesheet" href="style.css"><h1>v1</h1>');
    space.write('style.css', 'body{color:red}');
    const pagePath = join(space.cwd, 'index.html');
    const stylePath = join(space.cwd, 'style.css');
    const v1 = await store.snapshot('s1', 'v1', [space.source('html', 'index.html')]);
    assert.ok(v1);

    // Replace both the live pane and the asset with larger files.
    space.write('index.html', `<link rel="stylesheet" href="style.css"><h1>${'L'.repeat(1024)}</h1>`);
    space.write('style.css', `body{color:${'b'.repeat(512)}}`);
    readPaths.length = 0;

    const assets = await changedRestoreAssets(v1);
    assert.deepEqual(assets, ['style.css']);
    assert.equal(readPaths.includes(pagePath), false, 'changedRestoreAssets never reads live pane file');
    assert.equal(readPaths.includes(stylePath), false, 'changedRestoreAssets skips reading size-mismatched live asset');

    readPaths.length = 0;
    const changes = await versionChanges(v1, [pagePath]);
    assert.deepEqual(
      changes.map((change) => change.name),
      ['style.css', 'index.html']
    );
    assert.equal(readPaths.includes(pagePath), false, 'versionChanges skips reading size-mismatched live pane file');
    assert.equal(readPaths.includes(stylePath), false, 'versionChanges skips reading size-mismatched live asset');
  } finally {
    fsp.readFile = originalReadFile;
    syncBuiltinESMExports();
    space.cleanup();
  }
});
