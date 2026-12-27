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
import { join } from 'node:path';
import test from 'node:test';

import { createCoreLocalPages, setCoreLocalPages } from '../core-local-pages.ts';
import { pageAssetType } from './test-fixtures/page-server-stand-in.ts';

import {
  createVisualizeVersionStore,
  keptAssetNames,
  keptTargets,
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
