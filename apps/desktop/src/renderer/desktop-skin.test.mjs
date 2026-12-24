import assert from 'node:assert/strict';
import test from 'node:test';
import { installTestDom } from './test-support/test-dom.mjs';
import { blend, contrastRatio, fitAccent, plateTones, resolvePalette } from './skin-color';
import { SKIN_MANIFEST } from './skin-manifest';
import {
  DEVICE_SETTINGS_CATEGORIES,
  categoryForSettingsItem,
  SETTINGS_CATEGORIES,
  settingsCategoriesForSurface,
  settingsCategoryForSurface,
} from './settings/settings-items';

function skinDom(t) {
  const dom = installTestDom(t, { actEnvironment: false });
  return { ...dom, root: dom.document.documentElement };
}

test('Skin is the category right after Notifications, a device page on a remote surface', () => {
  const values = SETTINGS_CATEGORIES.map((category) => category.value);
  assert.equal(values[values.indexOf('notifications') + 1], 'skin');
  assert.equal(settingsCategoryForSurface('skin', false), 'skin');
  assert.equal(settingsCategoryForSurface('skin', true), 'skin');
  assert.ok(settingsCategoriesForSurface(false).some((category) => category.value === 'skin'));
  assert.ok(!settingsCategoriesForSurface(true).some((category) => category.value === 'skin'));
  assert.ok(!settingsCategoriesForSurface(true, true).some((category) => category.value === 'skin'));
  assert.deepEqual(
    DEVICE_SETTINGS_CATEGORIES.map((category) => category.value),
    ['skin', 'display', 'composer']
  );
});

test('the page is labelled Theme, owns the theme item, and the retired themes-and-fonts id redirects to it', () => {
  assert.equal(SETTINGS_CATEGORIES.find((category) => category.value === 'skin').label, 'Theme');
  assert.equal(categoryForSettingsItem('theme'), 'skin');
  assert.equal(settingsCategoryForSurface('appearance', false), 'skin');
  assert.equal(settingsCategoryForSurface('appearance', true), 'skin');
});

test('choosing a skin paints its manifest focal point, accent and its own default plate', async (t) => {
  const { root } = skinDom(t);
  const skin = await import('./desktop-skin');
  skin.applyStoredSkin();
  assert.equal(skin.getSkinId(), 'none');
  for (const entry of SKIN_MANIFEST) {
    skin.setSkin(entry.id);
    assert.equal(root.dataset.mixdogSkin, entry.id);
    assert.equal(root.style.getPropertyValue('--mx-skin-pos'), entry.focal);
    assert.equal(skin.getSkinPlate(), entry.plate);
  }
  // A plate chosen for one picture does not follow the next skin.
  skin.setSkinPlate('dark');
  assert.equal(skin.getSkinPlate(), 'dark');
  skin.setSkin('glass-flow');
  assert.equal(skin.getSkinPlate(), 'light');
});

test('a device that stored a removed skin id falls back to no skin', async (t) => {
  const { root, window } = skinDom(t);
  const skin = await import('./desktop-skin');
  for (const id of ['sunset-meadow', 'city-afternoon', 'nonsense']) {
    window.localStorage.setItem('mixdog.desktop.skin.v1', JSON.stringify({ id, accent: '#e07938' }));
    skin.applyStoredSkin();
    assert.equal(skin.getSkinId(), 'none', id);
    assert.equal(skin.skinActive(), false, id);
    assert.equal(root.dataset.mixdogSkin, undefined, id);
    assert.equal(root.style.getPropertyValue('--mx-skin-image'), '', id);
    assert.equal(skin.getSkinPlate(), 'light', id);
  }
});

