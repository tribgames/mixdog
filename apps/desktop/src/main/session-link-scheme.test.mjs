import assert from 'node:assert/strict';
import { existsSync } from 'node:fs';
import { lstat, mkdir, mkdtemp, readFile, rm, symlink, writeFile } from 'node:fs/promises';
import { createRequire } from 'node:module';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import test from 'node:test';
import {
  openLinkedSession,
  optionsOfLaunch,
  registerAppImageSessionLinkScheme,
  registerSessionLinkScheme,
} from './session-link-scheme.ts';

const require = createRequire(import.meta.url);
// The runner reads this process's stdout as its message stream; a line written into it can break a
// message it is reading and fail the whole file.
require('builder-util').log.stream = process.stderr;

const INSTALLED_EXE = 'C:\\Users\\me\\AppData\\Local\\Programs\\Mixdog\\Mixdog.exe';

/** Electron's Windows registration: HKCU\Software\Classes\<scheme> whose open command runs
 *  `"<path>" <args> "%1"`, %1 being the clicked link. */
function windowsApp(isPackaged) {
  const registry = new Map();
  return {
    registry,
    isPackaged,
    setAsDefaultProtocolClient(protocol, path, args = []) {
      registry.set(
        `HKCU\\Software\\Classes\\${protocol}\\shell\\open\\command`,
        [`"${path}"`, ...args, '"%1"'].join(' ')
      );
      return true;
    },
  };
}

/** The argv a Windows command line gives the launched app, %1 replaced by `link`. */
const launchArgv = (command, link) =>
  [...command.replace('%1', link).matchAll(/"([^"]*)"|(\S+)/g)].map((part) => part[1] ?? part[2]);

test('Windows: the installed app registers mixdog:// per user, and the launch it causes opens the linked session', () => {
  const app = windowsApp(true);
  registerSessionLinkScheme(app, { platform: 'win32', env: {}, execPath: INSTALLED_EXE });
  const command = app.registry.get('HKCU\\Software\\Classes\\mixdog\\shell\\open\\command');
  assert.ok(command, 'the per-user handler exists');
  const argv = launchArgv(command, 'mixdog://session/sess_1_2_3_abc');
  assert.equal(argv[0], INSTALLED_EXE);
  // Everything after `--` is an argument, never a Chromium switch.
  assert.ok(argv.indexOf('--') < argv.indexOf('mixdog://session/sess_1_2_3_abc'));
  const opened = [];
  assert.equal(openLinkedSession({ activate: (...args) => opened.push(args) }, argv), true);
  assert.deepEqual(opened, [['sess_1_2_3_abc', 'link']]);
});

test('text that arrives with a link is never one of the launch options', () => {
  const handed = [INSTALLED_EXE, '--', 'mixdog://session/sess_1', '--remote-debugging-port=9222', '--updated'];
  assert.deepEqual(optionsOfLaunch(handed), [INSTALLED_EXE]);
  // An invalid link changes nothing: what follows `--` is still not an option.
  assert.deepEqual(optionsOfLaunch([INSTALLED_EXE, '--', 'mixdog://nowhere', '--remote-debugging-port=9222']), [
    INSTALLED_EXE,
  ]);
  const own = [INSTALLED_EXE, '--updated', '--remote-debugging-port=9222'];
  assert.deepEqual(optionsOfLaunch(own), own);
});

test("Windows: a development run or an isolated profile leaves the installed app's registration alone", () => {
  const dev = windowsApp(false);
  registerSessionLinkScheme(dev, { platform: 'win32', env: {}, execPath: 'C:\\repo\\node_modules\\electron.exe' });
  assert.equal(dev.registry.size, 0);
  const isolated = windowsApp(true);
  registerSessionLinkScheme(isolated, {
    platform: 'win32',
    env: { MIXDOG_DESKTOP_USER_DATA: 'D:\\profiles\\try' },
    execPath: INSTALLED_EXE,
  });
  assert.equal(isolated.registry.size, 0);
});

const USER = 1000;

