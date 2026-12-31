// Theme files (Settings → Theme): the mixdog-theme/v1 format, read and
// checked without touching the DOM. The ROLES are the public contract; how a
// role lands on the app's --mx-* tokens is private to theme-tokens.ts.
import { contrastRatio, fitInk, TEXT_CONTRAST } from '../skin-color';
import {
  type Backdrop,
  drawnContrast,
  flatten,
  GUARDED_INKS,
  type Ink,
  INKS,
  inkBackdrops,
  inkColor,
  readingSurfaceColors,
  type Wash,
  WASHES,
} from './reading-surfaces';
import schema from './schema/mixdog-theme/v1.json';
import { paintedTokens } from './theme-tokens';

export type Appearance = 'dark' | 'light';

/** The schema shipped with the app; exported files point their `$schema` at it. */
export const THEME_SCHEMA_URL: string = schema.$id;

export const THEME_ROLES = [
  'background',
  'surface',
  'surface-raised',
  'sidebar',
  'text',
  'text-muted',
  'reply-bold',
  'border',
  'border-strong',
  'accent',
  'accent-fill',
  'accent-text',
  'link',
  'selection',
  'focus-ring',
  'hover',
  'selected',
  'danger',
  'warning',
  'success',
  'code-background',
  'code-text',
  'user-bubble',
  'scrollbar',
  'scrim',
  'terminal-background',
  'terminal-text',
] as const;
export type ThemeRole = (typeof THEME_ROLES)[number];

const ROLE_SET = new Set<string>(THEME_ROLES);

/** The built-in theme as role colors (desktop/01-tokens.css, both appearances). */
export const BUILTIN_ROLES: Readonly<Record<Appearance, Readonly<Record<ThemeRole, string>>>> = {
  dark: {
    background: '#111113',
    surface: '#222225',
    'surface-raised': '#2a2a2d',
    sidebar: '#18181b',
    text: '#e9e9e9',
    'text-muted': '#a8a8a8',
    'reply-bold': '#e9e9e9',
    border: '#ffffff20',
    'border-strong': '#ffffff3d',
    accent: '#5bb0ff',
    'accent-fill': '#1967d2',
    'accent-text': '#ffffff',
    link: '#5bb0ff',
    selection: '#5bb0ff52',
    'focus-ring': '#ffffff3d',
    hover: '#ffffff14',
    selected: '#ffffff1f',
    danger: '#ff6e69',
    warning: '#ffb52e',
    success: '#3ddc6e',
    'code-background': '#e9e9e90a',
    'code-text': '#e9e9e9',
    'user-bubble': '#1c1c1e',
    scrollbar: '#e9e9e93d',
    scrim: '#00000080',
    'terminal-background': '#121215',
    'terminal-text': '#e9e9e9',
  },
  light: {
    background: '#fcfcfc',
    surface: '#ffffff',
    'surface-raised': '#f3f3f3',
    sidebar: '#f7f7f7',
    text: '#222222',
    'text-muted': '#606060',
    'reply-bold': '#222222',
    border: '#14141426',
    'border-strong': '#1414144d',
    accent: '#0a5fd1',
    'accent-fill': '#1967d2',
    'accent-text': '#ffffff',
    link: '#0a5fd1',
    selection: '#0a5fd152',
    'focus-ring': '#1414144d',
    hover: '#77777717',
    selected: '#7777772b',
    danger: '#c8201f',
    warning: '#a35200',
    success: '#077528',
    'code-background': '#2222220a',
    'code-text': '#222222',
    'user-bubble': '#f1f1f1',
    scrollbar: '#2222223d',
    scrim: '#14141480',
    'terminal-background': '#121215',
    'terminal-text': '#e9e9e9',
  },
};

/** An optional role the theme leaves out takes its sibling's color (when the
    theme sets that one) before the built-in color. */
const ROLE_FALLBACK: Partial<Record<ThemeRole, ThemeRole>> = {
  'accent-fill': 'accent',
  link: 'accent',
  'code-text': 'text',
  'focus-ring': 'border-strong',
};

export type ThemeProblemCode =
  | 'json'
  | 'shape'
  | 'section'
  | 'version'
  | 'name'
  | 'appearance'
  | 'color'
  | 'reference'
  | 'cycle'
  | 'pair'
  | 'unknown-keys';
export type ThemeProblem = { code: ThemeProblemCode; detail?: string };

