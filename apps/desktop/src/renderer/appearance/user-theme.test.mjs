import assert from 'node:assert/strict';
import test from 'node:test';
import { installTestDom } from '../test-support/test-dom.mjs';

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
