import { t } from './i18n';
import { isStoredViewShown } from './remote-connection-state';
import { WordedError } from './worded-error';

/** What was tapped over a phone's stored view is refused for good. Never an interrupted call: those are sent again once the
 *  connection is back. */
export function storedViewRefusal(): Error & { code: string } {
  return Object.assign(new WordedError(t('Check the connection, then try again.')), {
    code: 'MIXDOG_STORED_VIEW_REFUSED',
  });
}

/** For an action that reads before it changes anything: over a stored view its read would wait for the PC, and the change follow
 *  it later. */
export function refuseOverStoredView(): void {
  if (isStoredViewShown()) throw storedViewRefusal();
}
