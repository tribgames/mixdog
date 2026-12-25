import { t } from './i18n';
import { mediaRefusalText } from './localized-error';
import { displayErrorMessage, errorParams } from '../shared/coded-error';
import { mediaErrorCode } from '../shared/media-error-codes';
import { roomErrorCode, ROOM_MEMBER_SWITCHED_OFF } from '../shared/room-error-codes';
import { STALE_SESSION_VIEW_MARKER } from '../shared/session-devices';
import { FRAME_NOT_SENT_MESSAGE } from '../shared/remote-frame-errors';

export function localizedInvocationError(message: string): string {
  return message.includes(STALE_SESSION_VIEW_MARKER)
    ? t('This conversation changed on another device. Review the latest messages, then send again.')
    : message;
}

/** The core refused a new task because neither the message nor the host names a model. */
export function refusedWithoutModel(error: unknown): boolean {
  return displayErrorMessage(error).includes('No model selected. Choose a model first.');
}

/** The text a refused send shows: a coded refusal is translated by its code
 *  (desktop and phone alike, the code survives both transports); any other
 *  message is shown as it came. */
export function composerSubmitErrorText(error: unknown): string {
  if (!(error instanceof Error) || !error.message || error.message === FRAME_NOT_SENT_MESSAGE) {
    return t('The connection was interrupted. Your message has been kept for retry.');
  }
  const code = roomErrorCode(error);
  const name = errorParams(error)?.name;
  if (code === ROOM_MEMBER_SWITCHED_OFF) {
    return name ? t('"{{name}}" is switched off.', { name }) : t('This bot is switched off.');
  }
  const words = displayErrorMessage(error);
  return mediaRefusalText(mediaErrorCode(error), words) || localizedInvocationError(words);
}
