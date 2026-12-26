import assert from 'node:assert/strict';
import test from 'node:test';
import { blend, contrastRatio, TEXT_CONTRAST } from '../skin-color';
import {
  drawnContrast,
  GUARDED_INKS,
  INKS,
  inkBackdrops,
  inkColor,
  readingSurfaceColors,
  WASHES,
} from './reading-surfaces';
import { parseThemeFile, resolveTheme, THEME_SCHEMA_URL } from './theme-file';
import { BUILTIN_THEME_ID, findColorTheme, isPresetThemeId, THEME_PRESETS, themeCatalog } from './theme-presets';
import { themeTokens } from './theme-tokens';
import { SPARSE_THEMES } from '../test-support/sparse-themes.mjs';

const ORIGINALS = ['tidewater', 'almanac', 'mossgrove', 'lupine', 'basalt'];

test('presets in menu order: the five originals, then the community themes alphabetically', () => {
  assert.deepEqual(
    THEME_PRESETS.map((entry) => [entry.id, entry.name, entry.preset]),
    [
      ['preset:tidewater', 'Tidewater', true],
      ['preset:almanac', 'Almanac', true],
      ['preset:mossgrove', 'Mossgrove', true],
      ['preset:lupine', 'Lupine', true],
      ['preset:basalt', 'Basalt', true],
      ['preset:catppuccin', 'Catppuccin', true],
      ['preset:dracula', 'Dracula', true],
      ['preset:everforest', 'Everforest', true],
      ['preset:gruvbox', 'Gruvbox', true],
      ['preset:kanagawa', 'Kanagawa', true],
      ['preset:nord', 'Nord', true],
      ['preset:one', 'One', true],
      ['preset:rose-pine', 'Ros\u00e9 Pine', true],
      ['preset:solarized', 'Solarized', true],
      ['preset:tokyo-night', 'Tokyo Night', true],
    ]
  );
  const community = THEME_PRESETS.slice(ORIGINALS.length).map((entry) => entry.name);
  assert.deepEqual(
    community,
    [...community].sort((a, b) => a.localeCompare(b, 'en'))
  );
});

test('every preset is a clean mixdog-theme/v1 file with a dark and a light colour for each role it sets', () => {
  for (const preset of THEME_PRESETS) {
    const result = parseThemeFile(preset.source);
    assert.ok(result.ok, preset.name);
    assert.deepEqual(result.warnings, [], preset.name);
    assert.equal(JSON.parse(preset.source).$schema, THEME_SCHEMA_URL);
    assert.equal(result.theme.name, preset.name);
    assert.equal(result.theme.appearance, undefined, `${preset.name} follows the app's light/dark mode`);
    for (const [role, pair] of Object.entries(result.theme.roles)) {
      assert.ok(pair.dark && pair.light, `${preset.name} ${role}`);
    }
  }
});

/** Every readability adjustment the guard makes to a shipped preset, against every
    surface the app draws each ink on (reading-surfaces.ts): inks as from → to colours,
    washes tinted with their own ink (WASHES) as the plate before → after. The five
    originals keep their prose, link and accent inks; the community themes keep their
    published values in the file and are fitted here. Chrome measures the result on the
    rendered app in theme-contrast-audit.slow.test.mjs. */
