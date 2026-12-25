import { sha256Bytes } from './sha256.mjs';

const RADIX = BigInt(36);
const WHOLE_DIGITS = 13;
const SHORT_LENGTH = 7;

/** The longest short id of a shell command's (`b…`) or a tool call's (`c…`) task: every shorter one starts it (`whole_id`
 *  of mixdog-protocol `short_note.rs`); '' for an id that has none. */
export function wholeTaskId(id) {
  let whole = '';
  if (id.startsWith('task_call_')) whole = 'c';
  else if (id.startsWith('task-')) whole = 'b';
  else return '';
  let left = new DataView(sha256Bytes(new TextEncoder().encode(id)).buffer).getBigUint64(0);
  for (let digit = 0; digit < WHOLE_DIGITS; digit += 1) {
    whole += (left % RADIX).toString(36);
    left /= RADIX;
  }
  return whole;
}

/** The short id a model reads out of `whole`, or out of a longer one it was given. */
export const shortTaskIdOf = (whole) => whole.slice(0, SHORT_LENGTH);
