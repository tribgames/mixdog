import assert from 'node:assert/strict';
import { EventEmitter } from 'node:events';
import test from 'node:test';

import { createPageFullscreen } from './page-fullscreen.ts';

const fakeGuest = () => {
  const guest = new EventEmitter();
  guest.destroyed = false;
  guest.scripts = [];
  guest.isDestroyed = () => guest.destroyed;
  guest.executeJavaScript = async (script) => {
    guest.scripts.push(script);
    // The page leaves fullscreen when asked to.
    if (script === 'document.exitFullscreen()') guest.emit('leave-html-full-screen');
  };
  return guest;
};

const fakeShell = ({ fullscreen = false, visible = true } = {}) => {
  const shell = new EventEmitter();
  shell.fullscreen = fullscreen;
  shell.isDestroyed = () => false;
  shell.isVisible = () => visible;
  shell.isFullScreen = () => shell.fullscreen;
  shell.setFullScreen = (on) => {
    shell.fullscreen = on;
    if (!on) shell.emit('leave-full-screen');
  };
  shell.webContents = new EventEmitter();
  shell.webContents.backgroundThrottling = true;
  shell.webContents.off = shell.webContents.removeListener;
  return shell;
};

const setup = (shellOptions) => {
  const shell = fakeShell(shellOptions);
  const guest = fakeGuest();
  const other = fakeGuest();
  const current = { s1: guest };
  const changes = [];
  const fullscreen = createPageFullscreen({
    shellOf: () => shell,
    viewerOf: (g) => (g === guest || g === other ? 's1' : undefined),
    currentGuest: (viewer) => current[viewer] ?? null,
    isShown: () => shellOptions?.shown ?? true,
    changed: (viewer, active) => changes.push([viewer, active]),
  });
  fullscreen.watch(guest);
  fullscreen.watch(other);
  return { shell, guest, other, current, changes, fullscreen };
};

const pressEscape = (shell) => {
  let prevented = false;
  shell.webContents.emit(
    'before-input-event',
    { preventDefault: () => (prevented = true) },
    { type: 'keyDown', key: 'Escape' }
  );
  return prevented;
};

test('the window comes back at once from a page that hangs, whatever takes the page out of it', () => {
  const reload = { isMainFrame: true, isSameDocument: false };
  for (const [what, take] of Object.entries({
    Escape: ({ shell }) => pressEscape(shell),
    'a dialog or an approval': ({ fullscreen }) => fullscreen.leave('s1'),
    'another tab': ({ fullscreen, current, other }) => {
      current.s1 = other;
      fullscreen.reconcile('s1');
    },
    'a move to another window': ({ fullscreen, guest }) => fullscreen.moved([guest]),
    'a reload of the app': ({ shell }) => shell.webContents.emit('did-start-navigation', reload),
    'a crash of the app': ({ shell }) => shell.webContents.emit('render-process-gone'),
  })) {
    const scene = setup();
    const { shell, guest, changes, fullscreen } = scene;
    guest.executeJavaScript = () => new Promise(() => {});
    guest.emit('enter-html-full-screen');
    shell.webContents.emit('did-start-navigation', { isMainFrame: true, isSameDocument: true });
    fullscreen.leave('another');
    assert.equal(shell.fullscreen, true);
    take(scene);
    assert.equal(shell.fullscreen, false, what);
    assert.deepEqual(changes.at(-1), ['s1', false], what);
    assert.equal(shell.webContents.listenerCount('did-start-navigation'), 0);
  }
});