/** Starts of the app as one user, with the XDG folders in a temporary folder and xdg-mime stood
 *  in for (absent when `xdgMime` is false). The AppImage's file system is described, not real:
 *  `files` gives a path's owner and mode (this user's and 0o755 by default) or `missing`, and
 *  `links` maps a symlinked folder to its target. A start returns the per-user entry written,
 *  if any, and the handlers xdg-mime was asked to make the default. */
async function linuxStarts(t, { files = {}, links = {}, xdgMime = true } = {}) {
  const root = await mkdtemp(join(tmpdir(), 'session-link-appimage-'));
  t.after(() => rm(root, { recursive: true, force: true }));
  const dataHome = join(root, 'home', '.local', 'share');
  const configHome = join(root, 'home', '.config');
  const dataDir = join(root, 'usr', 'share');
  const entryPath = join(dataHome, 'applications', 'mixdog-desktop-appimage.desktop');
  const host = (defaults) => ({
    uid: USER,
    run: async (file, args) => {
      if (!xdgMime) throw Object.assign(new Error(`spawn ${file} ENOENT`), { code: 'ENOENT' });
      if (file === 'xdg-mime' && args[0] === 'default') defaults.push(args.slice(1));
    },
    realpath: async (path) => {
      if (files[path]?.missing) throw Object.assign(new Error(`ENOENT: ${path}`), { code: 'ENOENT' });
      const link = Object.keys(links).find((folder) => path.startsWith(`${folder}/`));
      return link ? links[link] + path.slice(link.length) : path;
    },
    stat: async (path) => {
      const { uid = USER, mode = 0o755 } = files[path] ?? {};
      const file = path.endsWith('.AppImage');
      return { uid, mode, isFile: () => file, isDirectory: () => !file };
    },
  });
  const start = async (env = {}, { platform = 'linux', isPackaged = true } = {}) => {
    const defaults = [];
    const registration = await registerAppImageSessionLinkScheme(
      { isPackaged },
      { platform, env: { XDG_DATA_HOME: dataHome, XDG_CONFIG_HOME: configHome, XDG_DATA_DIRS: dataDir, ...env } },
      host(defaults)
    );
    const entry = existsSync(entryPath) ? await readFile(entryPath, 'utf8') : null;
    return { registration, entry, defaults, written: existsSync(join(dataHome, 'applications')) };
  };
  const installDeb = async () => {
    await mkdir(join(dataDir, 'applications'), { recursive: true });
    await writeFile(join(dataDir, 'applications', 'mixdog-desktop.desktop'), '[Desktop Entry]\n');
  };
  return { start, installDeb, dataHome, configHome };
}

const entryKeys = (entry) =>
  Object.fromEntries(
    entry
      .split('\n')
      .filter((line) => line.includes('='))
      .map((line) => [line.slice(0, line.indexOf('=')), line.slice(line.indexOf('=') + 1)])
  );

/** A desktop entry string value as read: `\\` is one backslash. */
const entryValue = (value) => value.replace(/\\\\/g, '\\');

/** The argv a desktop launcher gives for `Exec` with the clicked link as `%u`. */
function argvFromExec(exec, link) {
  const argv = [];
  for (const [, quoted, bare] of entryValue(exec).matchAll(/"((?:[^"\\]|\\.)*)"|(\S+)/g)) {
    if (quoted !== undefined) argv.push(quoted.replace(/\\(.)/g, '$1').replace(/%%/g, '%'));
    else argv.push(bare === '%u' ? link : bare.replace(/%%/g, '%'));
  }
  return argv;
}

test('Linux AppImage: a start makes the running AppImage the handler, and a followed link opens its session', async (t) => {
  const appImage = '/home/me/Apps/Mixdog "1.5" $HOME \\ 100%.AppImage';
  const first = await (await linuxStarts(t)).start({ APPIMAGE: appImage });
  assert.equal(first.registration.outcome, 'registered');
  const keys = entryKeys(first.entry);
  assert.ok(keys.MimeType.split(';').includes('x-scheme-handler/mixdog'), first.entry);
  assert.deepEqual(first.defaults, [['mixdog-desktop-appimage.desktop', 'x-scheme-handler/mixdog']]);
  assert.equal(entryValue(keys.TryExec), appImage, 'the entry is ignored once that file is gone');
  const argv = argvFromExec(keys.Exec, 'mixdog://session/sess_7');
  assert.equal(argv[0], appImage);
  const opened = [];
  openLinkedSession({ activate: (...args) => opened.push(args) }, argv);
  assert.deepEqual(opened, [['sess_7', 'link']]);
  assert.deepEqual(optionsOfLaunch(argvFromExec(keys.Exec, '--inspect=9229')), [appImage], 'a link is never an option');
});

