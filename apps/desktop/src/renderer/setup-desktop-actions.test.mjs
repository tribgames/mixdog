import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import { executeSetupDesktopAction } from './setup-desktop-actions.ts';
import { DESKTOP_SETUP_SETTING_ACTIONS } from '../shared/setup-settings-coverage.ts';
import { desktopSettingsFromConfig } from '../main/settings-store.ts';
import { DESKTOP_READ_CAPABILITIES } from '../shared/contract.ts';

function fixture() {
  let settings = desktopSettingsFromConfig({});
  let projects = [{ path: '/project', name: 'project', alias: null }];
  const voice = { installed: false, enabled: false };
  let clients = [
    { id: 'phone', name: 'Phone', platform: 'mobile', browser: 'Browser', createdAt: 1, lastSeenAt: 2, online: true },
  ];
  let railPins = { pins: ['sessions', 'agents'], revision: 1 };
  const writes = [];
  const api = {
    readActivityRailPins: async () => railPins,
    updateActivityRailPins: async (pins) => {
      railPins = { pins, revision: railPins.revision + 1 };
      return railPins;
    },
    readSettings: async () => ({ ...settings }),
    updateSetting: async (key, value) => {
      writes.push([key, value]);
      settings = { ...settings, [key]: value };
      return settings;
    },
    listProjects: async () => projects.map((project) => ({ ...project })),
    addProject: async (path) => {
      projects.push({ path, name: path, alias: null });
    },
    renameProject: async (path, alias) => {
      projects = projects.map((project) => (project.path === path ? { ...project, alias } : project));
    },
    removeProject: async (path) => {
      projects = projects.filter((project) => project.path !== path);
    },
    getRemoteAccessInfo: async () => ({
      relayBrowserUrl: 'credential-canary',
      relayBrowserQrSvg: 'secret-qr',
      clients,
    }),
    revokeRemoteAccessClient: async (id) => {
      clients = clients.filter((client) => client.id !== id);
      return api.getRemoteAccessInfo();
    },
    invokeCapability: async ({ capability, args }) => {
      assert.equal(capability, 'getVoiceStatus', `unexpected capability ${capability}(${JSON.stringify(args)})`);
      return { value: voice };
    },
  };
  const preferences = {
    read: async () => ({ theme: 'dark' }),
    write: async (next) => ({ ...next, saved: true, requiresReload: true, appliesTo: 'next window reload' }),
  };
  return { api, writes, run: (args) => executeSetupDesktopAction(args, api, preferences, 'session') };
}

test('every persisted Desktop setting is classified', () => {
  assert.deepEqual(
    Object.keys(DESKTOP_SETUP_SETTING_ACTIONS).sort(),
    Object.keys(desktopSettingsFromConfig({})).sort()
  );
  assert.ok(DESKTOP_READ_CAPABILITIES.includes('isSetupRequestActive'));
});

test('autoCleanupFinished: set_desktop_settings writes only it and answers the previous and saved values', async () => {
  const { run, writes } = fixture();
  const result = await run({ action: 'set_desktop_settings', desktop: { autoCleanupFinished: false } });
  assert.deepEqual(writes, [['autoCleanupFinished', false]]);
  assert.deepEqual(result.previous, { autoCleanupFinished: true });
  assert.equal(result.settings.autoCleanupFinished, false);
  assert.equal(result.scope, 'desktop-host');
  assert.equal((await run({ action: 'status', domain: 'desktop' })).settings.autoCleanupFinished, false);
  await assert.rejects(
    run({ action: 'set_desktop_settings', desktop: { autoCleanupFinished: 'off' } }),
    /Unsupported Desktop setting/
  );
  assert.equal(writes.length, 1);
});

test('activity rail pins: setup replaces the ordered list and refuses an unknown pin id', async () => {
  const { run } = fixture();
  const result = await run({ action: 'set_activity_rail_pins', activityRailPins: ['search', 'sessions'] });
  assert.deepEqual(result.activityRailPins, ['search', 'sessions']);
  assert.equal(result.scope, 'desktop-host');
  const status = await run({ action: 'status', domain: 'desktop' });
  assert.deepEqual(status.activityRailPins, ['search', 'sessions']);
  await assert.rejects(run({ action: 'set_activity_rail_pins', activityRailPins: ['nope'] }), /known activity rail/);
});

