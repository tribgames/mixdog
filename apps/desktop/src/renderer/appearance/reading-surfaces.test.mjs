import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import { blend, contrastRatio } from '../skin-color';
import {
  GUARDED_INKS,
  INK_RULES,
  inkBackdrops,
  inkColor,
  READING_SURFACES,
  readingSurfaceColors,
  STYLESHEET_TOKENS,
  SURFACE_RULES,
} from './reading-surfaces';
import { parseThemeFile, resolveTheme } from './theme-file';
import { themeTokens } from './theme-tokens';

const css = (file) => readFileSync(new URL(`../${file}`, import.meta.url), 'utf8');

/** The declarations of every rule with exactly this selector in the stylesheet. */
function declarations(file, selector) {
  const sheet = css(file);
  const out = [];
  for (let at = sheet.indexOf(`${selector} {`); at >= 0; at = sheet.indexOf(`${selector} {`, at + 1)) {
    const before = sheet[at - 1];
    if (at > 0 && before !== '\n' && before !== '}') continue;
    const body = sheet.slice(sheet.indexOf('{', at) + 1, sheet.indexOf('}', at)).replace(/\/\*[\s\S]*?\*\//g, '');
    out.push(...body.split(';').map((line) => line.trim()));
  }
  return out;
}

// Source-text on purpose: the guard evaluates the stylesheets' own declarations from its copy of them, so the
// stylesheets are held to that copy; jsdom computes no color-mix() or custom-property cascade to compare against.
test('every surface, ink rule and root token the guard composes is still declared so in its stylesheet', () => {
  for (const { file, selector, property, value } of [...SURFACE_RULES, ...INK_RULES]) {
    assert.ok(
      declarations(file, selector).includes(`${property}: ${value}`),
      `${file} ${selector.replaceAll('\n', ' ')} no longer declares ${property}: ${value}`
    );
  }
  for (const { file, selector, tokens } of STYLESHEET_TOKENS) {
    const declared = declarations(file, selector);
    for (const [token, value] of Object.entries(tokens)) {
      assert.ok(declared.includes(`${token}: ${value}`), `${file} ${selector} no longer declares ${token}: ${value}`);
    }
  }
});

const imported = (roles) => {
  const result = parseThemeFile(JSON.stringify({ name: 'Imported', roles }));
  assert.ok(result.ok);
  return result.theme;
};
const painted = (resolved) => Object.fromEntries(themeTokens(resolved).map(({ token, value }) => [token, value]));

test('surfaces are composed as the CSS composes them for the theme: what it leaves out keeps the stylesheet', () => {
  // Only the background: the user bubble is still 5% of the ink over it, and the sent bubble a fifth accent over that.
  const resolved = resolveTheme(imported({ background: '#303030' }), 'dark');
  const surfaces = readingSurfaceColors(painted(resolved), 'dark');
  assert.equal(surfaces.get('canvas'), '#303030');
  const bubble = blend('#e9e9e9', '#303030', 0.05);
  assert.equal(surfaces.get('user-bubble'), bubble);
  assert.equal(surfaces.get('sent-bubble'), blend(resolved.colors.accent, bubble, 0.2));
  // The built-in user bubble would have hidden the shortfall of the muted ink there.
  const muted = resolved.adjustments.find((entry) => entry.role === 'text-muted');
  assert.ok(muted?.against.includes('sent-bubble'), JSON.stringify(resolved.adjustments));
});

test('a theme that sets anything is guarded whole: the built-in shortfalls it no longer has the scoped fixes for', () => {
  const resolved = resolveTheme(imported({ border: '#b8b0a0' }), 'light');
  assert.deepEqual(
    resolved.adjustments.map((entry) => `${entry.role} ${entry.from} → ${entry.to}`),
    [
      'text-muted #606060 → #585858',
      'link #0a5fd1 → #0a5bc7',
      'skill-mention #0a5fd1 → #084daa',
      'danger #c8201f → #b61d1c',
      'danger-bg #fdeaea → #fdefef',
      'diff-removed-fill #f2d0d0 → #f5dddd',
      'success #077528 → #066b25',
      'diff-added-fill #cbe1d2 → #d3e5d8',
    ]
  );
  assert.equal(painted(resolved)['--mx-skill-token-ink'], '#084daa');
});

// Source-text on purpose: the default look's scoped fixes are stylesheet text, held to what the guard fits for the
// built-in inks on the same surfaces.
test('the default light look paints the changed-line counts with the inks and washes the guard fits', () => {
  const { derived, colors } = resolveTheme(imported({ border: '#b8b0a0' }), 'light');
  const scoped = (tag) =>
    declarations(
      'desktop/13-tool-cards.css',
      `:root[data-mixdog-theme="light"]:not([data-mixdog-user-theme]):not([data-mixdog-skin]) .tool-diff-counts > ${tag}`
    );
  assert.ok(scoped('i').includes(`--mx-diff-added-fill: ${derived['--mx-diff-added-fill']}`));
  assert.ok(scoped('i').includes(`color: ${colors.success}`));
  assert.ok(scoped('em').includes(`--mx-diff-removed-fill: ${derived['--mx-diff-removed-fill']}`));
  assert.ok(scoped('em').includes(`color: ${colors.danger}`));
});

test('the default look paints the destructive button and the drop label with the danger ink and wash the guard fits', () => {
  const buttons = (mode) => `:root[data-mixdog-theme="${mode}"]:not([data-mixdog-user-theme]):not([data-mixdog-skin])
  :is(
    .schedules-dialog footer button.danger,
    .settings-confirm-dialog > footer button.danger,
    .settings-oauth-dialog > footer button.danger,
    .onboarding-dialog > footer button.danger,
    .mx-dialog > footer button.danger,
    .mx-button:is(.is-danger, .is-quiet-danger)
  )`;
  // A theme touching neither the danger ink nor its wash: the guard's fit for the stylesheet's own.
  for (const [mode, root, theme] of [
    ['dark', 'basic', imported({ 'reply-bold': '#ff9e3d' })],
    ['light', 'light', imported({ border: '#b8b0a0' })],
  ]) {
    const { derived, colors } = resolveTheme(theme, mode);
    const expected = [`--mx-danger: ${colors.danger}`, `--mx-danger-bg: ${derived['--mx-danger-bg']}`];
    const dialog = declarations('desktop/30-dialogs.css', buttons(root));
    for (const line of expected) assert.ok(dialog.includes(line), `${mode} dialog ${line}`);
    if (mode !== 'light') continue;
    const label = declarations(
      'desktop/19-studio.css',
      ':root[data-mixdog-theme="light"]:not([data-mixdog-user-theme]):not([data-mixdog-skin]) .studio-drag-say'
    );
    for (const line of expected) assert.ok(label.includes(line), `drop label ${line}`);
  }
});

test('no ink is fitted against a surface it is never drawn on: links and the accent stay off sent messages', () => {
  for (const id of ['user-bubble', 'sent-bubble', 'user-mention', 'sent-mention']) {
    const surface = READING_SURFACES.find((entry) => entry.id === id);
    assert.ok(!surface.inks.includes('link') && !surface.inks.includes('accent'), id);
  }
  // Persistent is drawn in the effort pane (the sheet and its hover plate), never on an agent bubble's hover.
  const persistent = READING_SURFACES.filter((entry) => entry.inks.includes('persistent')).map((entry) => entry.id);
  assert.ok(persistent.includes('menu-hover') && !persistent.includes('agent-bubble-hover'), persistent.join());
});

test('an imported theme ends with every ink at 4.5:1 on every surface it is drawn on, as the CSS composes them', () => {
  // Grey text that reads on its canvas but not on the accent-washed sent bubble, the agent bubble or code washes,
  // and status inks that fall short on the washes tinted with them.
  const theme = imported({
    background: '#1b1b1b',
    'surface-raised': '#3a3a3a',
    'user-bubble': '#2a2a2a',
    accent: '#ffd000',
    'text-muted': '#8c8c8c',
    link: '#5b8fe0',
    'code-background': '#2a2a2a',
    danger: '#d04040',
    warning: '#b08000',
    success: '#3c9a50',
  });
  const resolved = resolveTheme(theme, 'dark');
  const tokens = painted(resolved);
  for (const ink of GUARDED_INKS) {
    const color = inkColor(ink, tokens, 'dark');
    if (!color) continue;
    for (const { id, color: under } of inkBackdrops(ink, tokens, 'dark')) {
      const ratio = contrastRatio(color.slice(0, 7), under);
      assert.ok(ratio >= 4.5, `${ink} ${color} on ${id} ${under}: ${ratio.toFixed(2)}`);
    }
  }
  // Each wash that fell short is either held while its ink moved or thinned under it, and reported.
  const roles = resolved.adjustments.map((entry) => entry.role);
  assert.ok(
    ['danger', 'danger-bg', 'diff-removed-fill'].some((role) => roles.includes(role)),
    roles.join()
  );
});