test('an accent override goes through the contrast guard; "from the picture" restores the manifest accent', async (t) => {
  const { root } = skinDom(t);
  const skin = await import('./desktop-skin');
  const glass = SKIN_MANIFEST.find((entry) => entry.id === 'glass-flow');
  skin.setSkin('glass-flow');
  const tint = plateTones('light', 'dark', glass.cast).tint;
  const accentVar = () => root.style.getPropertyValue('--mx-skin-accent');
  assert.equal(accentVar(), fitAccent(glass.accent, tint));
  // A pale yellow fails 3:1 against a cream plate until the guard darkens it.
  skin.setSkinAccent('#ffee88');
  assert.equal(skin.getSkinAccent(), '#ffee88');
  assert.notEqual(accentVar(), '#ffee88');
  assert.equal(accentVar(), fitAccent('#ffee88', tint));
  assert.ok(contrastRatio(accentVar(), tint) >= 3);
  assert.ok(contrastRatio(accentVar(), root.style.getPropertyValue('--mx-skin-on-accent')) >= 4.5);
  skin.setSkinAccent(null);
  assert.equal(skin.getSkinAccent(), null);
  assert.equal(accentVar(), fitAccent(glass.accent, tint));
  assert.equal(
    skin.skinVars(
      'glass-flow',
      { outerTransparency: 50, mainTransparency: 50, plate: 'light', accent: '#5bb0ff' },
      'dark'
    )['--mx-skin-accent'],
    resolvePalette({
      accent: '#5bb0ff',
      cast: glass.cast,
      plate: 'light',
      theme: 'dark',
      outerTransparency: 50,
      mainTransparency: 50,
      picture: glass.picture,
    }).accent
  );
});

test('the destructive ink a skin paints reads on its wash bare, hovered and pressed, on every plate', async (t) => {
  skinDom(t);
  const skin = await import('./desktop-skin');
  const glass = SKIN_MANIFEST.find((entry) => entry.id === 'glass-flow');
  for (const theme of ['dark', 'light']) {
    for (const plate of ['light', 'dark', 'tint']) {
      for (const transparency of [0, 50, 100]) {
        const settings = { outerTransparency: transparency, mainTransparency: transparency, plate, accent: null };
        const vars = skin.skinVars('glass-flow', settings, theme);
        const palette = resolvePalette({
          accent: glass.accent,
          cast: glass.cast,
          plate,
          theme,
          outerTransparency: transparency,
          mainTransparency: transparency,
          picture: glass.picture,
        });
        const wash = vars['--mx-skin-danger-bg'];
        for (const amount of [0, palette.marks.fill, palette.marks.fillStrong]) {
          const plateColor = blend(palette.chromeInk, wash, amount);
          assert.ok(
            contrastRatio(vars['--mx-skin-danger'], plateColor) >= 4.5,
            `${theme} ${plate} ${transparency} ${amount}`
          );
        }
      }
    }
  }
});

test("a stored registry theme's inline palette steps aside under a light plate only", async (t) => {
  const { root } = skinDom(t);
  const theme = await import('./desktop-theme');
  const skin = await import('./desktop-skin');
  const tokens = ['--mx-text', '--mx-warning', '--mx-syntax-string'];
  const inline = () => tokens.map((name) => root.style.getPropertyValue(name));
  theme.setDesktopThemePreference('nord');
  const palette = inline();
  assert.ok(palette.every(Boolean), 'the palette is inline');
  skin.setSkin('glass-flow');
  assert.equal(skin.getSkinPlate(), 'light');
  assert.deepEqual(inline(), ['', '', '']);
  theme.setDesktopThemePreference('dracula');
  assert.deepEqual(inline(), ['', '', ''], 'a theme chosen under the plate');
  theme.setDesktopThemePreference('nord');
  for (const plate of ['dark', 'tint']) {
    skin.setSkinPlate(plate);
    assert.deepEqual(inline(), palette, plate);
    skin.setSkinPlate('light');
  }
  skin.setSkin('none');
  assert.deepEqual(inline(), palette, 'no skin');
});

