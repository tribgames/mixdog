import { safeLocalStorage } from '../local-storage';

export type FontSettings = {
  /** UI family; '' = the built-in stack. */
  ui: string;
  /** Code (mono) family; '' = the built-in stack. */
  mono: string;
  /** Base UI text size in px (--mx-font-ui); the whole type ramp scales with it. */
  uiSize: number;
  /** Code text size in px at the default UI size. */
  codeSize: number;
  ligatures: boolean;
};

export const UI_SIZE_RANGE = { min: 12, max: 21, step: 0.5 } as const;
export const CODE_SIZE_RANGE = { min: 10, max: 20 } as const;
const BASE_UI_SIZE = 14;
const BASE_CODE_SIZE = 13;
export const DEFAULT_FONT_SETTINGS: Readonly<FontSettings> = {
  ui: '',
  mono: '',
  uiSize: BASE_UI_SIZE,
  codeSize: BASE_CODE_SIZE,
  ligatures: true,
};

export const FONTS_KEY = 'mixdog.desktop.fonts.v1';
const CHANGE_EVENT = 'mixdog:fonts-changed';
const FAMILY_MAX = 64;
/** CSS generic and wide keywords: quoted they name no real font, so they are refused. */
const RESERVED = new Set([
  'serif',
  'sans-serif',
  'monospace',
  'cursive',
  'fantasy',
  'system-ui',
  'ui-serif',
  'ui-sans-serif',
  'ui-monospace',
  'ui-rounded',
  'math',
  'emoji',
  'fangsong',
  'inherit',
  'initial',
  'unset',
  'revert',
  'revert-layer',
  'default',
]);

/** A family name safe to quote into CSS, or '' when it is not one: letters
    (any script), digits, spaces and - _ . & + ' only, at most 64 characters.
    Quotes around the name are dropped; anything that could close the string
    or the declaration (" \ ; { } ( ) < > , control characters) is refused. */
export function sanitizeFontFamily(raw: unknown): string {
  if (typeof raw !== 'string') return '';
  const name = raw
    .normalize('NFC')
    .replace(/^[\s"']+|[\s"']+$/g, '')
    .replace(/\s+/g, ' ');
  if (!name || name.length > FAMILY_MAX) return '';
  if (!/^[\p{L}\p{M}\p{N} _\-.&+']+$/u.test(name)) return '';
  return RESERVED.has(name.toLowerCase()) ? '' : name;
}

/** The value of --mx-font-ui-user / --mx-font-mono-user: the quoted family
    and the comma the built-in stack continues after; '' for no family. */
export function userFontPrefix(family: string): string {
  const name = sanitizeFontFamily(family);
  return name ? `"${name}",` : '';
}

function clampUiSize(value: unknown): number {
  const number = typeof value === 'number' && Number.isFinite(value) ? value : BASE_UI_SIZE;
  const stepped = Math.round(number / UI_SIZE_RANGE.step) * UI_SIZE_RANGE.step;
  return Math.min(UI_SIZE_RANGE.max, Math.max(UI_SIZE_RANGE.min, stepped));
}

function clampCodeSize(value: unknown): number {
  const number = typeof value === 'number' && Number.isFinite(value) ? Math.round(value) : BASE_CODE_SIZE;
  return Math.min(CODE_SIZE_RANGE.max, Math.max(CODE_SIZE_RANGE.min, number));
}

/** Any stored or requested value, made valid (bad parts take their default). */
export function normalizeFontSettings(input: Partial<Record<keyof FontSettings, unknown>> | null): FontSettings {
  return {
    ui: sanitizeFontFamily(input?.ui),
    mono: sanitizeFontFamily(input?.mono),
    uiSize: clampUiSize(input?.uiSize),
    codeSize: clampCodeSize(input?.codeSize),
    ligatures: input?.ligatures !== false,
  };
}

export function getFontSettings(): FontSettings {
  try {
    const stored = JSON.parse(safeLocalStorage()?.getItem(FONTS_KEY) || 'null');
    // Through 1.5.9 the UI size was stored as `uiScale`, a multiple of the base size.
    const legacy = typeof stored?.uiScale === 'number' ? { uiSize: stored.uiScale * BASE_UI_SIZE } : null;
    return normalizeFontSettings({ ...legacy, ...stored });
  } catch {
    return { ...DEFAULT_FONT_SETTINGS };
  }
}

/** Paint the settings on <html>. Defaults clear their property, so the
    stylesheet's own values apply untouched. */
export function applyFontSettings(settings: FontSettings = getFontSettings()): void {
  const root = document.documentElement;
  const set = (name: string, value: string) => {
    if (value) root.style.setProperty(name, value);
    else root.style.removeProperty(name);
  };
  const ratio = (size: number, base: number) => (size === base ? '' : String(Math.round((size / base) * 1e4) / 1e4));
  set('--mx-font-ui-user', userFontPrefix(settings.ui));
  set('--mx-font-mono-user', userFontPrefix(settings.mono));
  set('--mx-ui-scale', ratio(settings.uiSize, BASE_UI_SIZE));
  set('--mx-code-scale', ratio(settings.codeSize, BASE_CODE_SIZE));
  if (settings.ligatures) delete root.dataset.mixdogMonoLigatures;
  else root.dataset.mixdogMonoLigatures = 'off';
}

/** Paints the stored settings and tells the pickers. */
export function takeStoredFontSettings(): void {
  applyFontSettings();
  window.dispatchEvent(new window.Event(CHANGE_EVENT));
}

export function setFontSettings(patch: Partial<FontSettings>): FontSettings {
  const next = normalizeFontSettings({ ...getFontSettings(), ...patch });
  safeLocalStorage()?.setItem(FONTS_KEY, JSON.stringify(next));
  applyFontSettings(next);
  window.dispatchEvent(new window.Event(CHANGE_EVENT));
  return next;
}

/** The Ctrl/⌘ + = / - / 0 shortcuts: one step of the UI size setting (0 = the
 *  default), clamped to its range; the slider reads the same stored value. */
export function stepUiScale(direction: -1 | 0 | 1): FontSettings {
  const uiSize =
    direction === 0 ? DEFAULT_FONT_SETTINGS.uiSize : getFontSettings().uiSize + direction * UI_SIZE_RANGE.step;
  return setFontSettings({ uiSize });
}

export function resetFontSettings(): void {
  safeLocalStorage()?.removeItem(FONTS_KEY);
  applyFontSettings({ ...DEFAULT_FONT_SETTINGS });
  window.dispatchEvent(new window.Event(CHANGE_EVENT));
}

export function subscribeFontSettings(listener: () => void): () => void {
  window.addEventListener(CHANGE_EVENT, listener);
  return () => window.removeEventListener(CHANGE_EVENT, listener);
}
