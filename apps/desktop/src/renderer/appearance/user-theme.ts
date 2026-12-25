import { registerThemeAppearanceOverride, reapplyDesktopThemePreference } from '../desktop-theme';
import {
  type Appearance,
  BUILTIN_ROLES,
  builtinThemeFile,
  type ParsedTheme,
  parseThemeFile,
  type ResolvedTheme,
  resolveTheme,
  type ThemeAdjustment,
  type ThemeParseResult,
  type ThemeProblem,
  themeFileName,
} from './theme-file';
import { syncUserThemeBootSnapshot } from '../skin-boot-snapshot';
import {
  findColorTheme,
  isPresetThemeId,
  isThemeSource,
  themeCatalog,
  type ThemeEntry,
  type ThemeSource,
} from './theme-presets';
import { themeStyleText } from './theme-tokens';
import { safeLocalStorage } from '../local-storage';

export type StoredTheme = ThemeSource;

export const USER_THEMES_KEY = 'mixdog.desktop.user-themes.v1';
export const USER_THEME_KEY = 'mixdog.desktop.user-theme.v1';
const CHANGE_EVENT = 'mixdog:user-theme-changed';
const STYLE_ID = 'mixdog-user-theme';
/** Imported themes kept per device (each is a few KB of JSON). */
const MAX_THEMES = 24;

/** The imported themes (presets are not stored). */
export function listUserThemes(): StoredTheme[] {
  try {
    const parsed = JSON.parse(safeLocalStorage()?.getItem(USER_THEMES_KEY) || '[]') as unknown;
    return Array.isArray(parsed) ? parsed.filter(isThemeSource) : [];
  } catch {
    return [];
  }
}

/** Every theme the picker offers after Built-in: the presets, then the imports. */
export function listColorThemes(): ThemeEntry[] {
  return themeCatalog(listUserThemes());
}

function saveThemes(themes: StoredTheme[]): void {
  safeLocalStorage()?.setItem(USER_THEMES_KEY, JSON.stringify(themes));
}

export function getActiveUserThemeId(): string | null {
  return findColorTheme(safeLocalStorage()?.getItem(USER_THEME_KEY), listUserThemes())?.id ?? null;
}

type Active =
  | { stored: ThemeEntry; theme: ParsedTheme; warnings: ThemeProblem[]; resolve(mode: Appearance): ResolvedTheme }
  | { stored: ThemeEntry; error: ThemeProblem };

type ThemeRead = { source: string; result: ThemeParseResult; resolved: Partial<Record<Appearance, ResolvedTheme>> };

/** The last theme source read: parsed once and resolved once per appearance, so a getter run on every render (a skin
    slider's preview) does not resolve the theme again. */
let lastRead: ThemeRead | null = null;

function readTheme(source: string): ThemeRead {
  if (lastRead?.source !== source) lastRead = { source, result: parseThemeFile(source), resolved: {} };
  return lastRead;
}

function resolveRead(read: ThemeRead, theme: ParsedTheme, appearance: Appearance): ResolvedTheme {
  const mode = theme.appearance ?? appearance;
  const resolved = read.resolved[mode] ?? resolveTheme(theme, mode);
  read.resolved[mode] = resolved;
  return resolved;
}

function activeTheme(): Active | null {
  const stored = findColorTheme(safeLocalStorage()?.getItem(USER_THEME_KEY), listUserThemes());
  if (!stored) return null;
  const read = readTheme(stored.source);
  const { result } = read;
  if (!result.ok) return { stored, error: result.error };
  return {
    stored,
    theme: result.theme,
    warnings: result.warnings,
    resolve: (mode) => resolveRead(read, result.theme, mode),
  };
}

function appMode(): Appearance {
  return document.documentElement.dataset.mixdogTheme === 'light' ? 'light' : 'dark';
}

/** The active theme for the current appearance, or null (built-in theme). */
export function resolvedUserTheme(mode: Appearance = appMode()): ResolvedTheme | null {
  const active = activeTheme();
  return active && 'theme' in active ? active.resolve(mode) : null;
}

/** The active theme's accent fill (the default accent a skin starts from), or
    null when no theme is on or it leaves the accent to the built-in theme. */
export function userThemeAccent(mode: Appearance): string | null {
  const resolved = resolvedUserTheme(mode);
  return resolved?.supplied.has('accent-fill') ? resolved.colors['accent-fill'].slice(0, 7) : null;
}

/** The user bubble the transcript paints with no skin on: the active theme's
    own `user-bubble`, else 5% of its ink over its background, as
    desktop/01-tokens.css composes --mx-user-bubble. */
export function userThemeBubble(mode: Appearance): string {
  const resolved = resolvedUserTheme(mode);
  const colors = resolved?.colors ?? BUILTIN_ROLES[mode];
  return resolved?.supplied.has('user-bubble')
    ? colors['user-bubble']
    : `color-mix(in srgb, ${colors.text} 5%, ${colors.background})`;
}

export type UserThemeReport = {
  name: string | null;
  warnings: ThemeProblem[];
  adjustments: ThemeAdjustment[];
  /** The stored active theme no longer reads: the built-in theme is shown. */
  error: ThemeProblem | null;
};