test('the custom picture keeps its subject point and accent across reload and skin switches', async (t) => {
  const { root } = skinDom(t);
  const skin = await import('./desktop-skin');
  const prepared = { dataUrl: 'data:image/jpeg;base64,/9j/', accent: '#336699', cast: { hue: 210, sat: 50 } };
  skin.commitCustomSkin(prepared, { x: 0.25, y: 0.8 });
  assert.equal(skin.getSkinId(), 'custom');
  assert.equal(skin.getCustomSkinFocal(), '25% 80%');
  assert.equal(root.style.getPropertyValue('--mx-skin-pos'), '25% 80%');
  skin.setSkin('night-city');
  assert.equal(root.style.getPropertyValue('--mx-skin-pos'), '50% 80%');
  skin.setSkin('custom');
  assert.equal(root.style.getPropertyValue('--mx-skin-pos'), '25% 80%');
  // A reload re-reads everything from localStorage.
  root.removeAttribute('style');
  delete root.dataset.mixdogSkin;
  skin.applyStoredSkin();
  assert.equal(root.dataset.mixdogSkin, 'custom');
  assert.equal(root.style.getPropertyValue('--mx-skin-pos'), '25% 80%');
  assert.equal(root.style.getPropertyValue('--mx-skin-image'), `url("${prepared.dataUrl}")`);
  // Out-of-range points are clamped.
  skin.commitCustomSkin(prepared, { x: 4, y: -2 });
  assert.equal(skin.getCustomSkinFocal(), '100% 0%');
});

test('reset returns to no skin, default transparency and clears accent, plate and photo overrides', async (t) => {
  const { root } = skinDom(t);
  const skin = await import('./desktop-skin');
  skin.setSkin('spring-window');
  skin.setSkinTransparency(25);
  skin.setSkinPlate('dark');
  skin.setSkinAccent('#6fcf8e');
  skin.setSkinPhoto(false);
  assert.equal(root.dataset.mixdogSkinPhoto, 'off');
  skin.resetSkin();
  assert.equal(skin.getSkinId(), 'none');
  assert.equal(skin.getSkinOuterTransparency(), 50);
  assert.equal(skin.getSkinMainTransparency(), 50);
  assert.equal(skin.getSkinAccent(), null);
  assert.equal(skin.getSkinPhoto(), true);
  assert.equal(root.dataset.mixdogSkin, undefined);
});

/** A desktop (Electron) window with media playback, matchMedia and visibility under the test's control. */
function motionDom(t, { reduced = false, hidden = false, userAgent = 'Mozilla/5.0 Electron/41.0.0' } = {}) {
  const dom = installTestDom(t, { actEnvironment: false, globals: { navigator: { userAgent } } });
  const { window } = dom;
  window.matchMedia = (query) => ({
    matches: reduced && query === '(prefers-reduced-motion: reduce)',
    addEventListener() {},
    removeEventListener() {},
  });
  const calls = [];
  const loads = [];
  window.HTMLMediaElement.prototype.play = function play() {
    calls.push('play');
    return Promise.resolve();
  };
  window.HTMLMediaElement.prototype.pause = function pause() {
    calls.push('pause');
  };
  window.HTMLMediaElement.prototype.load = function load() {
    loads.push({ element: this, hasSrc: this.hasAttribute('src') });
  };
  let hiddenNow = hidden;
  Object.defineProperty(window.document, 'hidden', { configurable: true, get: () => hiddenNow });
  const setHidden = (value) => {
    hiddenNow = value;
    window.document.dispatchEvent(new window.Event('visibilitychange'));
  };
  const video = () => window.document.querySelector('video.skin-motion');
  return { ...dom, root: window.document.documentElement, calls, loads, setHidden, video };
}

