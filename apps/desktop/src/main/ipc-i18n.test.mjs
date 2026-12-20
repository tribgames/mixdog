import test from 'node:test';
import assert from 'node:assert/strict';
import { registerDesktopIpc } from './ipc';
import { DESKTOP_IPC } from '../shared/contract';
import { translateNativeUi } from './native-ui';
import { SUPPORTED_UI_LANGUAGES } from '../shared/ui-language';

test('file dialogs use the selected UI language without translating filesystem contracts', async (context) => {
  const handlers = new Map();
  const mainFrame = {};
  const webContents = { mainFrame, isDestroyed: () => false, send() {}, on() {}, removeListener() {} };
  const dialogs = [];
  let language = 'en';
  const remove = registerDesktopIpc(
    { webContents, isDestroyed: () => false, on() {}, removeListener() {} },
    {
      subscribe: () => () => {},
      subscribeSessionStates: () => () => {},
    },
    {
      app: { quit() {} },
      translateUi: (key) => translateNativeUi(language, key),
      ipcMain: {
        handle: (key, handler) => handlers.set(key, handler),
        removeHandler: (key) => handlers.delete(key),
        on() {},
        removeListener() {},
      },
      dialog: {
        showOpenDialog: async (_window, options) => {
          dialogs.push(options);
          return { canceled: true, filePaths: [] };
        },
        showSaveDialog: async (_window, options) => {
          dialogs.push(options);
          return { canceled: true };
        },
      },
      shell: { openPath: async () => '', openExternal: async () => {} },
    }
  );
  context.after(remove);
  const event = { sender: webContents, senderFrame: mainFrame };
  const cases = [
    [DESKTOP_IPC.chooseProject, 'Choose a Mixdog project folder', []],
    [DESKTOP_IPC.chooseFile, 'Open file', []],
    [DESKTOP_IPC.chooseFiles, 'Open files', []],
  ];
  for (const entry of SUPPORTED_UI_LANGUAGES) {
    language = entry.value;
    for (const [channel, title, args] of cases) {
      await handlers.get(channel)(event, ...args);
      const options = dialogs.at(-1);
      assert.equal(options.title, translateNativeUi(language, title), `${language}: ${title}`);
      if (language !== 'en') assert.notEqual(options.title, title, language);
    }
  }
});

test('refreshNativeUiLanguage reports whether the resolved UI language changed', async (t) => {
  t.mock.module('electron', {
    namedExports: { app: { getLocale: () => 'en-US' } },
  });
  const { nativeUiLanguage, refreshNativeUiLanguage } = await import('./native-i18n.ts');
  assert.equal(nativeUiLanguage(), 'en');
  let selected = { preference: null, locales: ['en-US'] };
  const window = {
    isDestroyed: () => false,
    webContents: { executeJavaScript: async () => selected },
  };
  assert.equal(await refreshNativeUiLanguage(window), false, 'initial system-matching locale causes no redundant relabel');
  assert.equal(nativeUiLanguage(), 'en');

  selected = { preference: 'ko', locales: ['en-US'] };
  assert.equal(await refreshNativeUiLanguage(window), true, 'explicit stored language reports a change');
  assert.equal(nativeUiLanguage(), 'ko');

  assert.equal(await refreshNativeUiLanguage(window), false, 'reloading with the same language does not report a change');
});