test('Linux: once the deb is installed, a start removes the AppImage handler and keeps every other one', async (t) => {
  const mimeApps = (handlers) =>
    [
      '[Default Applications]',
      'text/html=firefox.desktop',
      `x-scheme-handler/mixdog=${handlers}`,
      '',
      '[Added Associations]',
      'x-scheme-handler/mixdog=mixdog-desktop-appimage.desktop;other-handler.desktop;',
      '',
    ].join('\n');
  for (const [name, env] of [
    ['the AppImage run that sees the deb', { APPIMAGE: '/home/me/Mixdog.AppImage' }],
    ["the deb's own start", {}],
  ]) {
    const starts = await linuxStarts(t);
    assert.equal((await starts.start({ APPIMAGE: '/home/me/Mixdog.AppImage' })).registration.outcome, 'registered');
    // What xdg-mime default leaves in the user's lists, in the current place and the older one.
    const lists = [join(starts.configHome, 'mimeapps.list'), join(starts.dataHome, 'applications', 'mimeapps.list')];
    await mkdir(starts.configHome, { recursive: true });
    for (const list of lists) await writeFile(list, mimeApps('mixdog-desktop-appimage.desktop;'));
    await starts.installDeb();

    const after = await starts.start(env);
    assert.deepEqual(after.registration, { outcome: 'skipped', reason: 'deb-installed', removed: true }, name);
    assert.equal(after.entry, null, name);
    assert.deepEqual(after.defaults, [], name);
    for (const list of lists) {
      const text = await readFile(list, 'utf8');
      assert.ok(!text.includes('mixdog-desktop-appimage.desktop'), `${name}: ${text}`);
      assert.ok(text.includes('text/html=firefox.desktop'), `${name}: ${text}`);
      assert.ok(text.includes('x-scheme-handler/mixdog=other-handler.desktop;'), `${name}: ${text}`);
    }
  }

  const starts = await linuxStarts(t);
  await starts.installDeb();
  const foreign = join(starts.configHome, 'mimeapps.list');
  await mkdir(starts.configHome, { recursive: true });
  const before = '[Default Applications]\nx-scheme-handler/mixdog=someone-else.desktop;\n';
  await writeFile(foreign, before);
  const after = await starts.start({});
  assert.equal(after.registration.removed, false, 'a list naming only other handlers is left as it is');
  assert.equal(await readFile(foreign, 'utf8'), before);
});

test('Linux AppImage: a file or folder another user could write to is never registered', async (t) => {
  const appImage = '/home/me/Apps/Mixdog.AppImage';
  for (const [name, APPIMAGE, options] of [
    ['file in sticky /tmp', '/tmp/Mixdog.AppImage', { files: { '/tmp': { uid: 0, mode: 0o1777 } } }],
    ['file of another user', appImage, { files: { [appImage]: { uid: 1001 } } }],
    ['group-writable file', appImage, { files: { [appImage]: { mode: 0o775 } } }],
    ['group-writable folder', appImage, { files: { '/home/me/Apps': { mode: 0o775 } } }],
    ['folder of another user', appImage, { files: { '/home/me/Apps': { uid: 1001 } } }],
    [
      'symlinked folder whose target is shared',
      appImage,
      { links: { '/home/me/Apps': '/srv/shared' }, files: { '/srv/shared': { uid: 0, mode: 0o777 } } },
    ],
    ['file gone', appImage, { files: { [appImage]: { missing: true } } }],
  ]) {
    const first = await (await linuxStarts(t, options)).start({ APPIMAGE });
    assert.equal(first.registration.outcome, 'unavailable', name);
    assert.equal(first.registration.reason, 'unsafe-location', name);
    assert.equal(first.written, false, name);
    assert.deepEqual(first.defaults, [], name);
  }

  const linked = await (await linuxStarts(t, { links: { '/home/me/Apps': '/home/me/.apps' } })).start({
    APPIMAGE: appImage,
  });
  assert.equal(linked.registration.outcome, 'registered', 'a symlinked folder of this user is registered');
  assert.equal(argvFromExec(entryKeys(linked.entry).Exec, 'mixdog://session/s')[0], '/home/me/.apps/Mixdog.AppImage');
});