test('a built-in skin plays its loop behind the shell with the picture as poster until the first frame', async (t) => {
  const { root, video, window } = motionDom(t);
  const skin = await import('./desktop-skin');
  for (const entry of skin.BUILTIN_SKINS) {
    skin.setSkin(entry.id);
    const layer = video();
    assert.ok(layer, entry.id);
    assert.equal(layer.getAttribute('src'), entry.video);
    assert.match(entry.video, /\.webm$/);
    assert.equal(layer.getAttribute('poster'), entry.image);
    assert.match(entry.image, /\.jpg$/);
    for (const name of ['muted', 'loop', 'playsinline', 'autoplay']) assert.ok(layer.hasAttribute(name), name);
    assert.equal(layer.muted, true);
    // The picture stays painted under it.
    assert.equal(root.style.getPropertyValue('--mx-skin-image'), `url("${entry.image}")`);
    assert.equal(layer.dataset.ready, undefined, 'clear until it plays');
    layer.dispatchEvent(new window.Event('playing'));
    assert.equal(layer.dataset.ready, 'true');
  }
  assert.equal(window.document.querySelectorAll('.skin-motion').length, 1);
  // A repaint (theme flip, slider) keeps the playing element.
  const playing = video();
  skin.setSkinTransparency(30);
  assert.equal(video(), playing);
  skin.setSkinPhoto(false);
  assert.equal(video(), null, 'photo off: no video');
  skin.setSkinPhoto(true);
  assert.ok(video());
  skin.setSkin('none');
  assert.equal(video(), null);
});

test('reduced motion and the phone keep the poster: no video', async (t) => {
  const { root, video } = motionDom(t, { reduced: true });
  const skin = await import('./desktop-skin');
  skin.setSkin('night-city');
  assert.equal(video(), null);
  assert.match(root.style.getPropertyValue('--mx-skin-image'), /night-city\.jpg/);
});

test('a phone or browser on the relay shows a built-in skin as its picture', async (t) => {
  const { root, video } = motionDom(t, { userAgent: 'Mozilla/5.0 (iPhone) Safari/604.1' });
  const skin = await import('./desktop-skin');
  skin.setSkin('glass-flow');
  assert.equal(video(), null);
  assert.match(root.style.getPropertyValue('--mx-skin-image'), /glass-flow\.jpg/);
});

test('the loop pauses while the document is hidden (minimised window) and resumes when shown', async (t) => {
  const { calls, setHidden, video } = motionDom(t, { hidden: true });
  const skin = await import('./desktop-skin');
  skin.setSkin('tech-studio');
  assert.ok(video());
  assert.deepEqual(calls, ['pause'], 'a hidden window does not start it');
  setHidden(false);
  assert.equal(calls.at(-1), 'play');
  setHidden(true);
  assert.equal(calls.at(-1), 'pause');
});

test('the custom skin takes stills, GIFs and short videos up to 20 MB and 20 s', async (t) => {
  skinDom(t);
  const skin = await import('./desktop-skin');
  const MB = 1024 * 1024;
  assert.deepEqual(skin.CUSTOM_MEDIA_ACCEPT.split(','), ['image/*', 'video/mp4', 'video/webm']);
  assert.equal(skin.customMediaKind({ type: 'image/gif', name: 'a.gif' }), 'gif');
  assert.equal(skin.customMediaKind({ type: 'video/mp4', name: 'a.mp4' }), 'video');
  assert.equal(skin.customMediaKind({ type: 'video/webm', name: 'a.webm' }), 'video');
  assert.equal(skin.customMediaKind({ type: 'image/webp', name: 'a.webp' }), 'image');
  assert.equal(skin.customMediaKind({ type: '', name: 'clip.WEBM' }), 'video');
  assert.equal(skin.customMediaKind({ type: 'video/quicktime', name: 'a.mov' }), null);
  const file = (type, size) => ({ type, name: 'f', size });
  assert.equal(skin.customMediaProblem(file('video/mp4', 20 * MB)), null);
  assert.equal(skin.customMediaProblem(file('video/mp4', 20 * MB + 1)), 'size');
  assert.equal(skin.customMediaProblem(file('image/gif', 21 * MB)), 'size');
  assert.equal(skin.customMediaProblem(file('image/png', 21 * MB)), 'size');
  assert.equal(skin.customMediaProblem(file('video/webm', MB), 20), null);
  assert.equal(skin.customMediaProblem(file('video/webm', MB), 20.5), 'duration');
  assert.equal(skin.customMediaProblem(file('video/webm', MB), Number.POSITIVE_INFINITY), 'duration');
  assert.equal(skin.customMediaProblem(file('video/quicktime', MB)), 'type');
  await assert.rejects(
    skin.prepareCustomSkin({ type: 'video/mp4', name: 'big.mp4', size: 21 * MB }),
    (error) => error instanceof skin.CustomSkinMediaError && error.problem === 'size'
  );
});