export function userThemeReport(mode: Appearance = appMode()): UserThemeReport {
  const active = activeTheme();
  if (!active) return { name: null, warnings: [], adjustments: [], error: null };
  if ('error' in active) return { name: active.stored.name, warnings: [], adjustments: [], error: active.error };
  return {
    name: active.theme.name,
    warnings: active.warnings,
    adjustments: active.resolve(mode).adjustments,
    error: null,
  };
}

function styleElement(): HTMLStyleElement {
  const existing = document.getElementById(STYLE_ID) as HTMLStyleElement | null;
  if (existing) return existing;
  const style = document.createElement('style');
  style.id = STYLE_ID;
  document.head.appendChild(style);
  return style;
}

/** Paint the active theme, then record it for the next first paint (skin-boot-snapshot.ts). */
function paint(): void {
  paintTheme();
  syncUserThemeBootSnapshot();
}

function paintTheme(): void {
  const root = document.documentElement;
  const active = activeTheme();
  if (!active || 'error' in active) {
    delete root.dataset.mixdogUserTheme;
    document.getElementById(STYLE_ID)?.remove();
    return;
  }
  root.dataset.mixdogUserTheme = active.stored.id;
  // boot.js may have injected this very sheet: identical text is left alone.
  const style = styleElement();
  const text = themeStyleText(active.resolve(appMode()));
  if (style.textContent !== text) style.textContent = text;
}

/** Paints the stored theme, in its appearance, and tells the pickers. */
export function takeStoredUserTheme(): void {
  // A single-appearance theme moves the app to its appearance (and back).
  reapplyDesktopThemePreference();
  paint();
  window.dispatchEvent(new window.Event(CHANGE_EVENT));
}

export function subscribeUserTheme(listener: () => void): () => void {
  window.addEventListener(CHANGE_EVENT, listener);
  return () => window.removeEventListener(CHANGE_EVENT, listener);
}

export type ImportResult =
  | { ok: true; id: string; name: string; warnings: ThemeProblem[]; adjustments: ThemeAdjustment[] }
  | { ok: false; error: ThemeProblem };

/** Keep a theme file on this device and turn it on. A file with the same
    name replaces the earlier import. An invalid file changes nothing. */
export function importUserTheme(source: string): ImportResult {
  const read = readTheme(source);
  const { result } = read;
  if (!result.ok) return result;
  const { theme } = result;
  const themes = listUserThemes();
  const previous = themes.find((entry) => entry.name === theme.name);
  const id = previous?.id ?? `theme-${Date.now().toString(36)}-${Math.random().toString(36).slice(2, 7)}`;
  const next = [{ id, name: theme.name, source }, ...themes.filter((entry) => entry.id !== id)].slice(0, MAX_THEMES);
  saveThemes(next);
  safeLocalStorage()?.setItem(USER_THEME_KEY, id);
  takeStoredUserTheme();
  return {
    ok: true,
    id,
    name: theme.name,
    warnings: result.warnings,
    adjustments: resolveRead(read, theme, appMode()).adjustments,
  };
}

/** Turn a preset or an imported theme on, or back to the built-in theme with null. */
export function setActiveUserTheme(id: string | null): void {
  if (findColorTheme(id, listUserThemes())) safeLocalStorage()?.setItem(USER_THEME_KEY, id as string);
  else safeLocalStorage()?.removeItem(USER_THEME_KEY);
  takeStoredUserTheme();
}

/** Remove an import; presets are read-only. */
export function removeUserTheme(id: string): void {
  if (isPresetThemeId(id)) return;
  saveThemes(listUserThemes().filter((entry) => entry.id !== id));
  if (safeLocalStorage()?.getItem(USER_THEME_KEY) === id) safeLocalStorage()?.removeItem(USER_THEME_KEY);
  takeStoredUserTheme();
}

/** The file "Export" writes: the active preset or import as it reads, else the
    built-in theme as a starter (all reference the shipped schema). */
export function exportThemeFile(): { name: string; text: string } {
  const active = activeTheme();
  if (active) return { name: themeFileName(active.stored.name), text: active.stored.source };
  return { name: themeFileName('Mixdog'), text: builtinThemeFile() };
}

let observedRoot: HTMLElement | null = null;

/** A single-appearance theme's declared appearance; null for none or a {dark, light} theme. */
export function activeUserThemeAppearance(): Appearance | null {
  const active = activeTheme();
  return active && 'theme' in active ? (active.theme.appearance ?? null) : null;
}

registerThemeAppearanceOverride(() => {
  const active = activeTheme();
  if (!active || 'error' in active) return null;
  return active.theme.appearance ?? 'follow';
});

/** Boot: paint the stored theme synchronously; repaint when light/dark flips. */
export function applyStoredUserTheme(): void {
  paint();
  const root = document.documentElement;
  if (observedRoot === root || typeof MutationObserver === 'undefined') return;
  observedRoot = root;
  new MutationObserver(paint).observe(root, { attributes: true, attributeFilter: ['data-mixdog-theme'] });
}