test('Desktop changes use existing setters and preserve false and unrelated values', async () => {
  const { run, api, writes } = fixture();
  const before = await api.readSettings();
  const result = await run({
    action: 'set_desktop_settings',
    desktop: { keepAwake: false, computerObserveOnly: true },
  });
  assert.equal(result.saved, true);
  assert.equal(result.scope, 'desktop-host');
  assert.deepEqual(writes, [
    ['keepAwake', false],
    ['computerObserveOnly', true],
  ]);
  assert.deepEqual(result.settings, { ...before, keepAwake: false, computerObserveOnly: true });
  await assert.rejects(
    run({ action: 'set_desktop_settings', desktop: { keepAwake: true, notASetting: false } }),
    /Unsupported/
  );
  assert.equal(writes.length, 2);
});

test('Git and Office installs bring in their system dependency before activating the feature', async () => {
  const { api, run } = fixture();
  const calls = [];
  api.installGitCli = async () => {
    calls.push('installGitCli');
    return { installed: true, version: '2.51.0' };
  };
  api.installLibreOffice = async () => {
    calls.push('installLibreOffice');
    return { installed: true, version: '26.8.0.3' };
  };
  const invokeCapability = api.invokeCapability;
  api.invokeCapability = async (request) => {
    if (request.capability !== 'setBuiltinToolEnabled' && request.capability !== 'installBuiltinFeature') {
      return invokeCapability(request);
    }
    calls.push([request.capability, ...request.args]);
    return { value: { [request.args[0]]: { installed: true, enabled: true } } };
  };

  const git = await run({ action: 'install_builtin', name: 'git' });
  assert.deepEqual(git.git, { installed: true, enabled: true });
  assert.equal(git.dependency.version, '2.51.0');
  const office = await run({ action: 'install_builtin', name: 'office' });
  assert.deepEqual(office.office, { installed: true, enabled: true });
  assert.deepEqual(calls, [
    'installGitCli',
    ['setBuiltinToolEnabled', 'git', true],
    'installLibreOffice',
    ['installBuiltinFeature', 'office'],
  ]);

  api.installLibreOffice = async () => ({ installed: false });
  await assert.rejects(run({ action: 'install_builtin', name: 'office' }), /LibreOffice installation did not complete/);
  assert.equal(calls.length, 4, 'a missing dependency never activates the feature');
});

test('appearance reports host scope and reload requirement without restarting the app', async () => {
  const result = await fixture().run({ action: 'set_appearance', appearance: { displayLanguage: 'ko' } });
  assert.equal(result.saved, true);
  assert.equal(result.scope, 'desktop-host');
  assert.equal(result.requiresReload, true);
  assert.equal(result.displayLanguage, 'ko');
});

test('Project registration, alias and removal do not expose a file-deletion operation', async () => {
  const { run } = fixture();
  const saved = await run({ action: 'save_project', project: { path: '/new', alias: 'New project' } });
  assert.equal(saved.projects.find((project) => project.path === '/new').alias, 'New project');
  await assert.rejects(run({ action: 'remove_project', projectPath: null }), /exact registered/);
  const removed = await run({ action: 'remove_project', projectPath: '/new' });
  assert.equal(
    removed.projects.some((project) => project.path === '/new'),
    false
  );
  assert.match(removed.recovery, /files remain/);
});

test('Connection reads and revocation never return pairing URLs or QR credentials', async () => {
  const { run } = fixture();
  const status = await run({ action: 'status', domain: 'connection' });
  assert.equal(status.clients[0].id, 'phone');
  assert.doesNotMatch(JSON.stringify(status), /credential-canary|secret-qr/);
  const result = await run({ action: 'revoke_linked_device', name: 'phone' });
  assert.deepEqual(result.clients, []);
  assert.doesNotMatch(JSON.stringify(result), /credential-canary|secret-qr/);
  await assert.rejects(run({ action: 'revoke_linked_device', name: 'missing' }), /not found/);
});

test('cancellation between settings stops all remaining mutations and reports the partial save', async () => {
  const { api, writes } = fixture();
  let admitted = 0;
  const assertActive = async () => {
    if (++admitted > 1) throw new Error('cancelled');
  };
  await assert.rejects(
    executeSetupDesktopAction(
      { action: 'set_desktop_settings', desktop: { keepAwake: false, computerObserveOnly: true } },
      api,
      {},
      'session',
      assertActive
    ),
    /Already saved: keepAwake.*cancelled/
  );
  assert.deepEqual(writes, [['keepAwake', false]]);
  assert.equal((await api.readSettings()).computerObserveOnly, false);
});

