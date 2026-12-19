import assert from 'node:assert/strict';
import { test } from 'node:test';
import { installTestDom } from './test-support/test-dom.mjs';

const { restore } = installTestDom(null, {
  html: '<!doctype html><html><head></head><body></body></html>',
  actEnvironment: false,
});
test.after(() => restore());

const { closeSessionTerminalTab, getSessionTerminalTabs, openSessionTerminalTab, sessionTerminalId } = await import(
  './session-terminal-tabs.ts'
);
const { forgetTerminalRun, holdSessionTerminalRuns, isLatestTerminalRun, noteTerminalRun, releaseSessionTerminalRuns } =
  await import('./terminal-run-status.ts');

test('closing a terminal keeps which of its runs was newest', () => {
  const tab = openSessionTerminalTab('s-closed').id;
  noteTerminalRun('s-closed', tab, 'run-1', 1);
  noteTerminalRun('s-closed', tab, 'run-2', 2);

  closeSessionTerminalTab('s-closed', tab);
  forgetTerminalRun('s-closed', tab);
  assert.equal(isLatestTerminalRun('s-closed', tab, 'run-1'), false, 'an overtaken run stays over');
  assert.ok(isLatestTerminalRun('s-closed', tab, 'run-2'));
});

test('runs of a terminal this device has no tab for are still ordered', () => {
  // A second device shows the rows before any run notice adopts the tab.
  noteTerminalRun('s-second-device', 'session-terminal-2', 'run-1', 1);
  noteTerminalRun('s-second-device', 'session-terminal-2', 'run-2', 2);
  assert.equal(
    isLatestTerminalRun('s-second-device', 'session-terminal-2', 'run-1'),
    false,
    'only the newest follows the terminal'
  );
  assert.ok(isLatestTerminalRun('s-second-device', 'session-terminal-2', 'run-2'));
});

test('a deleted session keeps which run was newest until the last transcript showing it leaves', () => {
  const first = sessionTerminalId('s-deleted');
  getSessionTerminalTabs('s-deleted');
  const releaseMain = holdSessionTerminalRuns('s-deleted');
  const releasePanel = holdSessionTerminalRuns('s-deleted');
  noteTerminalRun('s-deleted', first, 'run-1', 1);
  noteTerminalRun('s-deleted', first, 'run-2', 2);
  releaseSessionTerminalRuns('s-deleted');
  assert.equal(isLatestTerminalRun('s-deleted', first, 'run-1'), false, 'a panel still shows the rows');
  releaseMain();
  assert.equal(isLatestTerminalRun('s-deleted', first, 'run-1'), false, 'another transcript still shows them');
  releasePanel();
  assert.ok(isLatestTerminalRun('s-deleted', first, 'run-1'), 'nothing is known of the session any more');
});

test('a deleted session no transcript shows forgets its runs at once', () => {
  noteTerminalRun('s-unshown', 'session-terminal:s-unshown', 'run-1', 1);
  noteTerminalRun('s-unshown', 'session-terminal:s-unshown', 'run-2', 2);
  releaseSessionTerminalRuns('s-unshown');
  assert.ok(isLatestTerminalRun('s-unshown', 'session-terminal:s-unshown', 'run-1'));
});

test('a live session keeps its runs after its transcripts leave', () => {
  const release = holdSessionTerminalRuns('s-live');
  noteTerminalRun('s-live', 'session-terminal:s-live', 'run-1', 1);
  noteTerminalRun('s-live', 'session-terminal:s-live', 'run-2', 2);
  release();
  releaseSessionTerminalRuns('s-other');
  assert.equal(isLatestTerminalRun('s-live', 'session-terminal:s-live', 'run-1'), false);
});
