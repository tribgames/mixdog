import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import { installTestDom } from './test-support/test-dom.mjs';
import { SessionDiffPane } from './SessionDiffPane.tsx';
import { requestSessionDiffTurn } from './session-diff-focus.ts';
import { bumpTurnChangesEpoch, fileIdentity, resetTurnChangesCache } from './turn-changes-model.ts';

const h = React.createElement;
const ROOT = 'C:/turn-repo';
const PLAN = 'src/rules/shared/25-plan.md';
const NOTES = 'docs/notes.md';
const patchFor = (path) => `diff --git a/${path} b/${path}\n--- a/${path}\n+++ b/${path}\n@@ -1 +1 @@\n-a\n+b\n`;
const turnPatchFor = (path) =>
  `diff --git a/${path} b/${path}\n--- a/${path}\n+++ b/${path}\n@@ -1,2 +1,3 @@\n-a\n-b\n+c\n+d\n+e\n`;
const turnFile = (path, extra = {}) => ({
  path,
  status: 'M',
  additions: 3,
  deletions: 2,
  state: 'applied',
  revertable: true,
  ...extra,
});

const RECORD = { checkpointId: 'cp', boundary: 'done' };

/** A Git pane whose Changes source lists `sourceFiles`; `getTurnChanges`
 *  answers `files` (each file's patch unless it has a reason), or `answer`
 *  (given the reply, how many reads came before and what this one asks).
 *  `first` runs before the pane mounts. */
async function mountTurnPane(
  t,
  { files = [turnFile(PLAN), turnFile(NOTES)], sourceFiles = ['other.ts'], answer, props = {}, first } = {}
) {
  resetTurnChangesCache();
  const view = installTestDom(t, {
    expose: ['navigator', 'HTMLElement', 'Node', 'Event', 'MouseEvent', 'KeyboardEvent'],
    rootId: 'root',
  });
  const reads = [];
  /** The source's own reads: its file list and each file's patch. */
  const sourceReads = [];
  view.window.mixdogDesktop = {
    gitReview: async () => {
      sourceReads.push('list');
      return {
        repository: true,
        root: ROOT,
        base: 'HEAD',
        files: sourceFiles.map((path) => ({ path, status: 'M', additions: 1, deletions: 1, untracked: false })),
      };
    },
    gitReviewDiff: async (_cwd, path) => {
      sourceReads.push(path);
      return patchFor(path);
    },
    invokeCapability: async (request) => {
      if (request.capability !== 'getTurnChanges') return { value: null };
      const [options] = request.args;
      reads.push(options);
      const reply = {
        status: 'ready',
        checkpointId: options.checkpointId,
        revision: 1,
        root: ROOT,
        files,
        patch: files
          // As the runtime: a file is named by its recorded path or an absolute one.
          .filter(
            (file) =>
              !file.reason && (!options.file || fileIdentity(ROOT, file.path) === fileIdentity(ROOT, options.file))
          )
          .map((file) => turnPatchFor(file.path))
          .join(''),
        canUndo: true,
        canReapply: false,
      };
      return { value: answer ? await answer(reply, reads.length, options) : reply };
    },
  };
  t.mock.timers.enable({ apis: ['setTimeout'] });
  const settle = (ms = 150) =>
    act(async () => {
      const step = 150;
      for (let elapsed = 0; elapsed < ms; elapsed += step) {
        await new Promise((resolve) => setImmediate(resolve));
        t.mock.timers.tick(Math.min(step, ms - elapsed));
      }
      await new Promise((resolve) => setImmediate(resolve));
      t.mock.timers.tick(step);
      await new Promise((resolve) => setImmediate(resolve));
    });
  const render = async (extra = {}) => {
    await act(async () =>
      view.root.render(
        h(SessionDiffPane, { active: true, onClose() {}, sessionId: 'turn-pane', cwd: ROOT, ...props, ...extra })
      )
    );
    await settle();
  };
  first?.();
  await render();
  const q = (selector) => view.document.querySelector(selector);
  const open = async (path, options = {}) => {
    await act(async () => requestSessionDiffTurn('turn-pane', RECORD, path, options));
    await settle();
  };
  const click = async (selector) => {
    await act(async () => q(selector).click());
    await settle();
  };
  return {
    ...view,
    reads,
    sourceReads,
    /** The reads of patches: the record's file list is read once, without one. */
    patchReads: () => reads.filter((read) => read.patch),
    settle,
    render,
    open,
    click,
    q,
    tab: (path) => q(`[data-session-diff-tab="${path}"]`),
    section: (path) => q(`.session-diff-section[data-session-diff-path="${path}"]`),
    paths: () =>
      [...view.document.querySelectorAll('.session-diff-section')].map((section) => section.dataset.sessionDiffPath),
    changesActive: () => {
      const tab = q('[data-session-diff-changes-tab]');
      return tab ? tab.classList.contains('is-active') : q('[data-session-diff-tab]') === null;
    },
    back: () => click('.session-diff-turn-scope button'),
    /** Picks a ⋯ item of the panel's header row by its label. */
    menu: async (label) => {
      await click('.session-diff-header .dock-header-more');
      const item = [...view.document.querySelectorAll('.dock-header-menu button')].find(
        (button) => button.textContent === label
      );
      await act(async () => item.click());
      await settle();
    },
  };
}

