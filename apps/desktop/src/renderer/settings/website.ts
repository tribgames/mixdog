import { uiFormatLocale } from '../i18n';

/** A page of the website, which there is in Korean and in English. */
export const websiteUrl = (page: string): string =>
  `https://mixdog.ai/${uiFormatLocale() === 'ko' ? 'ko/' : ''}${page}/`;