function stubWindow() {
  const store = new Map();
  const target = new EventTarget();
  globalThis.window = {
    localStorage: { getItem: (k) => store.get(k) ?? null, setItem: (k, v) => store.set(k, String(v)) },
    addEventListener: (...a) => target.addEventListener(...a),
    removeEventListener: (...a) => target.removeEventListener(...a),
    dispatchEvent: (e) => target.dispatchEvent(e),
    Event,
    CustomEvent,
  };
}

test('notificationVolume: written via setNotificationVolume, read back in status, invalid rejected', async () => {
  const { api, run } = fixture();
  const calls = [];
  let volume = 100;
  api.readSettings = async () => ({ notificationVolume: volume });
  api.setNotificationVolume = async (v) => {
    calls.push(v);
    volume = v;
    return { notificationVolume: v };
  };
  const original = Object.getOwnPropertyDescriptor(globalThis, 'navigator');
  Object.defineProperty(globalThis, 'navigator', { value: { userAgent: 'Windows' }, configurable: true });
  try {
    const result = await run({ action: 'set_desktop_settings', desktop: { notificationVolume: 250 } });
    assert.equal(result.scope, 'desktop-host');
    assert.deepEqual(calls, [250]);
    assert.equal((await run({ action: 'status', domain: 'desktop' })).notificationVolume, 250);
    for (const bad of [-1, 401, 1.5, '50', true]) {
      await assert.rejects(run({ action: 'set_desktop_settings', desktop: { notificationVolume: bad } }), /0 to 400/);
    }
    assert.deepEqual(calls, [250]);
    Object.defineProperty(globalThis, 'navigator', { value: { userAgent: 'Mac' }, configurable: true });
    await assert.rejects(
      run({ action: 'set_desktop_settings', desktop: { notificationVolume: 10 } }),
      /only available on Windows/
    );
  } finally {
    if (original) Object.defineProperty(globalThis, 'navigator', original);
  }
});

test('session retention days: written via setSessionRetention, only the offered choices accepted', async () => {
  const { api, run } = fixture();
  const calls = [];
  api.setSessionRetention = async (key, days) => {
    calls.push([key, days]);
    return { [key]: days };
  };
  await run({ action: 'set_desktop_settings', desktop: { sessionAutoArchiveDays: 14, sessionAutoDeleteDays: 90 } });
  await run({ action: 'set_desktop_settings', desktop: { sessionAutoDeleteDays: 0 } });
  assert.deepEqual(calls, [
    ['sessionAutoArchiveDays', 14],
    ['sessionAutoDeleteDays', 90],
    ['sessionAutoDeleteDays', 0],
  ]);
  // 14 is an archive choice but not a delete choice; strings are never days.
  for (const desktop of [
    { sessionAutoDeleteDays: 14 },
    { sessionAutoArchiveDays: '7' },
    { sessionAutoArchiveDays: 3 },
  ]) {
    await assert.rejects(run({ action: 'set_desktop_settings', desktop }), /must be one of/);
  }
  assert.equal(calls.length, 3);
});

test('appearance markdownDefaultView, replyStyle, linkPreview and toolActivityExpansion write, read back and reject bad values', async () => {
  stubWindow();
  const { desktopSetupPreferences } = await import('./use-setup-desktop-request.ts');
  let view = 'preview';
  let style = 'concise';
  const api = {
    readMarkdownDefaultView: async () => view,
    readReplyStyle: async () => style,
    writeReplyStyle: async (v) => (style = v),
    writeMarkdownDefaultView: async (v) => (view = v),
  };
  const prefs = desktopSetupPreferences(api);
  const result = await prefs.write({
    markdownDefaultView: 'source',
    linkPreview: false,
    toolActivityExpansion: 'all',
    replyStyle: 'answer',
  });
  assert.equal(result.saved, true);
  const status = await prefs.read();
  assert.equal(status.markdownDefaultView, 'source');
  assert.equal(status.linkPreview, false);
  assert.equal(status.toolActivityExpansion, 'all');
  assert.equal(status.replyStyle, 'answer');
  await assert.rejects(prefs.write({ replyStyle: 'brief' }), /concise, full or answer/);
  await assert.rejects(prefs.write({ markdownDefaultView: 'html' }), /preview, rich or source/);
  await assert.rejects(prefs.write({ linkPreview: 'yes' }), /true or false/);
  await assert.rejects(prefs.write({ toolActivityExpansion: 'some' }), /collapsed, commands or all/);
  const after = await prefs.read();
  assert.equal(after.markdownDefaultView, 'source');
  assert.equal(after.linkPreview, false);
  assert.equal(after.toolActivityExpansion, 'all');
});

