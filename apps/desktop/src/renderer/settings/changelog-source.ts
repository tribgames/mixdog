import { loadChangelogText } from '../app-meta';
import { type UiLanguage, uiFormatLocale } from '../i18n';
import { type ChangelogRelease, localizeReleases, parseChangelog } from './changelog';

/** Releases in the current UI language, English for versions the locale file lacks. */
export async function loadReleases(language: UiLanguage = uiFormatLocale()): Promise<ChangelogRelease[]> {
  const english = parseChangelog((await loadChangelogText('en')) ?? '');
  if (language === 'en') return english;
  try {
    const localized = await loadChangelogText(language);
    return localized === undefined ? english : localizeReleases(english, parseChangelog(localized));
  } catch {
    return english;
  }
}
