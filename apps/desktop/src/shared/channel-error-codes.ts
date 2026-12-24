// The code of a schedule or webhook refusal that has none of its own (mixdog-services, channels/service.rs): its message is
// the reason in words, for the user to read.
import { carriedErrorCode } from './error-trailer';

export const CHANNEL_FAILED = 'CHANNEL_FAILED';

export const CHANNEL_CODES: ReadonlySet<string> = new Set([CHANNEL_FAILED]);

export function channelErrorCode(error: unknown): string | undefined {
  return carriedErrorCode(error, CHANNEL_CODES) === CHANNEL_FAILED ? CHANNEL_FAILED : undefined;
}