test('appearance composerStyle and questionAnswerConfirm write, read back and reject bad values', async (t) => {
  const { installTestDom } = await import('./test-support/test-dom.mjs');
  installTestDom(t, { actEnvironment: false, expose: ['MutationObserver'] });
  const { desktopSetupPreferences } = await import('./use-setup-desktop-request.ts');
  const prefs = desktopSetupPreferences({});
  const start = await prefs.read();
  assert.deepEqual([start.composerStyle, start.questionAnswerConfirm], ['detail', false]);
  const result = await prefs.write({ composerStyle: 'simple', questionAnswerConfirm: true });
  assert.equal(result.saved, true);
  assert.equal(JSON.parse(window.localStorage.getItem('mixdog.desktop.composer-layout.v1')).preset, 'simple');
  assert.equal(window.localStorage.getItem('mixdog.desktop.question-confirm.v1'), 'on');
  const status = await prefs.read();
  assert.deepEqual([status.composerStyle, status.questionAnswerConfirm], ['simple', true]);
  await assert.rejects(prefs.write({ composerStyle: 'normal' }), /simple, basic, detail, two/);
  await assert.rejects(prefs.write({ questionAnswerConfirm: 'on' }), /true or false/);
  const after = await prefs.read();
  assert.deepEqual([after.composerStyle, after.questionAnswerConfirm], ['simple', true]);
  await prefs.write({ composerStyle: 'two', questionAnswerConfirm: false });
  assert.equal(window.localStorage.getItem('mixdog.desktop.question-confirm.v1'), 'off');
  assert.equal((await prefs.read()).composerStyle, 'two');
  const { getComposerLayout, moveItem, setComposerLayout } = await import('./composer-layout.ts');
  setComposerLayout(moveItem(getComposerLayout(), 'model', null));
  assert.equal((await prefs.read()).composerStyle, 'custom', 'arranged by hand');
});

async function appearancePreferences(t) {
  const { installTestDom } = await import('./test-support/test-dom.mjs');
  installTestDom(t, { actEnvironment: false, expose: ['MutationObserver'] });
  const { desktopSetupPreferences } = await import('./use-setup-desktop-request.ts');
  return desktopSetupPreferences({});
}

test('appearance rejects bad timeFormat, sidePanelPosition, chatTextSize, uiSize, codeSize and ligatures, changing nothing', async (t) => {
  const prefs = await appearancePreferences(t);
  await prefs.write({ chatTextSize: 'extra-large', uiSize: 17, codeSize: 20 });
  for (const [bad, message] of [
    [{ timeFormat: '36h' }, /system, 12h or 24h/],
    [{ sidePanelPosition: 'left' }, /right, bottom or auto/],
    [{ chatTextSize: 'huge' }, /chatTextSize/],
    [{ uiSize: 21.5 }, /uiSize/],
    [{ uiSize: 11.5 }, /uiSize/],
    [{ uiSize: 14.2 }, /uiSize/],
    [{ uiSize: '14' }, /uiSize/],
    [{ codeSize: 9 }, /codeSize/],
    [{ codeSize: 21 }, /codeSize/],
    [{ codeSize: 12.5 }, /codeSize/],
    [{ codeLigatures: 'off' }, /true or false/],
  ]) {
    await assert.rejects(prefs.write({ chatTextSize: 'small', ...bad }), message);
  }
  const after = await prefs.read();
  assert.equal(after.chatTextSize, 'extra-large', 'a rejected request changes nothing');
  assert.equal(after.uiSize, 17);
  assert.equal(after.codeSize, 20);
});

