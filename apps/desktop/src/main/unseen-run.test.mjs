import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { fileURLToPath } from 'node:url';
import test from 'node:test';

import { holdSystemSurfaces } from './unseen-run.ts';

function surfaces() {
  const reached = [];
  const real = (name) => () => reached.push(name);
  class Notification {}
  Notification.prototype.show = real('toast');
  const shell = Object.fromEntries(
    ['beep', 'openExternal', 'openPath', 'showItemInFolder'].map((name) => [name, real(name)])
  );
  const dialog = Object.fromEntries(
    ['showMessageBox', 'showMessageBoxSync', 'showErrorBox', 'showOpenDialog', 'showSaveDialog'].map((name) => [
      name,
      real(name),
    ])
  );
  const switches = [];
  const dock = { bounce: real('bounce'), hide: () => switches.push('dock hidden') };
  let sessionCreated;
  const app = {
    commandLine: { appendSwitch: (name) => switches.push(name) },
    dock,
    on: (_name, listener) => {
      sessionCreated = listener;
    },
  };
  const log = [];
  holdSystemSurfaces({ app, dialog, shell, Notification }, (line) => log.push(line));
  return { reached, switches, log, dialog, shell, Notification, dock, sessionCreated };
}

test('a hidden run shows no toast or Dock icon, opens nothing outside the app and says what it held', async () => {
  const { reached, switches, log, shell, Notification, dock } = surfaces();
  new Notification().show();
  shell.beep();
  dock.bounce('informational');
  await shell.openExternal('https://example.com');
  // An empty answer is Electron's word for an opened file.
  assert.equal(await shell.openPath('C:\\a.txt'), '');
  shell.showItemInFolder('C:\\a.txt');
  assert.deepEqual(reached, []);
  assert.deepEqual(switches, ['mute-audio', 'dock hidden']);
  assert.equal(log.length, 4);
});

test('a hidden run answers its dialogs as cancelled, with or without a window', async () => {
  const { reached, log, dialog } = surfaces();
  const parent = {};
  assert.deepEqual(await dialog.showOpenDialog(parent, {}), { canceled: true, filePaths: [] });
  assert.deepEqual(await dialog.showSaveDialog({}), { canceled: true, filePath: '' });
  const restart = { message: 'Restart?', buttons: ['Restart', 'Keep running'], defaultId: 0, cancelId: 1 };
  assert.deepEqual(await dialog.showMessageBox(parent, restart), { response: 1, checkboxChecked: false });
  assert.equal(dialog.showMessageBoxSync({ message: 'Save?', buttons: ['Yes', 'Later', 'No'] }), 2);
  assert.equal(dialog.showMessageBoxSync({ message: 'Done', buttons: ['OK'] }), 0);
  dialog.showErrorBox('Broken', 'text');
  assert.deepEqual(reached, []);
  assert.equal(log.length, 6);
});

test('pages of a hidden run are refused notifications and keep their other permissions', () => {
  const { sessionCreated } = surfaces();
  let request;
  let check;
  const session = {
    setPermissionRequestHandler: (handler) => {
      request = handler;
    },
    setPermissionCheckHandler: (handler) => {
      check = handler;
    },
  };
  const requested = (permission) => {
    let granted;
    request(null, permission, (answer) => {
      granted = answer;
    });
    return granted;
  };
  sessionCreated(session);
  assert.deepEqual([requested('notifications'), requested('geolocation')], [false, true]);
  assert.deepEqual([check(null, 'notifications'), check(null, 'geolocation')], [false, true]);
  session.setPermissionRequestHandler((_contents, permission, callback) => callback(permission !== 'geolocation'));
  session.setPermissionCheckHandler((_contents, permission) => permission !== 'geolocation');
  assert.deepEqual([requested('notifications'), requested('geolocation'), requested('midi')], [false, false, true]);
  assert.deepEqual(
    [check(null, 'notifications'), check(null, 'geolocation'), check(null, 'midi')],
    [false, false, true]
  );
});

test('an installed app takes no notice of the switch it inherits', () => {
  const read = (isPackaged) => {
    const script = `
      import { registerHooks } from 'node:module';
      const source = 'export const app = { isPackaged: ${isPackaged} }; export class BrowserWindow {}';
      registerHooks({
        resolve: (name, context, next) =>
          name === 'electron' ? { url: 'data:text/javascript,' + encodeURIComponent(source), shortCircuit: true } : next(name, context),
      });
      const { runsUnseen } = await import('./src/main/browser-window.ts');
      console.log(runsUnseen);`;
    return execFileSync(
      process.execPath,
      ['--import', './scripts/test-env.mjs', '--import', './scripts/test-tsx.mjs', '--input-type=module', '-e', script],
      {
        cwd: fileURLToPath(new URL('../..', import.meta.url)),
        encoding: 'utf8',
        env: { ...process.env, MIXDOG_DESKTOP_HIDDEN_WINDOW: 'desktop' },
      }
    ).trim();
  };
  assert.equal(read(false), 'true');
  assert.equal(read(true), 'false');
});
