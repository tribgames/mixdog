export const COMPOSER_STYLES = ['simple', 'basic', 'detail'] as const;
export type ComposerStyle = (typeof COMPOSER_STYLES)[number];

const STYLE_KEY = 'mixdog.desktop.composer-style.v1';

/** The composer style an earlier version stored on this device: a layout not arranged since starts from it. */
export function getComposerStyle(): ComposerStyle {
  let stored: string | null = null;
  try {
    stored = window.localStorage.getItem(STYLE_KEY);
  } catch {
    // Without storage it is the default one.
  }
  return COMPOSER_STYLES.find((style) => style === stored) ?? 'detail';
}
