import assert from 'node:assert/strict';
import test from 'node:test';
import { SIDE_FILE_TAB_LIMIT, planSideFileOpen, sideFileKey } from './side-file-tabs.ts';
import { normalizePaneSideDocks, paneDockActiveFile, withPaneDockFileOpened } from './pane-side-dock.tsx';

const ref = (rel) => ({ project: 'C:/p', rel });
const keyOf = (rel) => sideFileKey(ref(rel));
const rels = (plan) => plan.files.map((file) => file.rel);
const empty = { files: [], active: null };
const open = (tabs, rel, options, nonce = 1) => planSideFileOpen(tabs, ref(rel), nonce, options);
const asTabs = (plan) => ({ files: plan.files, active: plan.active });

function filled(count) {
  let plan = empty;
  for (let index = 0; index < count; index += 1) {
    plan = open(asTabs(plan), `f${index}.ts`, { preview: false, now: 100 + index }, index);
  }
  return plan;
}

test('the 9th tab evicts the least recently opened, never the active, new or dirty one', () => {
  const eight = filled(SIDE_FILE_TAB_LIMIT);
  assert.equal(eight.files.length, SIDE_FILE_TAB_LIMIT);
  const ninth = open(asTabs(eight), 'new.ts', { preview: false, now: 500 }, 99);
  assert.equal(ninth.files.length, SIDE_FILE_TAB_LIMIT);
  assert.ok(!rels(ninth).includes('f0.ts'), 'oldest evicted');
  assert.deepEqual(
    ninth.removed.map((file) => file.rel),
    ['f0.ts']
  );
  // The oldest is the active tab: the next oldest goes.
  const activeOldest = { files: eight.files, active: keyOf('f0.ts') };
  assert.ok(!rels(open(activeOldest, 'new.ts', { now: 500 }, 99)).includes('f1.ts'));
  assert.ok(rels(open(activeOldest, 'new.ts', { now: 500 }, 99)).includes('f0.ts'));
  // Dirty tabs are skipped.
  const dirty = new Set([keyOf('f0.ts'), keyOf('f1.ts')]);
  const skipped = open(asTabs(eight), 'new.ts', { now: 500, isDirty: (key) => dirty.has(key) }, 99);
  assert.ok(rels(skipped).includes('f0.ts') && rels(skipped).includes('f1.ts'));
  assert.ok(!rels(skipped).includes('f2.ts'));
  // Every candidate dirty: more than 8 rather than dropping unsaved work.
  const all = new Set(eight.files.map((file) => sideFileKey(file)));
  const kept = open(asTabs(eight), 'new.ts', { now: 500, isDirty: (key) => all.has(key) }, 99);
  assert.equal(kept.files.length, SIDE_FILE_TAB_LIMIT + 1);
  assert.deepEqual(kept.removed, []);
});

test('a stored single file migrates to a one-tab list; the tab list round-trips', () => {
  const groups = [['source-control']];
  const legacy = {
    'pane-1': {
      open: true,
      view: 'source-control',
      surface: 'file',
      diff: null,
      file: { project: 'C:/p', rel: 'src/a.ts', line: 4, nonce: 7 },
    },
  };
  const migrated = normalizePaneSideDocks(legacy, ['pane-1'], groups, false)['pane-1'];
  assert.equal(migrated.surface, 'file');
  assert.equal(migrated.files.length, 1);
  assert.equal(migrated.files[0].rel, 'src/a.ts');
  assert.equal(migrated.files[0].openedAt, 7);
  assert.equal(migrated.activeFile, sideFileKey(migrated.files[0]));
  assert.equal('file' in migrated, false);

  let entry = migrated;
  entry = withPaneDockFileOpened(entry, ref('b.ts'), 8, { preview: true, now: 50 });
  const stored = JSON.parse(JSON.stringify({ 'pane-1': entry }));
  const restored = normalizePaneSideDocks(stored, ['pane-1'], groups, false)['pane-1'];
  assert.deepEqual(
    restored.files.map((file) => [file.rel, Boolean(file.preview)]),
    [
      ['src/a.ts', false],
      ['b.ts', true],
    ]
  );
  assert.equal(paneDockActiveFile(restored).rel, 'b.ts');
});