const EXPECTED_ADJUSTMENTS = {
  'preset:tidewater dark': [
    'skill-mention #6cb6ff → #95caff',
    'danger #ff7a85 → #ff7f8a',
    'danger-bg #352530 → #31232e',
  ],
  'preset:tidewater light': [
    'skill-mention #1a5fb4 → #154c90',
    'danger #c0262d → #a62127',
    'danger-bg #edd6da → #efe0e4',
    'diff-removed-fill #eaced2 → #eedade',
    'success #0f7a3d → #0d6834',
    'diff-added-fill #c7dfd5 → #cee3db',
  ],
  'preset:almanac dark': ['skill-mention #e3a25a → #e9b67d', 'danger #f08a76 → #f1927f', 'danger-bg #3c2922 → #34241e'],
  'preset:almanac light': [
    'skill-mention #94490f → #74390c',
    'danger #aa241c → #9d211a',
    'danger-bg #eacfc4 → #ecd6ca',
    'diff-removed-fill #e7c7bc → #eacfc4',
    'success #3b6420 → #39601f',
    'diff-added-fill #d1d4bd → #d6d8c3',
  ],
  'preset:mossgrove dark': [
    'skill-mention #6fd39a → #73d49d',
    'danger #ff8073 → #ff8578',
    'danger-bg #352722 → #312520',
  ],
  'preset:mossgrove light': [
    'skill-mention #1d6b40 → #185734',
    'danger #b3262a → #a62327',
    'danger-bg #ead6d4 → #ede0de',
    'diff-removed-fill #e7cecc → #ebdad7',
    'success #1d6b40 → #1b633b',
    'diff-added-fill #c9dcd0 → #ccddd2',
  ],
  'preset:lupine dark': ['skill-mention #b69cff → #c5b0ff', 'danger-bg #3a2333 → #382232'],
  'preset:lupine light': [
    'skill-mention #5b36b8 → #5331a8',
    'danger #b4233f → #a32039',
    'danger-bg #edd4de → #f0dee7',
    'diff-removed-fill #eaccd6 → #eed8e1',
    'success #17734a → #146642',
    'diff-added-fill #cbdcd8 → #cfdedc',
  ],
  'preset:basalt dark': ['danger #ff6b6b → #ff8989', 'danger-bg #291111 → #1a0b0b'],
  'preset:basalt light': ['danger-bg #f0d6d9 → #f1d8db'],
  'preset:catppuccin dark': [
    'text-muted #a6adc8 → #c2c7da',
    'link #89b4fa → #a6c7fb',
    'persistent #b9a0ff → #c4afff',
    'skill-mention #cba6f7 → #e1cbfa',
    'text #cdd6f4 → #d9e0f7',
    'danger #f38ba8 → #f499b2',
    'danger-bg #402f42 → #382b3d',
    'diff-removed-fill #493446 → #3e2e40',
  ],
  'preset:catppuccin light': [
    'accent #8839ef → #8230ee',
    'text #4c4f69 → #3d4054',
    'text-muted #6c6f85 → #4e5060',
    'link #1e66f5 → #0947c3',
    'warning #df8e1d → #895712',
    'success #40a02b → #2a681c',
    'persistent #6a3fd0 → #6033cd',
    'skill-mention #8230ee → #6111cb',
    'warning-bg #e1dad1 → #e4dfd8',
    'danger #d20f39 → #b10d30',
    'danger-bg #eacdd7 → #f1dfe5',
    'diff-removed-fill #e9c4cf → #f1dfe5',
    'diff-added-fill #c9dacb → #d7e2da',
  ],
  'preset:dracula dark': [
    'accent #bd93f9 → #ccabfa',
    'text-muted #6272a4 → #c0c6da',
    'danger #ff5555 → #ff9797',
    'persistent #b9a0ff → #c4afff',
    'skill-mention #ccabfa → #e3d2fc',
    'route-ultra #ff8963 → #ffa082',
    'danger-bg #4a323c → #36272f',
    'diff-removed-fill #53343d → #36272f',
  ],
  'preset:dracula light': [
    'text-muted #6c664b → #5a553e',
    'link #036a96 → #035c82',
    'skill-mention #644ac9 → #5036b4',
    'route-ultra #b7441f → #a63e1c',
    'warning #a34d14 → #9e4b13',
    'danger #cb3a2a → #a52f22',
    'danger-bg #f7dccc → #faeae1',
    'diff-removed-fill #f5d4c4 → #fae9e1',
    'success #14710a → #126809',
    'diff-added-fill #d0dfbe → #d3e1c1',
  ],
  'preset:everforest dark': [
    'accent #a7c080 → #acc387',
    'text #d3c6aa → #ebe6d9',
    'text-muted #9da9a0 → #c8cfca',
    'link #7fbbb3 → #a0cdc7',
    'danger #e67e80 → #eea4a6',
    'persistent #b9a0ff → #c4afff',
    'skill-mention #acc387 → #d9e3c8',
    'route-ultra #e19f82 → #e6af97',
    'danger-bg #4b4147 → #373337',
    'diff-removed-fill #52444a → #373337',
    'success #83c092 → #8dc59b',
    'diff-added-fill #3e514c → #364445',
  ],
  'preset:everforest light': [
    'accent #8da101 → #5c6901',
    'text #5c6a72 → #404a50',
    'text-muted #829181 → #515c50',
    'link #3a94c5 → #29688a',
    'accent-text #fdf6e3 → #3a2b04',
    'danger #f85552 → #b90b07',
    'warning #dfa000 → #835e00',
    'success #35a77c → #21694e',
    'skill-mention #5c6901 → #4a5501',
    'warning-bg #ebdfbf → #efe4c6',
    'danger-bg #f8d1c0 → #fde6d5',
    'diff-removed-fill #f7c7b7 → #fadccb',
    'diff-added-fill #d2dec8 → #dfe5d0',
  ],
  'preset:gruvbox dark': [
    'text-muted #a89984 → #d2cbc0',
    'link #83a598 → #bbcec7',
    'danger #fb4934 → #fc8c7f',
    'persistent #b9a0ff → #c8b4ff',
    'skill-mention #fabd2f → #fcd884',
    'route-ultra #fd6e31 → #fea078',
    'text #ebdbb2 → #efe3c2',
    'warning-bg #4a3626 → #473526',
    'danger-bg #4a302d → #342220',
    'diff-removed-fill #52322e → #342220',
    'success #b8bb26 → #bcbf27',
    'diff-added-fill #454528 → #434428',
  ],
  'preset:gruvbox light': [
    'accent #b57614 → #87580f',
    'text-muted #7c6f64 → #574e46',
    'link #076678 → #076273',
    'accent-text #fbf1c7 → #1e1802',
    'success #79740e → #625e0b',
    'skill-mention #87580f → #62400b',
    'warning #af3a03 → #aa3803',
    'warning-bg #efd4a8 → #f1d8ad',
    'danger-bg #eccaa8 → #edccaa',
    'diff-added-fill #dfd6a2 → #eae1b0',
  ],
  'preset:kanagawa dark': [
    'accent #7e9cd8 → #8aa5dc',
    'link #7fb4ca → #83b6cb',
    'danger #e82424 → #f28080',
    'skill-mention #8aa5dc → #b9c9ea',
    'route-ultra #f67847 → #f7865a',
    'danger-bg #40272f → #2f1b22',
    'diff-removed-fill #482930 → #2f1b22',
    'diff-added-fill #373e36 → #363c35',
  ],
  'preset:kanagawa light': [
    'accent #4d699b → #415983',
    'text #545464 → #383843',
    'text-muted #716e61 → #4b4940',
    'link #4e8ca2 → #335c6b',
    'danger #e82424 → #ae1313',
    'warning #e98a00 → #885100',
    'success #6f894e → #4d5f36',
    'persistent #6a3fd0 → #5e31c9',
    'skill-mention #415983 → #304261',
    'route-ultra #b3380b → #a0320a',
    'syntax-comment #565c67 → #4f555f',
    'syntax-keyword #0a55c4 → #094fb5',
    'syntax-control #842dc1 → #7c2ab5',
    'syntax-string #a03909 → #963608',
    'syntax-number #05675d → #055d54',
    'syntax-type #0a647c → #095c73',
    'syntax-function #7a5700 → #705000',
    'syntax-meta #ae2626 → #a12323',
    'warning-bg #e3d59e → #e6daa4',
    'danger-bg #eccaa1 → #f5ddbf',
    'diff-removed-fill #ebc19b → #f5ddbf',
    'diff-added-fill #d4d3a3 → #e1deae',
  ],
  'preset:nord dark': [
    'accent #88c0d0 → #9eccd9',
    'link #88c0d0 → #add3de',
    'accent-text #eceff4 → #0f131a',
    'danger #bf616a → #e1b5b9',
    'persistent #b9a0ff → #ccbaff',
    'skill-mention #9eccd9 → #dcedf1',
    'route-ultra #deac8f → #e5bea7',
    'syntax-comment #78aa68 → #92bb85',
    'syntax-keyword #5aa9ff → #6eb4ff',
    'syntax-control #d096f5 → #d29bf5',
    'syntax-meta #f58585 → #f79898',
    'text #eceff4 → #f6f7fa',
    'danger-bg #48424d → #38343e',
    'diff-removed-fill #4f4651 → #38343e',
    'success #a3be8c → #abc496',
    'diff-added-fill #45504f → #3d464a',
  ],
  'preset:nord light': [
    'accent #5e81ac → #466387',
    'link #5e81ac → #446184',
    'accent-text #eceff4 → #0f131a',
    'danger #bf616a → #933b44',
    'warning #ebcb8b → #7f5d16',
    'success #a3be8c → #4a6137',
    'skill-mention #466387 → #384f6c',
    'route-ultra #9c5535 → #945132',
    'warning-bg #dcd9d1 → #e2e1dd',
    'danger-bg #e2d4da → #ede5e9',
    'diff-removed-fill #e0cdd3 → #ede5e9',
    'diff-added-fill #ced6d0 → #d9dfdd',
  ],
  'preset:one dark': [
    'accent #528bff → #8fb4ff',
    'text #abb2bf → #e2e5e9',
    'text-muted #828997 → #cacdd3',
    'link #61afef → #90c6f3',
    'accent-text #ffffff → #262626',
    'danger #e06c75 → #e89299',
    'persistent #b9a0ff → #c1aaff',
    'skill-mention #8fb4ff → #d1e0ff',
    'route-ultra #e49a7c → #e7a489',
    'danger-bg #463840 → #31292f',
    'diff-removed-fill #4d3a43 → #31282f',
    'success #98c379 → #9bc57d',
    'diff-added-fill #3e4a42 → #3b4540',
  ],
  'preset:one light': [
    'accent #526fff → #2e51ff',
    'text-muted #696c77 → #51535c',
    'link #4078f2 → #0f51e0',
    'accent-text #ffffff → #0f0f0f',
    'danger #e45649 → #b2271b',
    'warning #b76b01 → #995901',
    'success #50a14f → #356a34',
    'skill-mention #2e51ff → #0027eb',
    'route-ultra #bc4711 → #b74511',
    'warning-bg #ece1d2 → #f0e9de',
    'danger-bg #f4dad7 → #fbeceb',
    'diff-removed-fill #f3d1ce → #fbedeb',
    'diff-added-fill #d5e1d4 → #dee8de',
  ],
  'preset:rose-pine dark': [
    'text-muted #908caa → #b8b5c8',
    'skill-mention #ebbcba → #ecc0be',
    'danger #eb6f92 → #ee85a3',
    'danger-bg #3b2536 → #2b1d2a',
    'diff-removed-fill #43293a → #2b1d2a',
  ],
  'preset:rose-pine light': [
    'accent #d7827e → #b33d37',
    'text-muted #797593 → #555269',
    'accent-text #faf4ed → #422c12',
    'danger #b4637a → #8f455b',
    'warning #ea9d34 → #90590f',
    'success #56949f → #3b666d',
    'skill-mention #b33d37 → #882e2a',
    'route-ultra #a2593e → #97533a',
    'warning-bg #eadcca → #f0e4d6',
    'danger-bg #eddad8 → #f6ebeb',
    'diff-removed-fill #ead4d3 → #f6eceb',
    'diff-added-fill #d6dbd7 → #e6e6e1',
  ],
  'preset:solarized dark': [
    'accent #268bd2 → #5eabe2',
    'text #839496 → #c8cfd0',
    'text-muted #586e75 → #abbbc0',
    'reply-bold #93a1a1 → #9ba8a8',
    'link #268bd2 → #62ade3',
    'accent-text #fdf6e3 → #221902',
    'code-text #839496 → #8e9e9f',
    'danger #dc322f → #ea8482',
    'skill-mention #5eabe2 → #a7d1ef',
    'route-ultra #ce7a34 → #d8955d',
    'warning #b58900 → #bf9100',
    'warning-bg #1d3a2d → #133530',
    'danger-bg #25353e → #162c35',
    'diff-removed-fill #2e3840 → #162c35',
    'success #859900 → #92a800',
    'diff-added-fill #1b412b → #0d342e',
  ],
  'preset:solarized light': [
    'accent #268bd2 → #1d6ca2',
    'text #657b83 → #3b484d',
    'text-muted #93a1a1 → #4d5858',
    'reply-bold #586e75 → #4f6369',
    'link #268bd2 → #1c669a',
    'accent-text #fdf6e3 → #221902',
    'code-text #657b83 → #55686f',
    'danger #dc322f → #b8211f',
    'warning #b58900 → #826200',
    'success #859900 → #596600',
    'skill-mention #1d6ca2 → #16527b',
    'warning-bg #ebe0bf → #f0e7ca',
    'danger-bg #f7d5c4 → #fae6db',
    'diff-removed-fill #f5cdbd → #f9e1d0',
    'diff-added-fill #dfdcb6 → #ebe6c7',
  ],
  'preset:tokyo-night dark': [
    'accent #7aa2f7 → #84a9f8',
    'text-muted #a9b1d6 → #b7bedd',
    'persistent #b9a0ff → #bda5ff',
    'skill-mention #84a9f8 → #b9cefb',
    'text #c0caf5 → #cdd5f7',
    'danger #f7768e → #f8849a',
    'danger-bg #3d2a37 → #2e222d',
    'diff-removed-fill #462d3b → #322531',
  ],
  'preset:tokyo-night light': [
    'accent #2e7de9 → #1356b3',
    'text #3760bf → #1c3060',
    'text-muted #6172b0 → #343f68',
    'link #387068 → #28524c',
    'accent-text #d0d5e3 → #10131b',
    'code-text #3760bf → #3156ab',
    'danger #f52a65 → #a70836',
    'warning #8c6c3e → #6f5631',
    'success #587539 → #435a2c',
    'persistent #6a3fd0 → #5c30c5',
    'skill-mention #1356b3 → #0d3977',
    'syntax-comment #565c67 → #545a64',
    'syntax-control #842dc1 → #812cbd',
    'syntax-type #0a647c → #0a6077',
    'syntax-function #7a5700 → #755300',
    'warning-bg #d1cdcb → #d6d3d3',
    'danger-bg #dcbfcc → #e7d4dd',
    'diff-removed-fill #dbb7c6 → #e7d3dd',
    'diff-added-fill #c4cac3 → #ced3d0',
  ],
};

