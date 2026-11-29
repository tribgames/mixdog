import { browserCaptureTransient, browserPageTransition } from './browser-page-recovery';
import { t } from './i18n';

/** A screen notice (ErrorNotice.tsx `ScreenNotice`): a sentence, or a raw cause headed by what failed. */
type DisplayNotice = string | { failed: string; error: unknown };

/** Geometry churn is expected; a display that stops making progress is not.
 * Keep real transport/capture failures visible without flashing on one miss. */
export function createBrowserDisplayHealth() {
  let since: number | undefined;
  let geometry = '';
  return {
    recovered() {
      since = undefined;
      geometry = '';
    },
    failed(error: unknown, now: number, nextGeometry: string): DisplayNotice {
      const transition = browserPageTransition(error, 'capture');
      if (since === undefined || (transition && geometry !== nextGeometry)) since = now;
      geometry = nextGeometry;
      let patience = 2500;
      if (transition) patience = 10_000;
      else if (browserCaptureTransient(error)) patience = 5000;
      if (now - since < patience) return '';
      if (transition) return t('Browser display did not recover after the page changed.');
      return { failed: t('The browser display stopped updating.'), error };
    },
  };
}