test('a theme file never carries the skin: export under a moving skin is colours only', async (t) => {
  motionDom(t);
  const skin = await import('./desktop-skin');
  const theme = await import('./appearance/user-theme');
  skin.setSkin('night-city');
  const { text } = theme.exportThemeFile();
  assert.doesNotMatch(text, /webm|jpg|skin|data:/i);
});

test('a custom picture saved before the custom-meta record keeps its colours across a skin switch', async (t) => {
  const { root, window } = skinDom(t);
  window.localStorage.setItem('mixdog.desktop.skin-custom-image.v1', 'data:image/jpeg;base64,/9j/');
  window.localStorage.setItem(
    'mixdog.desktop.skin.v1',
    JSON.stringify({ id: 'custom', accent: '#336699', cast: { hue: 210, sat: 50 } })
  );
  const skin = await import('./desktop-skin');
  skin.applyStoredSkin();
  const painted = () => [
    root.style.getPropertyValue('--mx-skin-accent'),
    root.style.getPropertyValue('--mx-skin-tint'),
  ];
  const before = painted();
  assert.equal(
    before[0],
    resolvePalette({
      accent: '#336699',
      cast: { hue: 210, sat: 50 },
      plate: 'light',
      theme: 'dark',
      outerTransparency: 50,
      mainTransparency: 50,
      picture: '#808080',
    }).accent
  );
  skin.setSkin('night-city');
  assert.notDeepEqual(painted(), before);
  skin.setSkin('custom');
  assert.deepEqual(painted(), before);
  // Re-selecting the custom skin straight from the legacy record is lossless too.
  window.localStorage.removeItem('mixdog.desktop.skin-custom-meta.v1');
  window.localStorage.setItem(
    'mixdog.desktop.skin.v1',
    JSON.stringify({ id: 'custom', accent: '#336699', cast: { hue: 210, sat: 50 } })
  );
  skin.setSkin('custom');
  assert.deepEqual(painted(), before);
});

test('releasing a motion skin video pauses, clears src, and calls load() without disturbing active or hidden-paused playback', async (t) => {
  const { calls, loads, setHidden, video } = motionDom(t);
  const skin = await import('./desktop-skin');
  skin.setSkin('glass-flow');
  const first = video();
  assert.ok(first);
  assert.equal(loads.length, 0, 'active video is not reset');

  // Hidden pause/resume and transparency repaint keep the active video decoder intact.
  setHidden(true);
  setHidden(false);
  skin.setSkinTransparency(35);
  assert.equal(video(), first);
  assert.equal(loads.length, 0);

  // Switching skins, turning photo off, and resetting release each discarded video with src cleared before load().
  skin.setSkin('night-city');
  const second = video();
  assert.ok(second && second !== first);
  skin.setSkinPhoto(false);
  assert.equal(video(), null);
  skin.setSkinPhoto(true);
  const third = video();
  assert.ok(third);
  skin.resetSkin();
  assert.equal(video(), null);

  assert.deepEqual(
    loads.map((entry) => [entry.element, entry.hasSrc]),
    [
      [first, false],
      [second, false],
      [third, false],
    ],
    'every released motion video clears src before load() (0 unreleased decoders left)'
  );
  assert.ok(calls.includes('pause'));
});