test('Linux AppImage: a place that became writable by others takes back the entry an earlier start wrote for it', async (t) => {
  const appImage = '/home/me/Apps/Mixdog.AppImage';
  const files = {};
  const starts = await linuxStarts(t, { files });
  assert.equal((await starts.start({ APPIMAGE: appImage })).registration.outcome, 'registered');
  const list = join(starts.configHome, 'mimeapps.list');
  await mkdir(starts.configHome, { recursive: true });
  await writeFile(
    list,
    '[Default Applications]\nx-scheme-handler/mixdog=mixdog-desktop-appimage.desktop;other-handler.desktop;\n'
  );
  files['/home/me/Apps'] = { mode: 0o775 };

  const after = await starts.start({ APPIMAGE: appImage });
  assert.equal(after.registration.reason, 'unsafe-location');
  assert.equal(after.registration.removed, true);
  assert.equal(after.entry, null, 'the link no longer runs the file another user could replace');
  assert.equal(
    await readFile(list, 'utf8'),
    '[Default Applications]\nx-scheme-handler/mixdog=other-handler.desktop;\n'
  );

  // The entry of another AppImage, still in a private place, is not this start's to take back.
  const other = await linuxStarts(t, { files: { '/tmp': { uid: 0, mode: 0o1777 } } });
  const kept = (await other.start({ APPIMAGE: '/home/me/Other/Mixdog.AppImage' })).entry;
  assert.ok(kept);
  const unsafe = await other.start({ APPIMAGE: '/tmp/Mixdog.AppImage' });
  assert.equal(unsafe.registration.reason, 'unsafe-location');
  assert.equal(unsafe.registration.removed, false);
  assert.equal(unsafe.entry, kept);
});

test('Linux AppImage: root-owned places count as safe, and every folder above must keep the path from other users', async (t) => {
  const root = { uid: 0 };
  for (const [name, APPIMAGE, files] of [
    [
      'AppImage an admin installed in /opt',
      '/opt/Mixdog/Mixdog.AppImage',
      { '/opt/Mixdog/Mixdog.AppImage': root, '/opt/Mixdog': root, '/opt': root, '/': root },
    ],
  ]) {
    const first = await (await linuxStarts(t, { files })).start({ APPIMAGE });
    assert.equal(first.registration.outcome, 'registered', name);
    assert.equal(argvFromExec(entryKeys(first.entry).Exec, 'mixdog://session/s')[0], APPIMAGE, name);
  }

  // Once /tmp/me is cleared, another user can create it again: the sticky bit only guards what exists.
  const inTmp = await (await linuxStarts(t, { files: { '/tmp': { uid: 0, mode: 0o1777 }, '/': root } })).start({
    APPIMAGE: '/tmp/me/Mixdog.AppImage',
  });
  assert.equal(inTmp.registration.reason, 'unsafe-location', 'own folder inside sticky /tmp');
  assert.equal(inTmp.written, false);

  const appImage = '/home/me/Apps/Mixdog.AppImage';
  for (const [name, files] of [
    ['root-owned file writable by group', { [appImage]: { uid: 0, mode: 0o775 } }],
    ['parent owned by another user', { '/home/me': { uid: 1001 } }],
    ['grandparent writable by others without the sticky bit', { '/home': { uid: 0, mode: 0o777 } }],
    ['root folder writable by group', { '/': { uid: 0, mode: 0o775 } }],
  ]) {
    const first = await (await linuxStarts(t, { files })).start({ APPIMAGE: appImage });
    assert.equal(first.registration.reason, 'unsafe-location', name);
    assert.equal(first.written, false, name);
    assert.deepEqual(first.defaults, [], name);
  }
});

