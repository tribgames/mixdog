import type { ToolApprovalDecision } from './contract-session';

/** The longest words that stand in place of done or cancel (handoff.rs `MAX_INSTEAD_LENGTH`, UTF-16 units). */
export const MAX_INSTEAD_LENGTH = 4_000;

/** The value a takeover ends in (`approval.takeover.value`). Its words go to `provideHandoffValue(requestId, …)` first, then
 *  the card answers done. */
export interface HandoffValue {
  requestId: string;
  /** What the agent calls it: "GitHub token". */
  name: string;
  /** Where it goes, found by the core and not said by the agent: the page's address (origin and path) or the app's name.
   *  '' from an older core. */
  destination: string;
}

export function handoffValueOf(takeover: unknown): HandoffValue | null {
  const value = (takeover as { value?: Partial<Record<keyof HandoffValue, unknown>> } | null | undefined)?.value;
  if (typeof value?.requestId !== 'string' || !value.requestId) return null;
  const text = (part: unknown) => (typeof part === 'string' ? part : '');
  return { requestId: value.requestId, name: text(value.name), destination: text(value.destination) };
}

/** The answer of a secret or takeover card when the person typed what to do instead; null for words that say nothing. */
export function insteadDecision(words: string): ToolApprovalDecision | null {
  const reply = words.trim().slice(0, MAX_INSTEAD_LENGTH);
  return reply ? { approved: false, response: 'instead', reply } : null;
}

/** handoff.rs `INSTEAD_LEAD`: how the result of such a hand-off opens; the person's words follow it. */
export const INSTEAD_LEAD =
  'The user answered this step with an instruction of their own; whether the step was done is not said. Follow it:\n';

/** The person's words in a finished hand-off's result; null when it ended another way. */
export const insteadWordsOf = (result: string): string | null =>
  result.startsWith(INSTEAD_LEAD) ? result.slice(INSTEAD_LEAD.length) : null;
