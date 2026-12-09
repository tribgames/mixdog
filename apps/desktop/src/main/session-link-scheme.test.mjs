import assert from 'node:assert/strict';
import { createRequire } from 'node:module';
import { fileURLToPath } from 'node:url';
import test from 'node:test';
import {
  openLinkedSession,
  optionsOfLaunch,
  registerSessionLinkScheme,
  relaunchWithoutSessionLink,
} from './session-link-scheme.ts';

const require = createRequire(import.meta.url);
const desktopDir = fileURLToPath(new URL('../..', import.meta.url));
const builderConfig = () =>
  require('app-builder-lib/out/util/config/config.js').getConfig(desktopDir, 'electron-builder.yml');
const asArray = (value) => (value == null ? [] : Array.isArray(value) ? value : [value]);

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

/** The argv of the instance Electron's `app.relaunch()` starts once this one exits: the given
 *  args after the executable, or this launch's own arguments when none are given. */
function restartedArgv(argv) {
  let next = null;
  relaunchWithoutSessionLink(
    {
      relaunch(options) {
        next = options?.args ? [argv[0], ...options.args] : [...argv];
      },
    },
    argv
  );
  return next;
}

test('a restarted instance does not open the link that launched the one before it', () => {
  const command = (() => {
    const app = windowsApp(true);
    registerSessionLinkScheme(app, { platform: 'win32', env: {}, execPath: INSTALLED_EXE });
    return app.registry.get('HKCU\\Software\\Classes\\mixdog\\shell\\open\\command');
  })();
  for (const [launched, kept] of [
    [launchArgv(command, 'mixdog://session/sess_1'), [INSTALLED_EXE]],
    // Text that broke out of the link's quotes is inert after `--`; a restart must not free it.
    [[INSTALLED_EXE, '--', 'mixdog://session/sess_1', '--remote-debugging-port=9222', ''], [INSTALLED_EXE]],
    [
      ['/opt/Mixdog/mixdog-desktop', '--remote-debugging-port=9222', 'mixdog://session/sess_1'],
      ['/opt/Mixdog/mixdog-desktop', '--remote-debugging-port=9222'],
    ],
  ]) {
    const opened = [];
    const activation = { activate: (...args) => opened.push(args) };
    openLinkedSession(activation, launched);
    assert.deepEqual(opened, [['sess_1', 'link']], 'the launch opens its link');
    const restarted = restartedArgv(launched);
    assert.equal(openLinkedSession(activation, restarted), false);
    assert.equal(openLinkedSession(activation, restartedArgv(restarted)), false, 'nor any restart after it');
    assert.deepEqual(opened, [['sess_1', 'link']]);
    assert.deepEqual(restarted, kept, 'its other arguments stay');
  }
  const plain = [INSTALLED_EXE, '--updated'];
  assert.deepEqual(restartedArgv(plain), plain, 'a launch without a link restarts as it was');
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

test('macOS and Linux register the scheme through the package itself, not at runtime', async () => {
  for (const platform of ['darwin', 'linux']) {
    const app = windowsApp(true);
    registerSessionLinkScheme(app, { platform, env: {}, execPath: '/opt/Mixdog/mixdog-desktop' });
    assert.equal(app.registry.size, 0, platform);
  }
  const config = await builderConfig();
  // The bundle's CFBundleURLTypes come from these entries (app-builder-lib electronMac).
  const macSchemes = asArray(config.protocols)
    .concat(asArray(config.mac?.protocols))
    .flatMap((protocol) => asArray(protocol.schemes));
  assert.ok(macSchemes.includes('mixdog'), 'the macOS bundle declares mixdog://');
  // The desktop entry the deb installs, generated as the build does. The AppImage installs
  // none: it gets no handler unless the AppImage is integrated.
  const { LinuxTargetHelper } = require('app-builder-lib/out/targets/LinuxTargetHelper.js');
  const entry = await new LinuxTargetHelper({
    appInfo: { productName: 'Mixdog', sanitizedProductName: 'Mixdog', description: 'Mixdog' },
    executableName: 'mixdog-desktop',
    info: { metadata: {} },
    platformSpecificBuildOptions: config.linux,
    config,
    fileAssociations: [],
  }).computeDesktopEntry(config.linux);
  const keys = Object.fromEntries(
    entry
      .split('\n')
      .filter((line) => line.includes('='))
      .map((line) => [line.slice(0, line.indexOf('=')), line.slice(line.indexOf('=') + 1)])
  );
  assert.ok(keys.MimeType.split(';').includes('x-scheme-handler/mixdog'), entry);
  // %U hands the clicked link to the app as an argument, where a launch reads it.
  const argv = keys.Exec.replace('%U', 'mixdog://session/sess_9').split(' ');
  const opened = [];
  openLinkedSession({ activate: (...args) => opened.push(args) }, argv);
  assert.deepEqual(opened, [['sess_9', 'link']]);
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