test('the contrast guard: originals keep their prose inks, every adjustment listed', () => {
  const adjustments = {};
  for (const preset of THEME_PRESETS) {
    const result = parseThemeFile(preset.source);
    for (const mode of ['dark', 'light']) {
      const resolved = resolveTheme(result.theme, mode);
      assert.equal(resolved.mode, mode);
      if (resolved.adjustments.length)
        adjustments[`${preset.id} ${mode}`] = resolved.adjustments.map((a) => `${a.role} ${a.from} → ${a.to}`);
    }
  }
  const prose = ['text ', 'text-muted ', 'reply-bold ', 'accent ', 'link ', 'code-text '];
  for (const [key, list] of Object.entries(adjustments)) {
    if (ORIGINALS.some((name) => key.startsWith(`preset:${name} `))) {
      assert.ok(!list.some((entry) => prose.some((role) => entry.startsWith(role))), key);
    }
  }
  // A guard that fits further than it needs, moves an ink that already read, or swaps a hue still reads at 4.5:1
  // everywhere: only the exact colours catch it.
  assert.deepEqual(adjustments, EXPECTED_ADJUSTMENTS);
});

test('the contrast guard: every ink it fits reads at 4.5:1 on every surface it names, as drawn', () => {
  const washInk = Object.fromEntries(WASHES.map((wash) => [wash.name, wash.ink]));
  for (const preset of THEME_PRESETS) {
    const { theme } = parseThemeFile(preset.source);
    for (const mode of ['dark', 'light']) {
      const resolved = resolveTheme(theme, mode);
      const tokens = Object.fromEntries(themeTokens(resolved).map(({ token, value }) => [token, value]));
      for (const adjustment of resolved.adjustments) {
        const ink = washInk[adjustment.role] ?? adjustment.role;
        assert.ok(ink in INKS, `${preset.id} ${mode}: ${adjustment.role} is an ink or a wash under one`);
        const color = inkColor(ink, tokens, mode);
        const named = inkBackdrops(ink, tokens, mode).filter((backdrop) => adjustment.against.includes(backdrop.id));
        assert.equal(named.length, adjustment.against.length, `${preset.id} ${mode} ${adjustment.role}: every surface`);
        for (const backdrop of named) {
          const ratio = drawnContrast(color, backdrop);
          assert.ok(
            ratio >= TEXT_CONTRAST,
            `${preset.id} ${mode} ${adjustment.role}: ${color} on ${backdrop.id} at ${ratio.toFixed(2)}:1`
          );
        }
      }
    }
  }
});

