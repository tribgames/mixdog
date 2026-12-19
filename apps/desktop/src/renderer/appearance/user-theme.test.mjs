import assert from 'node:assert/strict';
import test from 'node:test';
import { installTestDom } from '../test-support/test-dom.mjs';
import { contrastRatio, fitAccent, plateTones } from '../skin-color';
import { SKIN_MANIFEST } from '../skin-manifest';
import { THEME_SCHEMA_URL } from './theme-file';
import { THEME_PRESETS } from './theme-presets';

const PAIR_THEME = JSON.stringify({
  $schema: THEME_SCHEMA_URL,
  name: 'Harbor',
  defs: { night: '#0f1720', paper: '#f6f3ea', violet: '#8a63d2' },
  roles: {
    background: { dark: 'night', light: 'paper' },
    text: { dark: '#e6edf3', light: '#1d232b' },
    'accent-fill': 'violet',
  },
});
const LIGHT_ONLY = JSON.stringify({
  $schema: THEME_SCHEMA_URL,
  name: 'Paper only',
  appearance: 'light',
  roles: { background: '#fbf7ee', text: '#2a2620' },
});

async function themeDom(t) {
  const dom = installTestDom(t, { actEnvironment: false, expose: ['MutationObserver'] });
  const root = dom.document.documentElement;
  const theme = await import('./user-theme');
  const desktopTheme = await import('../desktop-theme');
  desktopTheme.applyDesktopThemePreference('dark');
  theme.applyStoredUserTheme();
  const sheet = () => dom.document.getElementById('mixdog-user-theme')?.textContent ?? '';
  const settle = () => new Promise((resolve) => setTimeout(resolve, 0));
  return { ...dom, root, theme, desktopTheme, sheet, settle };
}

