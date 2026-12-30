import searchRule from '../../../../src/runtime/shared/secret-search.json';
import { REDACTED_MARKER, redactSecrets } from './secret-markers';

/** Whether a filled value is searched for in every reply, not only masked
 *  where it is known to be: it has at least the rule's number of Unicode code
 *  points, the shortest secret NIST SP 800-63B lets a verifier issue or accept
 *  (the same asset the core's `sensitive.rs` `searchable` reads). A shorter
 *  value is spelled by ordinary text, and searching for it rewrites words,
 *  refs, line ranges and numbers. */
export function isSearchable(value: string): boolean {
  return [...value].length >= searchRule.minCodePoints;
}

export function createSessionSecrets() {
  const sessionSecrets = new Map<string, Set<string>>();
  const focused = new Set<string>();

  return {
    /** Register `value` for `sessionId` until `forget(sessionId)`: every
     *  non-empty value is kept, and later replies are searched for it when
     *  it is searchable (isSearchable). */
    remember(sessionId: string, value: string): void {
      if (!sessionId || !value) return;
      const set = sessionSecrets.get(sessionId) ?? new Set<string>();
      set.add(value);
      sessionSecrets.set(sessionId, set);
    },
    secretsOf(sessionId: string): string[] {
      return [...(sessionSecrets.get(sessionId) || [])];
    },
    /** `text` with every searchable secret of `sessionId` replaced by
     *  REDACTED_MARKER: longest first, so a secret containing a shorter one is
     *  replaced whole; markers already in `text` (secret-markers.ts) are left
     *  as they are. */
    redact(sessionId: string, text: string): string {
      const secrets = [...(sessionSecrets.get(sessionId) || [])]
        .filter(isSearchable)
        .sort((a, b) => b.length - a.length);
      return redactSecrets(text, secrets, REDACTED_MARKER);
    },
    /** The session ended: its secrets and focus leave memory. */
    forget(sessionId: string): void {
      sessionSecrets.delete(sessionId);
      focused.delete(sessionId);
    },
    /** A secret field of `sessionId` may hold focus: captures are withheld. */
    armFocus(sessionId: string): void {
      focused.add(sessionId);
    },
    clearFocus(sessionId: string): void {
      focused.delete(sessionId);
    },
    focusArmed(sessionId: string): boolean {
      return focused.has(sessionId);
    },
  };
}