export type ParsedTheme = {
  name: string;
  /** Declared by a single-appearance theme; absent = follows the app. */
  appearance?: Appearance;
  roles: Partial<Record<ThemeRole, Partial<Record<Appearance, string>>>>;
};

export type ThemeParseResult =
  { ok: true; theme: ParsedTheme; warnings: ThemeProblem[] } | { ok: false; error: ThemeProblem };

const TOP_KEYS = new Set(['$schema', 'name', 'appearance', 'defs', 'roles']);
const DEF_NAME = /^[A-Za-z_][A-Za-z0-9_.-]*$/;
const NAME_MAX = 64;

function isRecord(value: unknown): value is Record<string, unknown> {
  return Boolean(value) && typeof value === 'object' && !Array.isArray(value);
}

/** #rgb / #rrggbb / #rrggbbaa → lowercase #rrggbb(aa); an opaque alpha is dropped. */
export function normalizeHex(value: string): string | null {
  const match = /^#([0-9a-f]{3}|[0-9a-f]{6}|[0-9a-f]{8})$/i.exec(value.trim());
  if (!match) return null;
  let hex = match[1].toLowerCase();
  if (hex.length === 3) hex = [...hex].map((c) => c + c).join('');
  if (hex.length === 8 && hex.endsWith('ff')) hex = hex.slice(0, 6);
  return `#${hex}`;
}

/** Read a theme file. Unknown keys are warnings; anything that would paint a
    wrong color (bad hex, dangling or looping defs) rejects the whole file. */
export function parseThemeFile(text: string): ThemeParseResult {
  const fail = (code: ThemeProblemCode, detail?: string): ThemeParseResult => ({
    ok: false,
    error: detail === undefined ? { code } : { code, detail },
  });
  let data: unknown;
  try {
    data = JSON.parse(text);
  } catch {
    return fail('json');
  }
  if (!isRecord(data)) return fail('shape');
  const unknown = Object.keys(data).filter((key) => !TOP_KEYS.has(key));

  if (data.$schema !== undefined) {
    const match = typeof data.$schema === 'string' ? /mixdog-theme\/v(\d+)(?:\.json)?$/.exec(data.$schema) : null;
    if (match?.[1] !== '1') return fail('version', String(data.$schema));
  }
  const name = typeof data.name === 'string' ? data.name.trim() : '';
  if (!name || name.length > NAME_MAX) return fail('name');
  if (data.appearance !== undefined && data.appearance !== 'dark' && data.appearance !== 'light') {
    return fail('appearance');
  }
  const defs = data.defs ?? {};
  if (!isRecord(defs)) return fail('section', 'defs');
  const rolesInput = data.roles ?? {};
  if (!isRecord(rolesInput)) return fail('section', 'roles');

  const resolvedDefs = new Map<string, string>();
  const resolve = (value: unknown, path: string, trail: string[]): string | ThemeProblem => {
    if (typeof value !== 'string') return { code: 'color', detail: path };
    const hex = normalizeHex(value);
    if (hex) return hex;
    if (!DEF_NAME.test(value)) return { code: 'color', detail: path };
    if (!Object.hasOwn(defs, value)) return { code: 'reference', detail: path };
    if (trail.includes(value)) return { code: 'cycle', detail: [...trail, value].join(' → ') };
    const known = resolvedDefs.get(value);
    if (known) return known;
    const result = resolve(defs[value], `defs.${value}`, [...trail, value]);
    if (typeof result === 'string') resolvedDefs.set(value, result);
    return result;
  };
  for (const key of Object.keys(defs)) {
    if (!DEF_NAME.test(key)) return fail('reference', `defs.${key}`);
    const result = resolve(defs[key], `defs.${key}`, [key]);
    if (typeof result !== 'string') return { ok: false, error: result };
  }

  const roles: ParsedTheme['roles'] = {};
  for (const [role, value] of Object.entries(rolesInput)) {
    if (!ROLE_SET.has(role)) {
      unknown.push(`roles.${role}`);
      continue;
    }
    const pair: Partial<Record<Appearance, string>> = {};
    if (isRecord(value)) {
      for (const [side, color] of Object.entries(value)) {
        if (side !== 'dark' && side !== 'light') {
          unknown.push(`roles.${role}.${side}`);
          continue;
        }
        const result = resolve(color, `roles.${role}.${side}`, []);
        if (typeof result !== 'string') return { ok: false, error: result };
        pair[side] = result;
      }
      if (!pair.dark && !pair.light) return fail('pair', `roles.${role}`);
    } else {
      const result = resolve(value, `roles.${role}`, []);
      if (typeof result !== 'string') return { ok: false, error: result };
      pair.dark = result;
      pair.light = result;
    }
    roles[role as ThemeRole] = pair;
  }
  const theme: ParsedTheme = { name, roles };
  if (data.appearance) theme.appearance = data.appearance;
  return {
    ok: true,
    theme,
    warnings: unknown.length ? [{ code: 'unknown-keys', detail: unknown.join(', ') }] : [],
  };
}