// A disabled control's own label is exempt from WCAG 1.4.3; its floor on a menu, at the opacity it is drawn at.
const DISABLED = 0.6;
const DISABLED_CONTRAST = 2.5;

// theme-contrast-audit.slow.test.mjs holds the inks and surfaces of this arithmetic to what Chrome paints.
test('every ink reads at 4.5:1 on every surface it is drawn on, fitted or not, under every preset and sparse import', () => {
  const short = [];
  let read = 0;
  for (const { name, source } of [
    ...THEME_PRESETS,
    ...SPARSE_THEMES.map((theme) => ({ name: theme.name, source: JSON.stringify(theme) })),
  ]) {
    const { theme } = parseThemeFile(source);
    for (const mode of ['dark', 'light']) {
      const tokens = Object.fromEntries(
        themeTokens(resolveTheme(theme, mode)).map(({ token, value }) => [token, value])
      );
      const hold = (what, ratio, floor) => {
        read += 1;
        if (ratio < floor) short.push(`${name} ${mode} ${what} at ${ratio.toFixed(2)}:1`);
      };
      for (const ink of GUARDED_INKS) {
        const color = inkColor(ink, tokens, mode);
        // Bold that takes the ink around it is that ink's to read.
        if (color === null) continue;
        for (const backdrop of inkBackdrops(ink, tokens, mode))
          hold(`${ink} ${color} on ${backdrop.id} ${backdrop.color}`, drawnContrast(color, backdrop), TEXT_CONTRAST);
      }
      const menu = readingSurfaceColors(tokens, mode).get('menu');
      const label = blend(inkColor('text', tokens, mode).slice(0, 7), menu, DISABLED);
      hold(`a disabled label on ${menu}`, contrastRatio(label, menu), DISABLED_CONTRAST);
    }
  }
  assert.deepEqual(short, []);
  assert.ok(read > (THEME_PRESETS.length + SPARSE_THEMES.length) * 2 * GUARDED_INKS.length, `${read} pairs read`);
});

