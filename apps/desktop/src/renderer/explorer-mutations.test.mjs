import assert from 'node:assert/strict';
import { test } from 'node:test';

import { explorerTransferRels, transferExplorerEntries, trashExplorerEntries } from './explorer-mutations.ts';
import { errorMessage } from './editor-pane-session-errors.ts';

const projectPath = 'C:/demo';

test('a transfer skips itself, its own subtree and a move that changes nothing', () => {
  const rels = ['src', 'src/app', 'docs/readme.md', 'notes.md'];
  assert.deepEqual(explorerTransferRels(rels, 'src', false), ['docs/readme.md', 'notes.md']);
  // A copy into the folder an entry already lives in is a real duplicate.
  assert.deepEqual(explorerTransferRels(rels, 'src', true), ['src/app', 'docs/readme.md', 'notes.md']);
  assert.deepEqual(explorerTransferRels(['src'], 'src/app', true), []);
  assert.deepEqual(explorerTransferRels(['notes.md'], '', false), []);
  assert.deepEqual(explorerTransferRels(['docs/readme.md'], '', false), ['docs/readme.md']);
});

test('a transfer runs one entry at a time and reports the first failure', async () => {
  const calls = [];
  let inFlight = 0;
  let peakInFlight = 0;
  const track = async (kind, rel) => {
    inFlight += 1;
    peakInFlight = Math.max(peakInFlight, inFlight);
    await Promise.resolve();
    calls.push([kind, rel]);
    inFlight -= 1;
  };
  const api = {
    copyProjectEntry: async (_project, rel) => {
      await track('copy', rel);
      return { name: rel };
    },
    moveProjectEntry: async (_project, rel) => {
      await track('move', rel);
      if (rel !== 'ok.txt') throw new Error(`EBUSY: ${rel} is locked`);
    },
  };
  const copied = await transferExplorerEntries({
    api,
    projectPath,
    rels: ['a.txt', 'b.txt'],
    targetDirRel: 'docs',
    copy: true,
  });
  assert.deepEqual(copied.failed, []);
  assert.equal(copied.firstError, undefined);
  assert.deepEqual(calls, [
    ['copy', 'a.txt'],
    ['copy', 'b.txt'],
  ]);
  assert.equal(peakInFlight, 1);

  const moved = await transferExplorerEntries({
    api,
    projectPath,
    rels: ['first.txt', 'ok.txt', 'second.txt'],
    targetDirRel: 'docs',
    copy: false,
  });
  assert.deepEqual(moved.failed, ['first.txt', 'second.txt']);
  assert.equal(errorMessage(moved.firstError), 'EBUSY: first.txt is locked');
});

test('a delete attempts every entry and hands back only what survived', async () => {
  const attempted = [];
  const api = {
    trashProjectEntry: async (_project, rel) => {
      attempted.push(rel);
      if (rel === 'locked.txt') throw new Error('EBUSY: locked.txt is in use');
    },
  };
  const result = await trashExplorerEntries({
    api,
    projectPath,
    rels: ['a.txt', 'locked.txt', 'b.txt'],
  });
  assert.deepEqual(attempted, ['a.txt', 'locked.txt', 'b.txt']);
  assert.deepEqual(result.failed, ['locked.txt']);
  assert.equal(errorMessage(result.firstError), 'EBUSY: locked.txt is in use');
});

test('move transfers route through moveEntry instead of raw moveProjectEntry so open tabs stay synced', async () => {
  const rawMoves = [];
  const routedMoves = [];
  const result = await transferExplorerEntries({
    api: {
      moveProjectEntry: async (...args) => void rawMoves.push(args),
    },
    projectPath,
    rels: ['dirty.ts', 'clean.ts'],
    targetDirRel: 'lib',
    copy: false,
    moveEntry: async (project, rel, targetDir) => {
      routedMoves.push([project, rel, targetDir]);
      if (rel === 'dirty.ts') throw new Error('Save or revert dirty.ts before moving it.');
    },
  });
  assert.deepEqual(rawMoves, [], 'raw moveProjectEntry is bypassed when moveEntry is supplied');
  assert.deepEqual(routedMoves, [
    [projectPath, 'dirty.ts', 'lib'],
    [projectPath, 'clean.ts', 'lib'],
  ]);
  assert.deepEqual(result.failed, ['dirty.ts']);
  assert.match(errorMessage(result.firstError), /dirty\.ts/);
});