/** `role`: the ink fitted (a theme role, or an ink no role names: reading-surfaces.ts INKS), with its colours; or a
    wash thinned under its ink (reading-surfaces.ts WASHES), with its weights. `against`: the reading surfaces
    (reading-surfaces.ts ids) the fitted ink holds 4.5:1 on. */
export type ThemeAdjustment = { role: Ink | Wash; from: string; to: string; against: readonly string[] };

export type ResolvedTheme = {
  mode: Appearance;
  /** Every role's color in effect (theme, sibling fallback, else built-in). */
  colors: Record<ThemeRole, string>;
  /** Roles the theme decides (set, inherited from a set sibling, or adjusted):
      only these are painted; the rest stay on the built-in CSS. */
  supplied: Set<ThemeRole>;
  /** Inks no role names that the guard fitted, and washes it thinned: token → value. */
  derived: Record<string, string>;
  adjustments: ThemeAdjustment[];
};

/** The guard's target over 4.5:1: the browser composites a mixed plate in 8 bits and dithers a gradient wash, which
    together move a channel by up to two steps from the exact mix (measured on stacked hover and press washes); on the
    darkest plates a step is 1% of the contrast. */
export const GUARD_CONTRAST = TEXT_CONTRAST * 1.02;

/** Body text keeps at least this many times muted text's contrast on the canvas, so muted stays visibly the quieter
    of the two once the guard has had to lift it to its floor. */
const HIERARCHY = 1.25;

/** The least share of its ink, in percent, a wash tinted with that ink keeps: below it the status cue is gone. */
const TINT_FLOOR = 10;

/** How far apart two #rrggbb colours are, in sRGB steps. */
function distance(a: string, b: string): number {
  const channels = (hex: string) => [1, 3, 5].map((at) => Number.parseInt(hex.slice(at, at + 2), 16));
  const [x, y] = [channels(a), channels(b)];
  return Math.hypot(x[0] - y[0], x[1] - y[1], x[2] - y[2]);
}

const reads = (ink: string, backdrops: readonly Backdrop[]) =>
  backdrops.every((backdrop) => drawnContrast(ink, backdrop) >= GUARD_CONTRAST);

/** An opaque ink fitted to read on every backdrop as drawn: a veiled plate dims its ink with it, so the target is
    raised until the veiled reading holds as well. */
function fit(ink: string, backdrops: readonly Backdrop[]): string {
  let fitted = ink.slice(0, 7);
  const colors = backdrops.map((backdrop) => backdrop.color);
  for (let target = GUARD_CONTRAST; target <= 21 && !reads(fitted, backdrops); target += 0.05) {
    fitted = fitInk(ink.slice(0, 7), colors, target);
    // No lightness reached this target, so none reaches a higher one: fitInk gives this same fallback for every target
    // left.
    if (colors.some((color) => contrastRatio(fitted, color) < target)) break;
  }
  return fitted;
}

/** An ink as the stylesheet draws it under these tokens, nudged until it reads on every surface it stands on. */
export function fittedInk(ink: Ink, tokens: Readonly<Record<string, string>>, mode: Appearance): string {
  const color = inkColor(ink, tokens, mode) as string;
  const backdrops = inkBackdrops(ink, tokens, mode);
  return reads(color, backdrops) ? color : fit(color, backdrops);
}

/** A theme's colors for one appearance (a single-appearance theme always uses
    its own), then the readability guard: every ink, on every surface it is
    drawn on as the stylesheets compose it under this theme, is nudged to
    4.5:1 and reported. A theme that sets anything is guarded whole: the
    built-in look's own scoped fixes (agent-chat.css) step aside under it. */
