// The preferences of this device in every window of the app: what one window stores, the others paint and answer by at once,
// as if it had been set in them.
import { FONTS_KEY, takeStoredFontSettings } from './appearance/font-settings';
import { takeStoredUserTheme, USER_THEME_KEY, USER_THEMES_KEY } from './appearance/user-theme';
import { CHAT_TEXT_SIZE_CHANGED, CHAT_TEXT_SIZE_KEY } from './chat-text-size-preference';
import { CONVERSATION_WIDTH_CHANGED, CONVERSATION_WIDTH_KEY } from './conversation-width-preference';
import { SKIN_KEYS, takeStoredSkin } from './desktop-skin';
import { reapplyDesktopThemePreference } from './desktop-theme';
import { UI_LANGUAGE_STORAGE_KEY } from '../shared/ui-language';
import { DESKTOP_THEME_PREFERENCE_KEY } from '../shared/host-display-preferences';
import { resolveUiLanguage, uiFormatLocale } from './i18n';
import { LINK_OPEN_PLACE_CHANGED, LINK_OPEN_PLACE_KEY } from './link-open-place-preference';
import { LINK_PREVIEW_CHANGED, LINK_PREVIEW_KEY } from './link-preview-preference';
import { NEXT_MESSAGE_SUGGESTION_CHANGED, NEXT_MESSAGE_SUGGESTION_KEY } from './next-message-suggestion-preference';
import { QUESTION_CONFIRM_CHANGED, QUESTION_CONFIRM_KEY } from './question-confirm-preference';
import { reloadPage } from './separate/reload-page';
import {
  SIDE_PANEL_MODE_CHANGED,
  SIDE_PANEL_MODE_KEY,
  SIDE_PANEL_POSITION_CHANGED,
  SIDE_PANEL_POSITION_KEY,
} from './side-panel-preferences';
import { TIME_FORMAT_KEY } from './time-format-preference';

const announce = (event: string) => () => {
  window.dispatchEvent(new window.Event(event));
};

const taken: Readonly<Record<string, () => void>> = {
  [DESKTOP_THEME_PREFERENCE_KEY]: reapplyDesktopThemePreference,
  [USER_THEMES_KEY]: takeStoredUserTheme,
  [USER_THEME_KEY]: takeStoredUserTheme,
  [FONTS_KEY]: takeStoredFontSettings,
  ...Object.fromEntries(SKIN_KEYS.map((key) => [key, takeStoredSkin])),
  [CHAT_TEXT_SIZE_KEY]: announce(CHAT_TEXT_SIZE_CHANGED),
  [CONVERSATION_WIDTH_KEY]: announce(CONVERSATION_WIDTH_CHANGED),
  [LINK_OPEN_PLACE_KEY]: announce(LINK_OPEN_PLACE_CHANGED),
  [LINK_PREVIEW_KEY]: announce(LINK_PREVIEW_CHANGED),
  [NEXT_MESSAGE_SUGGESTION_KEY]: announce(NEXT_MESSAGE_SUGGESTION_CHANGED),
  [QUESTION_CONFIRM_KEY]: announce(QUESTION_CONFIRM_CHANGED),
  [SIDE_PANEL_MODE_KEY]: announce(SIDE_PANEL_MODE_CHANGED),
  [SIDE_PANEL_POSITION_KEY]: announce(SIDE_PANEL_POSITION_CHANGED),
  // Both are read as text is made, so the window starts over, as the one they were chosen in does.
  [TIME_FORMAT_KEY]: reloadPage,
  [UI_LANGUAGE_STORAGE_KEY]: () => {
    if (resolveUiLanguage() !== uiFormatLocale()) reloadPage();
  },
};

export function installPreferenceSync(): () => void {
  const stored = (event: StorageEvent) => {
    if (event.key !== null && event.newValue !== event.oldValue) taken[event.key]?.();
  };
  window.addEventListener('storage', stored);
  return () => window.removeEventListener('storage', stored);
}