function petFixture({ created = true } = {}) {
  let config = {
    enabled: true,
    pinned: true,
    pinnedHere: false,
    onScreen: false,
    keepAbove: false,
    collapsed: false,
    autoAdvance: true,
    autoClose: true,
    scale: 100,
  };
  const calls = [];
  const exclusive = ['pinned', 'pinnedHere', 'onScreen'];
  const api = {
    getDesktopPetConfig: async () => ({ ...config }),
    setDesktopPetEnabled: async (enabled) => {
      calls.push(['enabled', enabled]);
      config = { ...config, enabled };
      return { ...config };
    },
    setDesktopPetOption: async (name, value) => {
      calls.push([name, value]);
      config = {
        ...config,
        ...(value && exclusive.includes(name) ? { pinned: false, pinnedHere: false, onScreen: false } : {}),
      };
      config[name] = value;
      return { ...config };
    },
    setDesktopPetScale: async (scale) => {
      calls.push(['scale', scale]);
      config = { ...config, scale };
      return { ...config };
    },
    invokeCapability: async ({ capability }) => {
      if (capability === 'getVoiceStatus') return { value: { installed: false, enabled: false } };
      assert.equal(capability, 'getLeadStatus');
      return { value: { created } };
    },
    readSettings: async () => ({}),
    readActivityRailPins: async () => null,
  };
  const run = (args) => executeSetupDesktopAction(args, api, {}, 'session');
  const status = async () => (await run({ action: 'status', domain: 'desktop' })).botOverlay;
  return { api, calls, run, status };
}

test('botOverlay failing after earlier writes reports them as saved with the state in effect', async () => {
  const { api, run, status } = petFixture();
  const setOption = api.setDesktopPetOption;
  api.setDesktopPetOption = async (name, value) => {
    if (name === 'collapsed') throw new Error('pet window gone');
    return setOption(name, value);
  };
  await assert.rejects(
    run({
      action: 'set_desktop_settings',
      desktop: { botOverlay: { enabled: false, keepAbove: true, collapsed: true, scale: 80 } },
    }),
    (error) => {
      assert.match(
        error.message,
        /Could not save botOverlay\. Already saved: botOverlay\.enabled, botOverlay\.keepAbove\./
      );
      assert.match(error.message, /pet window gone/);
      assert.match(
        error.message,
        /Current botOverlay: .*"enabled":false.*"keepAbove":true.*"collapsed":false.*"scale":100/
      );
      return true;
    }
  );
  const after = await status();
  assert.equal(after.enabled, false);
  assert.equal(after.keepAbove, true);
  assert.equal(after.scale, 100, 'later subfields are not attempted');
});

test('botOverlay rejects bad values without writing and refuses to enable without a representative bot', async () => {
  const { run, calls, status } = petFixture();
  for (const [botOverlay, message] of [
    [{ position: 'left' }, /position must be/],
    [{ scale: 105 }, /scale must be one of/],
    [{ scale: '100' }, /scale must be one of/],
    [{ keepAbove: 'yes' }, /keepAbove must be true or false/],
    [{ pinned: true }, /Unsupported botOverlay field/],
    [{}, /at least one field/],
  ]) {
    await assert.rejects(run({ action: 'set_desktop_settings', desktop: { botOverlay } }), message);
  }
  assert.deepEqual(calls, []);
  const missing = petFixture({ created: false });
  assert.equal((await missing.status()).representativeBot, false);
  await assert.rejects(
    missing.run({ action: 'set_desktop_settings', desktop: { botOverlay: { enabled: true, scale: 80 } } }),
    /representative bot/
  );
  assert.deepEqual(missing.calls, [], 'a refused enable changes nothing');
  await missing.run({ action: 'set_desktop_settings', desktop: { botOverlay: { enabled: false } } });
  assert.deepEqual(missing.calls, [['enabled', false]]);
  assert.equal((await status()).enabled, true);
});

test('appearance fonts write trimmed, read back and reject bad values', async (t) => {
  const prefs = await appearancePreferences(t);
  assert.equal((await prefs.read()).uiFont, '');
  const result = await prefs.write({ uiFont: ' "Inter" ', codeFont: 'Fira Code' });
  assert.equal(result.saved, true);
  assert.equal(result.uiFont, 'Inter');
  assert.equal(result.codeFont, 'Fira Code');
  await prefs.write({ uiFont: '' });
  const status = await prefs.read();
  assert.equal(status.uiFont, '');
  assert.equal(status.codeFont, 'Fira Code');
  await assert.rejects(prefs.write({ uiFont: 'Inter; color: red' }), /font family/);
  await assert.rejects(prefs.write({ codeFont: 'monospace' }), /font family/);
  assert.equal((await prefs.read()).codeFont, 'Fira Code');
});

