// Why the core refused an address for the external judge of Auto effort (mixdog-core-config, tool_modules/value.rs).
import { carriedErrorCode } from './error-trailer';

/** Not an http or https URL, or one with a user name, query or fragment. */
export const JUDGE_ADDRESS_INVALID = 'JUDGE_ADDRESS_INVALID';
/** Plain http to another computer. */
export const JUDGE_ADDRESS_INSECURE = 'JUDGE_ADDRESS_INSECURE';

export const JUDGE_CODES: ReadonlySet<string> = new Set([JUDGE_ADDRESS_INVALID, JUDGE_ADDRESS_INSECURE]);

/** The judge code an error carries, or undefined for any other `code`. */
export function judgeErrorCode(error: unknown): string | undefined {
  const code = carriedErrorCode(error, JUDGE_CODES);
  return typeof code === 'string' && JUDGE_CODES.has(code) ? code : undefined;
}
