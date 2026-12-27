import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import { installTestDom } from './test-support/test-dom.mjs';

const BOOT = readFileSync(new URL('./public/boot.js', import.meta.url), 'utf8');
const KEY = 'mixdog.desktop.skin-boot.v1';
const CUSTOM_KEY = 'mixdog.desktop.skin-custom-image.v1';
const PICTURE = 'data:image/jpeg;base64,/9j/AAAA';

/** A jsdom window that runs the real public/boot.js (timers inert, observers released on close). */
function bootWindow(t, entries = {}) {
  const dom = installTestDom(t, { actEnvironment: false, jsdom: { runScripts: 'outside-only' } });
  const { window } = dom;
  const observers = [];
  const Native = window.MutationObserver;
  window.MutationObserver = class extends Native {
    constructor(callback) {
      super(callback);
      observers.push(this);
    }
  };
  const close = window.close.bind(window);
  window.close = () => {
    for (const observer of observers) observer.disconnect();
    close();
  };
  for (const [key, value] of Object.entries(entries)) window.localStorage.setItem(key, value);
  window.setTimeout = () => 0;
  return { ...dom, run: () => window.eval(BOOT), root: window.document.documentElement };
}

function storedEntries(window) {
  const out = {};
  for (let index = 0; index < window.localStorage.length; index += 1) {
    const key = window.localStorage.key(index);
    out[key] = window.localStorage.getItem(key);
  }
  return out;
}

function painted(window) {
  const root = window.document.documentElement;
  const attributes = Object.fromEntries(
    [...root.attributes].filter((a) => a.name.startsWith('data-mixdog-')).map((a) => [a.name, a.value])
  );
  const vars = {};
  for (let index = 0; index < root.style.length; index += 1) {
    const name = root.style[index];
    if (name.startsWith('--mx-skin-')) vars[name] = root.style.getPropertyValue(name);
  }
  return { attributes, vars, sheet: window.document.getElementById('mixdog-user-theme')?.textContent ?? null };
}

/** A first run: boot.js, then the bundle paints a skin / theme, which records the snapshot. */
async function firstRun(preference, paint) {
  const first = bootWindow(null);
  first.run();
  const desktopTheme = await import('./desktop-theme');
  const userTheme = await import('./appearance/user-theme');
  const skin = await import('./desktop-skin');
  desktopTheme.setDesktopThemePreference(preference);
  userTheme.applyStoredUserTheme();
  paint({ skin, userTheme });
  const result = { entries: storedEntries(first.window), painted: painted(first.window) };
  first.restore();
  return result;
}

test('a stale, foreign or corrupt snapshot is ignored without breaking boot', async (t) => {
  const run = await firstRun('dark', ({ skin }) =>
    skin.commitCustomSkin({ dataUrl: PICTURE, accent: '#336699', cast: { hue: 210, sat: 50 } }, { x: 0.5, y: 0.5 })
  );
  const record = JSON.parse(run.entries[KEY]);
  const variants = {
    'corrupt JSON': () => '{"v":1,"skin":',
    'not an object': () => '7',
    'another version': () => JSON.stringify({ ...record, v: 2 }),
    'another build': () => JSON.stringify({ ...record, sig: 'other-build' }),
    'another appearance input': () => JSON.stringify({ ...record, inputs: 'white|0|' }),
    'unknown variable': () =>
      JSON.stringify({ ...record, skin: { ...record.skin, vars: { ...record.skin.vars, '--evil': '1' } } }),
    'unknown attribute': () =>
      JSON.stringify({ ...record, skin: { ...record.skin, attributes: { ...record.skin.attributes, onclick: 'x' } } }),
    'foreign picture key': () =>
      JSON.stringify({ ...record, skin: { ...record.skin, image: { custom: 'mixdog.other' } } }),
    'picture URL that breaks out': () =>
      JSON.stringify({ ...record, skin: { ...record.skin, image: { url: 'url("x") ; color:red' } } }),
    'empty skin and theme': () => JSON.stringify({ ...record, skin: null, userTheme: null }),
    'theme without sheet': () => JSON.stringify({ ...record, skin: null, userTheme: { id: 'x' } }),
  };
  for (const [name, make] of Object.entries(variants)) {
    const second = bootWindow(t, { ...run.entries, [KEY]: make() });
    second.run();
    assert.equal(typeof second.window.bootT, 'function', `${name}: boot continued`);
    assert.deepEqual(painted(second.window), { attributes: {}, vars: {}, sheet: null }, name);
    second.restore();
  }
  // The custom picture removed from storage: the record names nothing it can show.
  const gone = { ...run.entries };
  delete gone[CUSTOM_KEY];
  const third = bootWindow(t, gone);
  third.run();
  assert.deepEqual(painted(third.window), { attributes: {}, vars: {}, sheet: null });
});