test('muted text stays visibly quieter than body text: body holds 1.25 times muted contrast on the canvas', () => {
  for (const preset of THEME_PRESETS) {
    const { theme } = parseThemeFile(preset.source);
    for (const mode of ['dark', 'light']) {
      const { colors } = resolveTheme(theme, mode);
      const on = (ink) => contrastRatio(ink.slice(0, 7), colors.background);
      assert.ok(on(colors.text) >= 1.24 * on(colors['text-muted']), `${preset.id} ${mode}`);
    }
  }
});

test('no status wash is thinned to nothing: an error notice and a deletion count keep a plate of their own', () => {
  for (const preset of THEME_PRESETS) {
    const { theme } = parseThemeFile(preset.source);
    for (const mode of ['dark', 'light']) {
      const resolved = resolveTheme(theme, mode);
      const tokens = Object.fromEntries(themeTokens(resolved).map(({ token, value }) => [token, value]));
      const surfaces = readingSurfaceColors(tokens, mode);
      for (const id of ['notice-warn', 'notice-error', 'diff-removed', 'diff-added', 'danger-button']) {
        assert.notEqual(surfaces.get(id), surfaces.get('canvas'), `${preset.id} ${mode} ${id}`);
      }
    }
  }
});

test('the resolver reads the built-in sentinel, presets and imports, and a same-named import shadows nothing', () => {
  const imported = [
    { id: 'theme-a', name: 'Tidewater', source: '{"name":"Tidewater","roles":{"text":"#ffffff"}}' },
    { id: 'preset:tidewater', name: 'Forged', source: '{"name":"Forged"}' },
  ];
  assert.equal(findColorTheme(BUILTIN_THEME_ID, imported), null);
  assert.equal(findColorTheme(null, imported), null);
  assert.equal(findColorTheme('', imported), null);
  assert.equal(findColorTheme('preset:missing', imported), null);
  assert.equal(findColorTheme('theme-missing', imported), null);
  assert.equal(
    findColorTheme('preset:tidewater', imported),
    THEME_PRESETS[0],
    'the preset namespace is never an import'
  );
  assert.deepEqual(findColorTheme('theme-a', imported), { ...imported[0], preset: false });
  assert.ok(isPresetThemeId('preset:basalt'));
  assert.ok(!isPresetThemeId('theme-a') && !isPresetThemeId(BUILTIN_THEME_ID) && !isPresetThemeId(null));
  assert.deepEqual(
    themeCatalog(imported.slice(0, 1)).map((entry) => [entry.id, entry.preset]),
    [...THEME_PRESETS.map((entry) => [entry.id, true]), ['theme-a', false]]
  );
});
