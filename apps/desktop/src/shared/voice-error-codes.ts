// Structured reasons a voice transcription call failed, mirroring the core's
// `mixdog-services/src/voice/pipeline.rs` `VoiceErrorCode`. A display surface
// decides on the `code` the error carries (coded-error.ts), never on the
// English message, which is diagnostic detail for logs only.
import { carriedErrorCode } from './error-trailer';

export const VOICE_TRANSCRIPTION_TIMED_OUT = 'VOICE_TRANSCRIPTION_TIMED_OUT';
export const VOICE_RECORDING_TOO_LONG = 'VOICE_RECORDING_TOO_LONG';
export const VOICE_RECORDING_TOO_LARGE = 'VOICE_RECORDING_TOO_LARGE';
export const VOICE_CONVERSION_FAILED = 'VOICE_CONVERSION_FAILED';
export const VOICE_RUNTIME_NOT_INSTALLED = 'VOICE_RUNTIME_NOT_INSTALLED';
export const VOICE_DISABLED = 'VOICE_DISABLED';
export const VOICE_CANCELLED = 'VOICE_CANCELLED';
export const VOICE_TRANSCRIPTION_FAILED = 'VOICE_TRANSCRIPTION_FAILED';

export type VoiceErrorCode =
  | typeof VOICE_TRANSCRIPTION_TIMED_OUT
  | typeof VOICE_RECORDING_TOO_LONG
  | typeof VOICE_RECORDING_TOO_LARGE
  | typeof VOICE_CONVERSION_FAILED
  | typeof VOICE_RUNTIME_NOT_INSTALLED
  | typeof VOICE_DISABLED
  | typeof VOICE_CANCELLED
  | typeof VOICE_TRANSCRIPTION_FAILED;

export const VOICE_CODES: ReadonlySet<string> = new Set([
  VOICE_TRANSCRIPTION_TIMED_OUT,
  VOICE_RECORDING_TOO_LONG,
  VOICE_RECORDING_TOO_LARGE,
  VOICE_CONVERSION_FAILED,
  VOICE_RUNTIME_NOT_INSTALLED,
  VOICE_DISABLED,
  VOICE_CANCELLED,
  VOICE_TRANSCRIPTION_FAILED,
]);

/** The voice error code an error carries, or undefined for any other `code`. */
export function voiceErrorCode(error: unknown): VoiceErrorCode | undefined {
  const code = carriedErrorCode(error, VOICE_CODES);
  return typeof code === 'string' && VOICE_CODES.has(code) ? (code as VoiceErrorCode) : undefined;
}
