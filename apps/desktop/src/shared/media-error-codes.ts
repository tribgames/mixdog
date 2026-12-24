// The core's reasons for not sending a message's audio or video (`MediaRefusal::code`, mixdog-core-api,
// domain/media_input.rs) all start with `media-`. A page words the ones it knows (localized-error.ts) and shows the core's
// own message for a later one, so every such code crosses the boundaries.
import { carriedErrorCode } from './error-trailer';

export const isMediaCode = (code: unknown): code is string => typeof code === 'string' && code.startsWith('media-');

/** The media code an error carries, or undefined for any other `code`. */
export function mediaErrorCode(error: unknown): string | undefined {
  const code = carriedErrorCode(error, { has: isMediaCode });
  return isMediaCode(code) ? code : undefined;
}
