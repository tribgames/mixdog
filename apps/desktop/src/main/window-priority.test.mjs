import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import * as os from 'node:os';
import test from 'node:test';

const { raiseForegroundPriority, raiseVisibleWindows } = await import('./window-priority.ts');
const { PRIORITY_ABOVE_NORMAL, PRIORITY_NORMAL, PRIORITY_LOW } = os.constants.priority;

const windowOf = (pid, visible) => ({
  isDestroyed: () => false,
  isVisible: () => visible,
  isMinimized: () => false,
  webContents: { getOSProcessId: () => pid },
});

test('a window is raised as it wakes the watch, and one that came on screen unannounced by the slow pass', (t) => {
  t.mock.timers.enable({ apis: ['setInterval'] });
  const classes = new Map();
  let visible = false;
  let created;
  const events = new Map();
  const window = { ...windowOf(1, false), isVisible: () => visible, on: (name, run) => events.set(name, run) };
  raiseForegroundPriority(
    () => [window],
    { on: (_name, run) => (created = run) },
    { getPriority: (pid) => classes.get(pid) ?? PRIORITY_NORMAL, setPriority: (pid, next) => classes.set(pid, next) }
  );
  created({}, window);
  visible = true;
  events.get('show')();
  assert.equal(classes.get(1), PRIORITY_ABOVE_NORMAL);
  visible = false;
  t.mock.timers.tick(1_000);
  assert.equal(classes.get(1), PRIORITY_NORMAL);
  visible = true;
  t.mock.timers.tick(4_000);
  assert.equal(classes.get(1), PRIORITY_ABOVE_NORMAL);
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