test('appearance skin transparency: one value sets both sliders, a slider field overrides its own; bad values rejected', async (t) => {
  const prefs = await appearancePreferences(t);
  const start = await prefs.read();
  assert.equal(start.skinOuterTransparency, 50);
  assert.equal(start.skinMainTransparency, 50);
  const both = await prefs.write({ skinTransparency: 80 });
  assert.equal(both.skinOuterTransparency, 80);
  assert.equal(both.skinMainTransparency, 80);
  const split = await prefs.write({ skinTransparency: 30, skinMainTransparency: 70 });
  assert.equal(split.skinOuterTransparency, 30, 'skinTransparency sets both, a slider field overrides its own');
  assert.equal(split.skinMainTransparency, 70);
  const outerOnly = await prefs.write({ skinOuterTransparency: 5 });
  assert.equal(outerOnly.skinOuterTransparency, 5);
  assert.equal(outerOnly.skinMainTransparency, 70, 'the other slider stays');
  await prefs.write({ skinTransparency: 80 });
  await assert.rejects(prefs.write({ skinTransparency: 101 }), /0 to 100/);
  await assert.rejects(prefs.write({ skinTransparency: 12.5 }), /0 to 100/);
  await assert.rejects(prefs.write({ skinOuterTransparency: -1 }), /skinOuterTransparency.*0 to 100/);
  await assert.rejects(prefs.write({ skinMainTransparency: 100.5 }), /skinMainTransparency.*0 to 100/);
  const after = await prefs.read();
  assert.equal(after.skinOuterTransparency, 80);
  assert.equal(after.skinMainTransparency, 80);
});

test('appearance color themes: Built-in, the presets, then imports; selectable, and unknown ids are rejected', async (t) => {
  const prefs = await appearancePreferences(t);
  const { importUserTheme, listUserThemes } = await import('./appearance/user-theme.ts');
  const { THEME_SCHEMA_URL } = await import('./appearance/theme-file.ts');
  const presets = [
    'preset:tidewater',
    'preset:almanac',
    'preset:mossgrove',
    'preset:lupine',
    'preset:basalt',
    'preset:catppuccin',
    'preset:dracula',
    'preset:everforest',
    'preset:gruvbox',
    'preset:kanagawa',
    'preset:nord',
    'preset:one',
    'preset:rose-pine',
    'preset:solarized',
    'preset:tokyo-night',
  ];
  const fresh = await prefs.read();
  assert.equal(fresh.colorTheme, 'builtin');
  assert.deepEqual(
    fresh.colorThemes.map((entry) => entry.value),
    ['builtin', ...presets]
  );
  assert.deepEqual(fresh.colorThemes[1], { value: 'preset:tidewater', label: 'Tidewater', preset: true });
  const doc = readFileSync(
    new URL('../../../../src/defaults/skills/setup/references/actions.md', import.meta.url),
    'utf8'
  );
  assert.deepEqual(
    [...doc.matchAll(/`(preset:[a-z0-9-]+)`/g)].map((match) => match[1]),
    presets,
    'the setup skill lists every preset id, in menu order'
  );
  const imported = importUserTheme(
    JSON.stringify({ $schema: THEME_SCHEMA_URL, name: 'Harbor', roles: { background: '#0f1720', text: '#e6edf3' } })
  );
  assert.ok(imported.ok);
  const start = await prefs.read();
  assert.equal(start.colorTheme, imported.id);
  assert.deepEqual(
    start.colorThemes.map((entry) => entry.value),
    ['builtin', ...presets, imported.id]
  );
  assert.equal(start.colorThemes.at(-1).preset, false);
  assert.equal((await prefs.write({ colorTheme: 'builtin' })).colorTheme, 'builtin');
  const preset = await prefs.write({ colorTheme: 'preset:mossgrove' });
  assert.equal(preset.colorTheme, 'preset:mossgrove');
  assert.equal(preset.previous.colorTheme, 'builtin');
  assert.equal((await prefs.write({ colorTheme: 'preset:rose-pine' })).colorTheme, 'preset:rose-pine');
  assert.equal(listUserThemes().length, 1, 'a preset is not stored as an import');
  await prefs.write({ colorTheme: imported.id });
  assert.equal((await prefs.read()).colorTheme, imported.id);
  await assert.rejects(prefs.write({ colorTheme: 'theme-missing' }), /Unknown color theme/);
  await assert.rejects(prefs.write({ colorTheme: 'preset:missing' }), /Unknown color theme/);
  assert.equal((await prefs.read()).colorTheme, imported.id);
});