test('Linux AppImage: a path with braces is quoted, so a shell never expands it', async (t) => {
  const appImage = '/home/me/Apps/Mixdog-{1,2}.AppImage';
  const first = await (await linuxStarts(t)).start({ APPIMAGE: appImage });
  const exec = entryKeys(first.entry).Exec;
  assert.ok(exec.startsWith('"'), exec);
  assert.equal(argvFromExec(exec, 'mixdog://session/s')[0], appImage);
});

test('Linux: a failed rewrite of mimeapps.list leaves it whole, and the next start finishes the removal', async (t) => {
  const starts = await linuxStarts(t);
  await starts.start({ APPIMAGE: '/home/me/Mixdog.AppImage' });
  const list = join(starts.configHome, 'mimeapps.list');
  const original =
    '[Default Applications]\ntext/html=firefox.desktop\nx-scheme-handler/mixdog=mixdog-desktop-appimage.desktop;\n';
  await mkdir(starts.configHome, { recursive: true });
  await writeFile(list, original);
  await starts.installDeb();
  // A folder where the new text would be written: that write fails as a full disk would.
  await mkdir(`${list}.mixdog-new`);

  const failed = await starts.start({});
  assert.equal(failed.registration.outcome, 'failed');
  assert.equal(await readFile(list, 'utf8'), original);

  await rm(`${list}.mixdog-new`, { recursive: true });
  const removed = await starts.start({});
  assert.deepEqual(removed.registration, { outcome: 'skipped', reason: 'deb-installed', removed: true });
  assert.equal(await readFile(list, 'utf8'), '[Default Applications]\ntext/html=firefox.desktop\n');
  assert.equal(existsSync(`${list}.mixdog-new`), false);
});

test('Linux: a mimeapps.list kept as a symlink stays a symlink when the AppImage handler is removed', {
  skip: process.platform === 'win32' && 'file symlinks need privileges on Windows',
}, async (t) => {
  const starts = await linuxStarts(t);
  const dotfiles = join(starts.configHome, '..', 'dotfiles');
  await mkdir(dotfiles, { recursive: true });
  await mkdir(starts.configHome, { recursive: true });
  const target = join(dotfiles, 'mimeapps.list');
  await writeFile(target, '[Default Applications]\nx-scheme-handler/mixdog=mixdog-desktop-appimage.desktop;\n');
  const list = join(starts.configHome, 'mimeapps.list');
  await symlink(target, list);
  await starts.installDeb();

  assert.equal((await starts.start({})).registration.removed, true);
  assert.equal((await lstat(list)).isSymbolicLink(), true);
  assert.equal(await readFile(target, 'utf8'), '[Default Applications]\n');
});

test('macOS open-url and launch arguments open only a well-formed session link', () => {
  const opened = [];
  const activation = { activate: (...args) => opened.push(args) };
  assert.equal(openLinkedSession(activation, 'MIXDOG://Session/sess_A-b_9'), true);
  const ignored = [
    'mixdog://pair?link=https%3A%2F%2Frelay.mixdog.test%2Fd%2Fabc%2F',
    'mixdog://sessions/sess_1',
    'mixdog://evil.example/session/sess_1',
    'mixdog://session/',
    'mixdog://session/sess_1/extra',
    'mixdog://session/sess_1/',
    'mixdog://session/sess_1?send=hi',
    'mixdog://session/sess_1#top',
    'mixdog://session/sess%5F1',
    'mixdog://session/../sess_1',
    'mixdog://user@session/sess_1',
    'mixdog://session:80/sess_1',
    'mixdog:session/sess_1',
    'https://session/sess_1',
    `mixdog://session/${'a'.repeat(257)}`,
    'mixdog://session/sess_1\u0000',
    'mixdog://session/sess_1\n--inspect',
    'mixdog://session/sess\u202e1',
    'mixdog://session/sess\u200f1',
    ' mixdog://session/sess_1',
  ];
  for (const link of ignored) assert.equal(openLinkedSession(activation, link), false, JSON.stringify(link));
  assert.equal(openLinkedSession(activation, ['Mixdog.exe', '--', ...ignored]), false);
  assert.equal(openLinkedSession(activation, `mixdog://session/${'a'.repeat(256)}`), true);
  assert.deepEqual(opened, [
    ['sess_A-b_9', 'link'],
    ['a'.repeat(256), 'link'],
  ]);
});
