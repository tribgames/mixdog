// Structured reasons a message's audio or video was not sent, mirroring the core's `MediaRefusal::code`
// (mixdog-core-api, domain/media_input.rs). Unlike other coded refusals the message is shown as it is: it is the reason in
// words, naming the file and the model.
import { carriedErrorCode } from './error-trailer';

export const MEDIA_CODES: ReadonlySet<string> = new Set([
  'media-model',
  'media-model-unknown',
  'media-endpoint',
  'media-format',
  'media-too-large',
  'media-request-too-large',
  'media-too-long',
  'media-request-too-long',
]);

/** The media code an error carries, or undefined for any other `code`. */
export function mediaErrorCode(error: unknown): string | undefined {
  const code = carriedErrorCode(error, MEDIA_CODES);
  return typeof code === 'string' && MEDIA_CODES.has(code) ? code : undefined;
}
