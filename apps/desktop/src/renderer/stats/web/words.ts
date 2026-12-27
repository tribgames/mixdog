// The page of the web is Korean alone. It comes before every module that speaks: their labels are said as they load.
import i18n from '../../i18n';

/** What of locales/ko.json the pages say: put there by scripts/build-stats-page.mjs. */
declare const STATS_WORDS: Record<string, string>;

i18n.addResourceBundle('ko', 'translation', STATS_WORDS);
void i18n.changeLanguage('ko');