export function resolveTheme(theme: ParsedTheme, appMode: Appearance): ResolvedTheme {
  const mode = theme.appearance ?? appMode;
  const builtin = BUILTIN_ROLES[mode];
  const colors = { ...builtin } as Record<ThemeRole, string>;
  const supplied = new Set<ThemeRole>();
  const derived: Record<string, string> = {};
  for (const role of THEME_ROLES) {
    const own = theme.roles[role]?.[mode];
    if (own) {
      colors[role] = own;
      supplied.add(role);
    }
  }
  for (const [role, sibling] of Object.entries(ROLE_FALLBACK) as Array<[ThemeRole, ThemeRole]>) {
    if (supplied.has(role) || !supplied.has(sibling)) continue;
    colors[role] = colors[sibling];
    supplied.add(role);
  }
  const painted = () =>
    Object.fromEntries(paintedTokens(colors, supplied, derived).map(({ token, value }) => [token, value]));
  const published = { ...colors };
  const adjustments: ThemeAdjustment[] = [];
  const adjusted = (role: ThemeAdjustment['role'], from: string, to: string, against: readonly string[]) => {
    const earlier = adjustments.find((entry) => entry.role === role);
    if (earlier) Object.assign(earlier, { to, against });
    else adjustments.push({ role, from, to, against });
  };
  const washed = new Set(WASHES.flatMap((wash) => wash.surfaces));
  const guardInks = () => {
    for (const ink of GUARDED_INKS) {
      const read = () => {
        const tokens = painted();
        return {
          color: inkColor(ink, tokens, mode),
          backdrops: inkBackdrops(ink, tokens, mode).filter((entry) => !washed.has(entry.id)),
        };
      };
      let current = read();
      // Unset, reply-bold is the ink it sits in (currentColor), guarded as that ink.
      if (current.color === null || reads(current.color, current.backdrops)) continue;
      const from = current.color;
      const { role, token } = INKS[ink];
      // A surface mixed from the ink itself (the user bubble takes 5% of the text) moves as the ink is fitted, so the
      // fit is repeated against the moved surface until it holds.
      for (let pass = 0; pass < 3 && !reads(current.color as string, current.backdrops); pass += 1) {
        const fitted = fit(current.color as string, current.backdrops);
        if (role) {
          colors[role] = fitted;
          supplied.add(role);
        } else derived[token as string] = fitted;
        current = read();
      }
      adjusted(
        ink,
        from,
        current.color as string,
        current.backdrops.map((entry) => entry.id)
      );
    }
  };
  // Muted text kept quieter than body text: when muted has risen to its floor, body text is lifted away from the
  // canvas until it holds HIERARCHY times muted's contrast there (muted is never lowered below its floor), and the
  // inks read on surfaces mixed from the text are guarded again. Only a palette that ranks them so is held to it.
  const ranked =
    contrastRatio(flatten(published['text-muted'], published.background), published.background) <
    contrastRatio(flatten(published.text, published.background), published.background);
  const liftText = () => {
    const canvas = { id: 'canvas', color: readingSurfaceColors(painted(), mode).get('canvas') as string };
    const text = inkColor('text', painted(), mode) as string;
    const needed = HIERARCHY * drawnContrast(inkColor('text-muted', painted(), mode) as string, canvas);
    if (!ranked || drawnContrast(text, canvas) >= needed) return false;
    const lifted = fitInk(text.slice(0, 7), [canvas.color], needed);
    if (lifted === text) return false;
    colors.text = lifted;
    supplied.add('text');
    adjusted('text', text, lifted, ['canvas']);
    return true;
  };
  guardInks();
  for (let round = 0; round < 3 && liftText(); round += 1) guardInks();
  // A wash tinted with its own ink (a warning notice's card, a changed-line count's chip) cannot be read by fitting
  // that ink against it alone: a brighter ink tints a brighter wash. The wash is held at a share of its tint while the
  // ink is fitted against it, and the share kept is the one whose larger change (the ink's or a wash's, in sRGB steps)
  // is smallest: at share 0 a wash is the plate the ink was already fitted on, so a share holds.
  for (const ink of new Set(WASHES.map((wash) => wash.ink))) {
    const washes = WASHES.filter((wash) => wash.ink === ink);
    const backdrops = () => inkBackdrops(ink, painted(), mode);
    const on = (ids: readonly string[]) => backdrops().filter((entry) => ids.includes(entry.id));
    const current = inkColor(ink, painted(), mode) as string;
    const short = washes.filter((wash) => !reads(current, on(wash.surfaces)));
    if (!short.length) continue;
    const canvas = readingSurfaceColors(painted(), mode).get('canvas') as string;
    const others = backdrops().filter((entry) => !washed.has(entry.id));
    const original = new Map(backdrops().map((entry) => [entry.id, entry.color]));
    const shortSurfaces = short.flatMap((wash) => wash.surfaces);
    const hold = (share: number) => {
      for (const wash of washes) {
        const kept = short.includes(wash) ? share : 100;
        derived[`--mx-${wash.name}`] =
          wash.under === 'background'
            ? `color-mix(in srgb, ${original.get(wash.surfaces[0])} ${kept}%, ${colors.background})`
            : `color-mix(in srgb, ${current} ${(wash.weight * kept) / 100}%, transparent)`;
      }
    };
    let best = { share: 100, fitted: current, cost: Number.POSITIVE_INFINITY };
    for (let share = 100; share >= 0; share -= 5) {
      hold(share);
      const all = [...others, ...on(shortSurfaces)];
      const fitted = reads(current, all) ? current : fit(current, all);
      const plates = new Map(backdrops().map((entry) => [entry.id, entry.color]));
      const cost = Math.max(
        distance(flatten(current, canvas), flatten(fitted, canvas)),
        ...shortSurfaces.map((id) => distance(original.get(id) as string, plates.get(id) as string))
      );
      if (cost < best.cost) best = { share, fitted, cost };
    }
    hold(best.share);
    // A wash is never thinned past its cue: one left with less than TINT_FLOOR% of its ink instead keeps TINT_FLOOR% of
    // the ink as published, over its plate moved away from the ink (darkened under a light ink, lightened under a dark
    // one) by the least, in 5% steps, at which the fitted ink reads there. Where no shade does (a black canvas cannot
    // darken), the shade needing the smallest further move of the ink is kept and the ink fitted on it.
    const faded = short.filter((wash) => (wash.weight * best.share) / 100 < TINT_FLOOR);
    if (faded.length) {
      const tint = flatten(published[INKS[ink].role as ThemeRole], colors.background);
      const away =
        contrastRatio(best.fitted, '#000000') > contrastRatio(best.fitted, '#ffffff') ? '0 0 0' : '255 255 255';
      const paint = (shade: number) => {
        for (const wash of faded) {
          derived[`--mx-${wash.name}`] =
            wash.under === 'background'
              ? `color-mix(in srgb, ${tint} ${TINT_FLOOR}%, color-mix(in srgb, ${colors.background} ${100 - shade}%, rgb(${away})))`
              : `color-mix(in srgb, ${tint} ${TINT_FLOOR}%, rgb(${away} / ${shade}%))`;
        }
      };
      let chosen = { shade: 0, fitted: best.fitted, cost: Number.POSITIVE_INFINITY };
      for (let shade = 0; shade <= 100 && chosen.cost > 0; shade += 5) {
        paint(shade);
        const all = [...others, ...on(shortSurfaces)];
        const fitted = reads(best.fitted, all) ? best.fitted : fit(best.fitted, all);
        const cost = distance(flatten(best.fitted, canvas), flatten(fitted, canvas));
        if (cost < chosen.cost) chosen = { shade, fitted, cost };
      }
      paint(chosen.shade);
      best.fitted = chosen.fitted;
    }
    if (best.fitted !== current) {
      colors[INKS[ink].role as ThemeRole] = best.fitted;
      supplied.add(INKS[ink].role as ThemeRole);
      adjusted(ink, current, best.fitted, [...others.map((entry) => entry.id), ...shortSurfaces]);
    }
    if (best.share < 100) {
      for (const wash of short) {
        const [first] = wash.surfaces;
        adjusted(wash.name, original.get(first) as string, on([first])[0].color, wash.surfaces);
      }
    }
  }
  return { mode, colors, supplied, derived, adjustments };
}

/** A starter file: the built-in theme as {dark, light} pairs, pointing at the schema. */
export function builtinThemeFile(name = 'Mixdog'): string {
  const roles = Object.fromEntries(
    THEME_ROLES.map((role) => [role, { dark: BUILTIN_ROLES.dark[role], light: BUILTIN_ROLES.light[role] }])
  );
  return `${JSON.stringify({ $schema: THEME_SCHEMA_URL, name, defs: {}, roles }, null, 2)}\n`;
}

/** File name for an exported theme. */
export function themeFileName(name: string): string {
  const slug = name
    .toLowerCase()
    .replace(/[^\p{L}\p{N}]+/gu, '-')
    .replace(/^-+|-+$/g, '');
  return `${slug || 'theme'}.mixdog-theme.json`;
}