test('importing a theme stores it on this device, turns it on and paints its sheet', async (t) => {
  const { root, theme, sheet, window } = await themeDom(t);
  assert.equal(sheet(), '', 'built-in theme: no sheet');
  let events = 0;
  theme.subscribeUserTheme(() => events++);
  const result = theme.importUserTheme(PAIR_THEME);
  assert.ok(result.ok);
  assert.equal(events, 1);
  assert.equal(root.dataset.mixdogUserTheme, result.id);
  assert.match(sheet(), /--mx-bg-deep: #0f1720;/);
  assert.match(sheet(), /--mx-text: #e6edf3;/);
  assert.equal(JSON.parse(window.localStorage.getItem('mixdog.desktop.user-themes.v1'))[0].name, 'Harbor');
  // Re-importing the same name replaces it instead of piling up copies.
  assert.equal(theme.importUserTheme(PAIR_THEME).id, result.id);
  assert.equal(theme.listUserThemes().length, 1);
});

test('a {dark, light} theme follows the app setting and repaints when it flips', async (t) => {
  const { theme, desktopTheme, sheet, settle } = await themeDom(t);
  theme.importUserTheme(PAIR_THEME);
  assert.match(sheet(), /--mx-bg-deep: #0f1720;/);
  desktopTheme.setDesktopThemePreference('white');
  await settle();
  assert.match(sheet(), /--mx-bg-deep: #f6f3ea;/);
  assert.match(sheet(), /--mx-text: #1d232b;/);
  desktopTheme.setDesktopThemePreference('dark');
  await settle();
  assert.match(sheet(), /--mx-bg-deep: #0f1720;/);
});

test('a single-appearance theme switches the app to its appearance while on, and back when off', async (t) => {
  const { root, theme, sheet } = await themeDom(t);
  const dark = root.dataset.mixdogTheme;
  assert.notEqual(dark, 'light');
  const result = theme.importUserTheme(LIGHT_ONLY);
  assert.equal(root.dataset.mixdogTheme, 'light');
  assert.equal(theme.activeUserThemeAppearance(), 'light');
  assert.match(sheet(), /--mx-bg-deep: #fbf7ee;/);
  theme.setActiveUserTheme(null);
  assert.equal(root.dataset.mixdogTheme, dark);
  assert.equal(root.dataset.mixdogUserTheme, undefined);
  assert.equal(sheet(), '');
  theme.setActiveUserTheme(result.id);
  assert.equal(root.dataset.mixdogTheme, 'light');
  theme.removeUserTheme(result.id);
  assert.equal(root.dataset.mixdogTheme, dark);
  assert.deepEqual(theme.listUserThemes(), []);
});

test('an invalid file changes nothing; a stored theme that no longer reads shows the built-in theme and the error', async (t) => {
  const { root, theme, sheet, window } = await themeDom(t);
  const bad = theme.importUserTheme('{"name": "Broken", "roles": {"text": "#12"}}');
  assert.deepEqual(bad, { ok: false, error: { code: 'color', detail: 'roles.text' } });
  assert.deepEqual(theme.listUserThemes(), []);
  assert.equal(sheet(), '');
  // A stored theme corrupted outside the app (or by an older build).
  window.localStorage.setItem(
    'mixdog.desktop.user-themes.v1',
    JSON.stringify([{ id: 'old', name: 'Old', source: '{"name":"Old","defs":{"a":"b","b":"a"}}' }])
  );
  window.localStorage.setItem('mixdog.desktop.user-theme.v1', 'old');
  theme.applyStoredUserTheme();
  assert.equal(sheet(), '', 'built-in theme');
  assert.equal(root.dataset.mixdogUserTheme, undefined);
  assert.deepEqual(theme.userThemeReport().error, { code: 'cycle', detail: 'a → b → a' });
});

test('adjustments and warnings are reported for the active theme', async (t) => {
  const { theme } = await themeDom(t);
  const result = theme.importUserTheme(
    JSON.stringify({ name: 'Low contrast', extra: 1, roles: { background: '#222222', text: '#3a3a3a' } })
  );
  assert.ok(result.ok);
  assert.deepEqual(result.warnings, [{ code: 'unknown-keys', detail: 'extra' }]);
  assert.ok(result.adjustments.some((entry) => entry.role === 'text'));
  const report = theme.userThemeReport();
  assert.equal(report.name, 'Low contrast');
  assert.ok(contrastRatio(report.adjustments.find((entry) => entry.role === 'text').to, '#222222') >= 4.5);
});

test('export writes the active theme as imported, else the built-in starter', async (t) => {
  const { theme } = await themeDom(t);
  const starter = theme.exportThemeFile();
  assert.equal(starter.name, 'mixdog.mixdog-theme.json');
  assert.equal(JSON.parse(starter.text).$schema, THEME_SCHEMA_URL);
  theme.importUserTheme(PAIR_THEME);
  assert.deepEqual(theme.exportThemeFile(), { name: 'harbor.mixdog-theme.json', text: PAIR_THEME });
});

test('reply-bold round-trips export → import and paints only while no skin is on', async (t) => {
  const { theme, sheet } = await themeDom(t);
  assert.deepEqual(JSON.parse(theme.exportThemeFile().text).roles['reply-bold'], {
    dark: '#e9e9e9',
    light: '#222222',
  });
  const source = JSON.stringify({
    $schema: THEME_SCHEMA_URL,
    name: 'Bold',
    roles: { 'reply-bold': { dark: '#ff9e3d', light: '#a34700' } },
  });
  theme.importUserTheme(source);
  const exported = theme.exportThemeFile();
  theme.removeUserTheme(theme.getActiveUserThemeId());
  assert.equal(sheet(), '');
  const again = theme.importUserTheme(exported.text);
  assert.ok(again.ok);
  // Only the guard's fits a theme that sets anything takes: the accent mention on the sent bubbles' wash, and the
  // danger ink with its wash on the destructive button's hover and press plates.
  assert.deepEqual(
    again.adjustments.map((entry) => entry.role),
    ['skill-mention', 'danger', 'danger-bg']
  );
  assert.match(sheet(), /:not\(\[data-mixdog-skin\]\) \{[^}]*--mx-reply-bold: #ff9e3d;/);
  assert.equal(sheet().match(/--mx-reply-bold/g).length, 1);
});

test('a preset applies at once, follows light/dark, exports, is never stored and cannot be removed', async (t) => {
  const { root, theme, desktopTheme, sheet, settle, window } = await themeDom(t);
  const almanac = THEME_PRESETS.find((entry) => entry.id === 'preset:almanac');
  let events = 0;
  theme.subscribeUserTheme(() => events++);
  theme.setActiveUserTheme(almanac.id);
  assert.equal(events, 1);
  assert.equal(theme.getActiveUserThemeId(), almanac.id);
  assert.equal(window.localStorage.getItem('mixdog.desktop.user-theme.v1'), almanac.id);
  assert.equal(window.localStorage.getItem('mixdog.desktop.user-themes.v1'), null, 'nothing stored in the import list');
  assert.equal(root.dataset.mixdogUserTheme, almanac.id);
  assert.match(sheet(), /--mx-bg-deep: #1a1612;/);
  assert.match(sheet(), /--mx-reply-bold: #f3c98b;/);
  const report = theme.userThemeReport();
  assert.deepEqual(
    { ...report, adjustments: report.adjustments.map((entry) => `${entry.role} ${entry.from} → ${entry.to}`) },
    {
      name: 'Almanac',
      warnings: [],
      adjustments: ['skill-mention #e3a25a → #e9b67d', 'danger #f08a76 → #f1927f', 'danger-bg #3c2922 → #34241e'],
      error: null,
    }
  );
  assert.equal(theme.userThemeAccent('dark'), '#9a5622');
  assert.deepEqual(theme.exportThemeFile(), { name: 'almanac.mixdog-theme.json', text: almanac.source });
  desktopTheme.setDesktopThemePreference('white');
  await settle();
  assert.match(sheet(), /--mx-bg-deep: #f6f0e4;/);
  theme.removeUserTheme(almanac.id);
  assert.equal(theme.getActiveUserThemeId(), almanac.id, 'Remove leaves a preset alone');
  assert.deepEqual(
    theme.listColorThemes().map((entry) => entry.id),
    THEME_PRESETS.map((entry) => entry.id)
  );
  theme.setActiveUserTheme(null);
  assert.equal(root.dataset.mixdogUserTheme, undefined);
  assert.equal(sheet(), '');
});

test('the active theme resolves once per source and appearance, shared by the getters, the skin preview and the report', async (t) => {
  const { theme } = await themeDom(t);
  const skin = await import('../desktop-skin');
  theme.setActiveUserTheme('preset:almanac');
  const dark = theme.resolvedUserTheme('dark');
  assert.ok(dark);
  // A transparency drag: each step renders the preview, whose getter and vars read the theme again.
  for (const amount of [10, 40, 70]) {
    theme.userThemeBubble('dark');
    skin.skinVars(
      'glass-flow',
      { outerTransparency: amount, mainTransparency: amount, plate: 'tint', accent: null },
      'dark'
    );
    skin.skinVars('none', { outerTransparency: amount, mainTransparency: amount, plate: 'tint', accent: null }, 'dark');
  }
  assert.equal(theme.resolvedUserTheme('dark'), dark, 'no new resolution while the source and appearance hold');
  assert.equal(theme.userThemeReport('dark').adjustments, dark.adjustments);
  const light = theme.resolvedUserTheme('light');
  assert.notEqual(light, dark);
  assert.equal(theme.resolvedUserTheme('light'), light);
  const result = theme.importUserTheme(PAIR_THEME);
  assert.equal(theme.resolvedUserTheme('dark').adjustments, result.adjustments, 'the import resolves it once too');
  assert.notEqual(theme.resolvedUserTheme('dark'), dark);
});

test('the 24-import limit counts imports only; presets stay listed and selectable', async (t) => {
  const { theme } = await themeDom(t);
  for (let index = 0; index < 25; index += 1) {
    const result = theme.importUserTheme(JSON.stringify({ name: `Import ${index}`, roles: { text: '#e6edf3' } }));
    assert.ok(result.ok);
  }
  const imports = theme.listUserThemes();
  assert.equal(imports.length, 24);
  assert.equal(imports.at(-1).name, 'Import 1', 'the oldest import dropped, no preset counted');
  const catalog = theme.listColorThemes();
  assert.equal(catalog.length, THEME_PRESETS.length + 24);
  assert.deepEqual(
    catalog.slice(0, THEME_PRESETS.length).map((entry) => entry.id),
    THEME_PRESETS.map((entry) => entry.id)
  );
  theme.setActiveUserTheme('preset:basalt');
  assert.equal(theme.getActiveUserThemeId(), 'preset:basalt');
});

test('an import named like a preset is its own entry; neither shadows the other', async (t) => {
  const { theme, sheet } = await themeDom(t);
  const twin = theme.importUserTheme(
    JSON.stringify({ name: 'Tidewater', roles: { background: '#202020', text: '#f0f0f0' } })
  );
  assert.ok(twin.ok);
  assert.notEqual(twin.id, 'preset:tidewater');
  assert.match(sheet(), /--mx-bg-deep: #202020;/);
  assert.deepEqual(
    theme
      .listColorThemes()
      .filter((entry) => entry.name === 'Tidewater')
      .map((entry) => [entry.id, entry.preset]),
    [
      ['preset:tidewater', true],
      [twin.id, false],
    ]
  );
  theme.setActiveUserTheme('preset:tidewater');
  assert.match(sheet(), /--mx-bg-deep: #0e1520;/);
  // Importing the preset's own exported file again keeps a separate import too.
  const again = theme.importUserTheme(theme.exportThemeFile().text);
  assert.equal(again.id, twin.id, 'same-name imports still replace each other');
  assert.equal(theme.listUserThemes().length, 1);
  assert.match(sheet(), /--mx-bg-deep: #0e1520;/);
  theme.removeUserTheme(twin.id);
  theme.setActiveUserTheme('preset:tidewater');
  assert.equal(theme.getActiveUserThemeId(), 'preset:tidewater');
});

test('skin interplay: the theme accent is the skin default, the override wins, the guard runs last', async (t) => {
  const { root, theme, sheet } = await themeDom(t);
  const skin = await import('../desktop-skin');
  skin.applyStoredSkin();
  const glass = SKIN_MANIFEST.find((entry) => entry.id === 'glass-flow');
  skin.setSkin('glass-flow');
  const tint = plateTones('light', 'dark', glass.cast).tint;
  const accent = () => root.style.getPropertyValue('--mx-skin-accent');
  assert.equal(accent(), fitAccent(glass.accent, tint), 'no theme: the picture accent');
  theme.importUserTheme(PAIR_THEME);
  assert.equal(accent(), fitAccent('#8a63d2', tint), 'theme accent through the guard');
  assert.ok(contrastRatio(accent(), tint) >= 3);
  skin.setSkinAccent('#e9799a');
  assert.equal(accent(), fitAccent('#e9799a', tint), 'the skin override wins');
  skin.setSkinAccent(null);
  theme.setActiveUserTheme(null);
  assert.equal(accent(), fitAccent(glass.accent, tint), 'theme off: back to the picture');
  // The skin keeps its picture and plates; the theme yields the tokens a skin owns.
  theme.importUserTheme(PAIR_THEME);
  assert.equal(root.dataset.mixdogSkin, 'glass-flow');
  assert.ok(root.style.getPropertyValue('--mx-skin-image').startsWith('url('));
  assert.match(sheet(), /:not\(\[data-mixdog-skin\]\) \{[^}]*--mx-accent-bg: #8a63d2;/);
  assert.match(sheet(), /:not\(\[data-mixdog-skin\]\) \{[^}]*--mx-text: #e6edf3;/);
  // None (no skin): the Settings preview shows the theme's accent fill.
  const none = skin.skinVars(
    'none',
    { outerTransparency: 50, mainTransparency: 50, plate: 'tint', accent: null },
    'dark'
  );
  assert.equal(none['--mx-skin-accent'], fitAccent('#8a63d2', plateTones('dark', 'dark', { hue: 0, sat: 0 }).tint));
  skin.resetSkin();
});
