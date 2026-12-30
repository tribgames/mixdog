import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import * as os from 'node:os';
import test from 'node:test';

const { raiseVisibleWindows } = await import('./window-priority.ts');
const { PRIORITY_ABOVE_NORMAL, PRIORITY_NORMAL, PRIORITY_LOW } = os.constants.priority;

const windowOf = (pid, visible) => ({
  isDestroyed: () => false,
  isVisible: () => visible,
  isMinimized: () => false,
  webContents: { getOSProcessId: () => pid },
});

test('only what is on screen is raised, and no child of a raised process is', {
  skip: process.platform !== 'win32' && 'Windows only',
}, () => {
  const classes = new Map([
    [1, PRIORITY_NORMAL],
    [2, PRIORITY_LOW],
    [3, PRIORITY_ABOVE_NORMAL],
  ]);
  raiseVisibleWindows([windowOf(1, true), windowOf(2, false), windowOf(3, false), windowOf(0, true)], {
    getPriority: (pid) => classes.get(pid),
    setPriority: (pid, priority) => classes.set(pid, priority),
  });
  assert.deepEqual([...classes.values()], [PRIORITY_ABOVE_NORMAL, PRIORITY_LOW, PRIORITY_NORMAL]);

  const own = os.getPriority(0);
  try {
    os.setPriority(0, PRIORITY_ABOVE_NORMAL);
    const child = execFileSync(process.execPath, ['-p', "require('node:os').getPriority(0)"], { windowsHide: true });
    assert.equal(Number(child), PRIORITY_NORMAL);
  } finally {
    os.setPriority(0, own);
  }
});