test('a card file shows that file of the turn, read alone; View changes then shows every file of the turn', async (t) => {
  const view = await mountTurnPane(t);
  assert.equal(view.changesActive(), true, 'the list shows its one Changes tab');
  assert.ok(view.q('.session-diff-summary-line .session-diff-source-select'), 'the base opens the body');
  assert.deepEqual(view.paths(), ['other.ts']);
  await view.open(PLAN);
  assert.deepEqual(view.reads, [{ checkpointId: 'cp' }, { checkpointId: 'cp', patch: true, file: PLAN }]);
  assert.equal(view.patchReads().length, 1, 'only that file’s patch');
  assert.ok(view.q(`[data-session-diff-tab="${PLAN}"]`).classList.contains('is-active'));
  assert.equal(view.q('[data-session-diff-changes-tab]'), null, 'a file’s diff never shares the Changes strip');
  assert.deepEqual(view.paths(), [PLAN]);
  assert.match(view.q('.session-diff-section').textContent, /c[\s\S]*d[\s\S]*e/);
  assert.equal(view.q('.session-diff-source-select'), null);
  assert.equal(view.q('.session-diff-turn-label').textContent, 'Turn changes');
  await view.open('');
  assert.equal(view.changesActive(), true, 'Changes, not the file tab opened before');
  assert.deepEqual(view.paths(), [PLAN, NOTES]);
  assert.equal(view.document.querySelectorAll('.session-diff-section .inline-diff').length, 2);
  assert.deepEqual(view.patchReads().at(-1), { checkpointId: 'cp', patch: true });
});

test('a read of an earlier history epoch changes nothing: an older success or failure answering late', async (t) => {
  const late = { [PLAN]: Promise.withResolvers(), [NOTES]: Promise.withResolvers() };
  let deleted = false;
  const view = await mountTurnPane(t, {
    answer: (reply, _count, options) => {
      // Every read after Delete history finds the record gone; the patches asked for before it answer late.
      if (deleted) return { ...reply, status: 'none', files: [], patch: '' };
      return options.patch ? late[options.file].promise.then(() => reply) : reply;
    },
  });
  await view.open(PLAN);
  await view.open(NOTES);
  await view.menu('Changes list');
  deleted = true;
  await act(async () => bumpTurnChangesEpoch('turn-pane'));
  await view.settle();
  assert.equal(view.q('.utility-dock-empty').textContent, 'No changes');
  await act(async () => late[PLAN].resolve());
  await view.settle();
  assert.equal(view.q('.utility-dock-empty').textContent, 'No changes', 'the older success does not restore rows');
  await act(async () => late[NOTES].reject(new Error('older read failed')));
  await view.settle();
  assert.equal(view.q('.error-notice'), null, 'the older failure does not replace the newer answer');
  assert.equal(view.q('.utility-dock-empty').textContent, 'No changes');
});

test('a tool call’s path is taken under its folder, not the record’s root', async (t) => {
  const APP = 'packages/app/src/a.ts';
  const view = await mountTurnPane(t, {
    files: [turnFile('src/a.ts'), turnFile(APP)],
    props: { cwd: `${ROOT}/packages/app` },
  });
  // The call names no folder: the session’s.
  await view.open('src/a.ts', { cwd: '' });
  assert.equal(view.patchReads()[0].file, `${ROOT}/${APP}`);
  assert.ok(view.tab(APP).classList.contains('is-active'));
  assert.deepEqual(view.paths(), [APP]);
  await view.open('a.ts', { cwd: `${ROOT}/src` });
  assert.ok(view.tab('src/a.ts').classList.contains('is-active'));
  assert.deepEqual(view.paths(), ['src/a.ts']);
});

test('after Undo a turn file opens where it is: an undone addition is gone, an undone deletion is back', async (t) => {
  const opened = [];
  const view = await mountTurnPane(t, {
    files: [
      turnFile('added.ts', { status: 'A', deletions: 0, state: 'reverted' }),
      turnFile('removed.ts', { status: 'D', additions: 0, state: 'reverted' }),
    ],
    props: { onOpenFile: (path) => opened.push(path) },
  });
  await view.open('');
  const listed = (path) => view.section(path).querySelector('.session-diff-open');
  assert.equal(listed('added.ts').disabled, true);
  assert.equal(listed('removed.ts').disabled, false);
  await act(async () => listed('removed.ts').click());
  assert.deepEqual(opened, ['removed.ts']);
  // The file's own tab decides the same.
  await view.open('added.ts');
  assert.equal(view.q('.session-diff-file-band .session-diff-open').disabled, true);
  await view.open('removed.ts');
  await view.click('.session-diff-file-band .session-diff-open');
  assert.deepEqual(opened, ['removed.ts', 'removed.ts']);
});