test('prepareCustomSkin releases its temporary video decoder on capture success, duration rejection, and decode error', async (t) => {
  const { window } = skinDom(t);
  const createdVideos = [];
  const revokedUrls = [];
  let blobSeq = 0;
  const origCreateElement = window.document.createElement.bind(window.document);
  const origCreateObjectURL = URL.createObjectURL;
  const origRevokeObjectURL = URL.revokeObjectURL;
  const origImage = window.Image;
  const origGlobalImage = globalThis.Image;
  let videoBehavior = 'ok';

  URL.createObjectURL = () => `blob:skin-test/${++blobSeq}`;
  URL.revokeObjectURL = (url) => revokedUrls.push(url);
  const FakeImage = class {
    naturalWidth = 64;
    naturalHeight = 64;
    decode() {
      return Promise.resolve();
    }
  };
  window.Image = FakeImage;
  globalThis.Image = FakeImage;
  window.document.createElement = (tag, options) => {
    const element = origCreateElement(tag, options);
    if (String(tag).toLowerCase() === 'canvas') {
      element.getContext = () => ({
        drawImage() {},
        getImageData: (_x, _y, w, h) => ({ data: new Uint8ClampedArray(w * h * 4).fill(128) }),
      });
      element.toDataURL = () => 'data:image/jpeg;base64,/9j/';
      return element;
    }
    if (String(tag).toLowerCase() === 'video') {
      const record = { element, paused: false, loadedWithoutSrc: false, loads: 0 };
      createdVideos.push(record);
      Object.defineProperty(element, 'videoWidth', { configurable: true, get: () => 1280 });
      Object.defineProperty(element, 'videoHeight', { configurable: true, get: () => 720 });
      Object.defineProperty(element, 'duration', {
        configurable: true,
        get: () => (videoBehavior === 'too-long' ? 25 : 5),
      });
      element.pause = () => {
        record.paused = true;
      };
      element.load = () => {
        record.loads += 1;
        record.loadedWithoutSrc = !element.hasAttribute('src');
      };
      const origSetAttribute = element.setAttribute.bind(element);
      Object.defineProperty(element, 'src', {
        configurable: true,
        get: () => element.getAttribute('src') ?? '',
        set: (value) => {
          origSetAttribute('src', value);
          queueMicrotask(() => {
            element.dispatchEvent(new window.Event(videoBehavior === 'error' ? 'error' : 'loadeddata'));
          });
        },
      });
    }
    return element;
  };
  t.after(() => {
    URL.createObjectURL = origCreateObjectURL;
    URL.revokeObjectURL = origRevokeObjectURL;
    window.Image = origImage;
    globalThis.Image = origGlobalImage;
  });

  const skin = await import('./desktop-skin');
  const videoFile = { type: 'video/mp4', name: 'loop.mp4', size: 1024 };

  videoBehavior = 'ok';
  const prepared = await skin.prepareCustomSkin(videoFile);
  assert.equal(prepared.media?.kind, 'video');

  videoBehavior = 'too-long';
  await assert.rejects(
    skin.prepareCustomSkin(videoFile),
    (error) => error instanceof skin.CustomSkinMediaError && error.problem === 'duration'
  );

  videoBehavior = 'error';
  await assert.rejects(skin.prepareCustomSkin(videoFile));

  assert.equal(createdVideos.length, 3);
  const unreleased = createdVideos.filter(
    (entry) => !entry.paused || entry.loads !== 1 || !entry.loadedWithoutSrc || entry.element.hasAttribute('src')
  );
  assert.equal(
    unreleased.length,
    0,
    'all three temporary custom-skin video decoders are paused, cleared, and load()-reset'
  );
  assert.deepEqual(revokedUrls, ['blob:skin-test/1', 'blob:skin-test/2', 'blob:skin-test/3']);
});
