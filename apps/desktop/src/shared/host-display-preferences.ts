import { SUPPORTED_UI_LANGUAGES, type UiLanguage } from './ui-language';

/** localStorage key of the desktop theme preference (renderer + host reader). */
export const DESKTOP_THEME_PREFERENCE_KEY = 'mixdog.desktop-theme-preference';
/** localStorage key of the last version whose news were closed or followed on this device. */
export const SEEN_VERSION_KEY = 'mixdog.desktop.whats-new-seen-version';

/** What the host PC's own window currently shows, for paired browsers that
 *  have not chosen a theme/language on their own device. `null` = unknown. */
export interface HostDisplayPreferences {
  /** Raw stored theme preference; the receiver validates it against its registry. */
  theme: string | null;
  /** The language the host PC's UI resolved to. */
  language: UiLanguage | null;
  /** The last version whose news were closed there: a paired device does not bring them up again. */
  seenVersion?: string;
}

export function readHostDisplayPreferences(value: unknown): HostDisplayPreferences | null {
  if (!value || typeof value !== 'object' || Array.isArray(value)) return null;
  const record = value as Record<string, unknown>;
  const theme = typeof record.theme === 'string' ? record.theme.trim() : '';
  const language = SUPPORTED_UI_LANGUAGES.find((entry) => entry.value === record.language)?.value ?? null;
  const { seenVersion } = record;
  return {
    theme: theme && theme.length <= 64 ? theme : null,
    language,
    ...(typeof seenVersion === 'string' && seenVersion && seenVersion.length <= 64 ? { seenVersion } : {}),
  };
}
