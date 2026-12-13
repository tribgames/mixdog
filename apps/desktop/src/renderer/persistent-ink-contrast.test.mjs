// Persistent reasoning's mark reads at 4.5:1: without a skin its ink is fitted to every reading surface it is
// drawn on, as the other inks are; under a skin it sits on its own chip, a fixed pair that holds by itself.
import assert from 'node:assert/strict';
import { readdirSync, readFileSync, statSync } from 'node:fs';
import test from 'node:test';
import { contrastRatio, PERSISTENT_TONES, TEXT_CONTRAST } from './skin-color.ts';
import { inkBackdrops } from './appearance/reading-surfaces.ts';
import { BUILTIN_ROLES, parseThemeFile, resolveTheme, THEME_SCHEMA_URL } from './appearance/theme-file.ts';
import { roleTokenValues, themeTokens } from './appearance/theme-tokens.ts';
import { THEME_PRESETS } from './appearance/theme-presets.ts';

const read = (name) => readFileSync(new URL(name, import.meta.url), 'utf8');
const tokensCss = read('./desktop/01-tokens.css');
const tone = (token) => {
  const values = [...tokensCss.matchAll(new RegExp(`${token}:\\s*(#[0-9a-f]{6});`, 'gi'))].map((match) => match[1]);
  assert.equal(values.length, 1, token);
  return values[0];
};

/** The chip rule in 33-skin.css: its selector and declarations. */
function chipRule() {
  const sheet = read('./desktop/33-skin.css');
  const at = sheet.indexOf('background: var(--mx-persistent-chip);');
  assert.ok(at > 0, '33-skin.css paints the chip');
  const open = sheet.lastIndexOf('{', at);
  const selector = sheet
    .slice(sheet.lastIndexOf('}', open) + 1, open)
    .replace(/\/\*[\s\S]*?\*\//g, '')
    .trim();
  const body = sheet.slice(open + 1, sheet.indexOf('}', at));
  const declarations = Object.fromEntries(
    [...body.matchAll(/([\w-]+):\s*([^;]+);/g)].map((match) => [match[1], match[2].trim()])
  );
  return { selector, declarations };
}

test('the chip holds 4.5:1 by itself in both appearances, and the tokens map it per appearance', () => {
  for (const mode of ['dark', 'light']) {
    const fill = tone(`--mx-tone-${mode}-persistent-chip`);
    const ink = tone(`--mx-tone-${mode}-persistent-chip-ink`);
    const ratio = contrastRatio(ink, fill);
    assert.ok(ratio >= TEXT_CONTRAST, `${mode}: ${ink} on ${fill} at ${ratio.toFixed(2)}:1`);
    assert.match(tokensCss, new RegExp(`--mx-persistent-chip: var\\(--mx-tone-${mode}-persistent-chip\\);`));
    assert.match(tokensCss, new RegExp(`--mx-persistent-chip-ink: var\\(--mx-tone-${mode}-persistent-chip-ink\\);`));
  }
});

test('under any skin the chip is an opaque plate that takes no room: no height, its padding taken back', () => {
  const { selector, declarations } = chipRule();
  // Only the skin's presence: no plate, picture, appearance, phone or surface narrows it.
  assert.equal(selector, 'html[data-mixdog-skin] :is(.persistent-label, .live-activity-persistent)');
  assert.equal(declarations.background, 'var(--mx-persistent-chip)');
  assert.equal(declarations.color, 'var(--mx-persistent-chip-ink)');
  assert.equal(declarations['margin-inline'], `-${declarations['padding-inline']}`);
  for (const property of ['padding', 'padding-block', 'padding-top', 'padding-bottom', 'height', 'border', 'opacity']) {
    assert.equal(declarations[property], undefined, property);
  }
  // No other stylesheet styles the mark, so no surface, phone or skin rule repaints it.
  const sheets = [];
  const walk = (dir) => {
    for (const name of readdirSync(dir)) {
      const path = `${dir}/${name}`;
      if (statSync(path).isDirectory()) walk(path);
      else if (name.endsWith('.css')) sheets.push(path);
    }
  };
  walk(new URL('.', import.meta.url).pathname.replace(/^\/([A-Za-z]:)/, '$1').replace(/\/$/, ''));
  const naming = sheets
    .filter((path) => /persistent-label|live-activity-persistent|persistent-option/.test(readFileSync(path, 'utf8')))
    .map((path) => path.split('/renderer/')[1])
    .sort();
  assert.deepEqual(naming, ['desktop/14-live-activity.css', 'desktop/23-route-editor.css', 'desktop/33-skin.css']);
});

/** The plain ink a look paints, and the reading surfaces it is drawn on. */
function plainInk(resolved) {
  const painted = themeTokens(resolved).find((entry) => entry.token === '--mx-persistent');
  if (painted) assert.equal(painted.owner, 'skin', 'the plain ink is the look without a skin');
  const ink = painted?.value ?? PERSISTENT_TONES[resolved.mode];
  const backdrops = inkBackdrops('persistent', roleTokenValues(resolved.colors), resolved.mode);
  assert.ok(backdrops.length >= 10, 'every reading surface Persistent is drawn on');
  return { ink, backdrops };
}

const shortfalls = (ink, backdrops) =>
  backdrops
    .filter(({ color }) => contrastRatio(ink, color) < TEXT_CONTRAST)
    .map(({ id, color }) => `${ink} on ${id} ${color}: ${contrastRatio(ink, color).toFixed(2)}`);

test('without a skin: the default look holds on every reading surface, in both appearances', () => {
  for (const mode of ['dark', 'light']) {
    const backdrops = inkBackdrops('persistent', roleTokenValues(BUILTIN_ROLES[mode]), mode);
    assert.deepEqual(shortfalls(PERSISTENT_TONES[mode], backdrops), [], mode);
  }
});

test('without a skin: every shipped theme preset holds on every reading surface, in both appearances', () => {
  assert.ok(THEME_PRESETS.length > 0);
  for (const preset of THEME_PRESETS) {
    const parsed = parseThemeFile(preset.source);
    assert.ok(parsed.ok, preset.id);
    for (const mode of ['dark', 'light']) {
      const { ink, backdrops } = plainInk(resolveTheme(parsed.theme, mode));
      assert.deepEqual(shortfalls(ink, backdrops), [], `${preset.id} ${mode}`);
    }
  }
});

test('without a skin: an imported theme whose surfaces the tone falls short on has the ink fitted there', () => {
  const parsed = parseThemeFile(
    JSON.stringify({
      $schema: THEME_SCHEMA_URL,
      name: 'Violet dusk',
      roles: {
        background: { dark: '#3b3360', light: '#d9d0f5' },
        surface: { dark: '#463c70', light: '#cfc4f2' },
        hover: { dark: '#ffffff1f', light: '#2a1f5a1f' },
      },
    })
  );
  assert.ok(parsed.ok, JSON.stringify(parsed));
  for (const mode of ['dark', 'light']) {
    const { ink, backdrops } = plainInk(resolveTheme(parsed.theme, mode));
    assert.ok(shortfalls(PERSISTENT_TONES[mode], backdrops).length > 0, `${mode}: the tone alone falls short`);
    assert.deepEqual(shortfalls(ink, backdrops), [], mode);
  }
});
