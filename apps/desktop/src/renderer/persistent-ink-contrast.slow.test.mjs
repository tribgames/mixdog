// Persistent reasoning's mark reads at 4.5:1: without a skin its ink is fitted to every reading surface it is
// drawn on, as the other inks are; under a skin it sits on its own chip, a fixed pair that holds by itself.
import assert from 'node:assert/strict';
import test from 'node:test';
import { contrastRatio, PERSISTENT_TONES, TEXT_CONTRAST } from './skin-color.ts';
import { inkBackdrops } from './appearance/reading-surfaces.ts';
import { BUILTIN_ROLES, parseThemeFile, resolveTheme, THEME_SCHEMA_URL } from './appearance/theme-file.ts';
import { roleTokenValues, themeTokens } from './appearance/theme-tokens.ts';
import { THEME_PRESETS } from './appearance/theme-presets.ts';
import { SKIN_MANIFEST } from './skin-manifest.ts';
import { appStyles } from './test-support/app-styles.mjs';
import { freshPage } from './test-support/shared-chrome.mjs';

/** Every place the mark is drawn, with the classes its components give it (persistent-effort.test.mjs renders them). */
const MARKS = `
  <button class="model-trigger" data-mark="picker button"><span class="persistent-label">Persistent</span></button>
  <div class="route-sheet-row" data-mark="effort row"><span class="route-sheet-value"><span class="persistent-label">Persistent</span></span></div>
  <div class="route-sheet-option persistent-option" role="menuitemradio" aria-checked="false" data-mark="effort option"><span class="persistent-label">Persistent</span></div>
  <div class="live-activity" data-mark="running mark"><span class="live-activity-persistent"><span class="persistent-glyph">∞</span></span></div>`;

/** The app's sheets in Chrome with the marks drawn; `paint` sets the appearance, the skin and the phone. */
async function marksPage(t) {
  const page = await freshPage(t);
  await page.setContent(
    `<!doctype html><html><head><style>${await appStyles()}</style></head><body>${MARKS}</body></html>`
  );
  return {
    paint: ({ mode, skin = null, phone = false }) =>
      page.evaluate(
        ({ mode, skin, phone }) => {
          const root = document.documentElement;
          root.dataset.mixdogTheme = mode;
          if (skin) root.dataset.mixdogSkin = skin;
          else delete root.dataset.mixdogSkin;
          root.toggleAttribute('data-mixdog-mobile-tabs', phone);
        },
        { mode, skin, phone }
      ),
    /** Each mark's painted ink and plate, and the boxes it and its holder take. */
    read: () =>
      page.evaluate(() =>
        [...document.querySelectorAll('[data-mark]')].map((holder) => {
          const mark = holder.querySelector('.persistent-label, .live-activity-persistent');
          const style = getComputedStyle(mark);
          const box = (node) => {
            const rect = node.getBoundingClientRect();
            return { left: rect.left, top: rect.top, width: rect.width, height: rect.height };
          };
          const content = document.createRange();
          content.selectNodeContents(mark);
          return {
            name: holder.dataset.mark,
            ink: style.color,
            plate: style.backgroundColor,
            mark: box(mark),
            content: box(content),
            holder: box(holder),
          };
        })
      ),
  };
}

const hex = (rgb) =>
  `#${rgb
    .match(/\d+(\.\d+)?/g)
    .slice(0, 3)
    .map((value) => Math.round(Number(value)).toString(16).padStart(2, '0'))
    .join('')}`;
const opaque = (rgb) => !/rgba\(.*,\s*(0(\.\d+)?)\)$/.test(rgb) || /,\s*1\)$/.test(rgb);

test('the chip holds 4.5:1 by itself in both appearances, and the tokens map it per appearance', async (t) => {
  const page = await marksPage(t);
  const plates = {};
  for (const mode of ['dark', 'light']) {
    await page.paint({ mode, skin: SKIN_MANIFEST[0].id });
    for (const { name, ink, plate } of await page.read()) {
      assert.ok(opaque(plate), `${mode} ${name}: an opaque plate (${plate})`);
      const ratio = contrastRatio(hex(ink), hex(plate));
      assert.ok(ratio >= TEXT_CONTRAST, `${mode} ${name}: ${ink} on ${plate} at ${ratio.toFixed(2)}:1`);
      plates[mode] ??= plate;
      assert.equal(plate, plates[mode], `${mode} ${name}: the one chip of the appearance`);
    }
  }
  assert.notEqual(plates.dark, plates.light, 'each appearance has its own chip');
});

test('under any skin the chip is an opaque plate that takes no room: no height, its padding taken back', async (t) => {
  const page = await marksPage(t);
  for (const mode of ['dark', 'light']) {
    for (const phone of [false, true]) {
      await page.paint({ mode, phone });
      const plain = await page.read();
      for (const { name, ink, plate } of plain) {
        assert.equal(plate, 'rgba(0, 0, 0, 0)', `${mode}: no chip without a skin (${name})`);
        assert.equal(hex(ink), PERSISTENT_TONES[mode], `${mode}: Persistent tone (${name})`);
      }
      // The same chip under every shipped skin: no plate, picture, phone or surface rule repaints the mark.
      let chip = null;
      for (const skin of SKIN_MANIFEST) {
        await page.paint({ mode, skin: skin.id, phone });
        for (const [index, marked] of (await page.read()).entries()) {
          const where = `${mode}${phone ? ' phone' : ''} ${skin.id} ${marked.name}`;
          chip ??= { ink: marked.ink, plate: marked.plate };
          assert.deepEqual({ ink: marked.ink, plate: marked.plate }, chip, where);
          const before = plain[index];
          // No room taken: the name stays where it was, and neither the mark nor its holder grows taller.
          assert.equal(marked.content.left, before.content.left, `${where}: its padding taken back`);
          assert.equal(marked.mark.height, before.mark.height, `${where}: no height`);
          assert.equal(marked.holder.height, before.holder.height, `${where}: its row keeps its height`);
        }
      }
    }
  }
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
