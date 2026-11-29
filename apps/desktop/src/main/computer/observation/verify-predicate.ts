/** Negative text evidence is valid only when the provider completed its read. */
export type VerifyStatus = 'satisfied' | 'unsatisfied' | 'unknown';

/** A verify that stopped before its deadline because more polling could not help. */
export type VerifyGiveUp = 'tree_unusable' | 'repeated_timeouts' | 'repeated_incomplete';

/** Prefix the PowerShell host puts on its integrity refusal. */
export const INTEGRITY_BLOCK_CODE = 'accessibility_blocked_by_integrity';

export interface VerifyObservation {
  ok: boolean;
  exists: boolean;
  title: string;
  haystack: string;
  matchedTexts?: string[];
  textComplete?: boolean;
}

export function verifyUnknownReason(observation: {
  needsElementText: boolean;
  providerError?: string;
  textComplete?: boolean;
  incompleteReasons?: string[];
  observedElements: number;
  /** Why the wait stopped before its deadline, when it did. */
  gaveUp?: VerifyGiveUp;
}): { reason: string; hint: string } | null {
  if (observation.providerError?.includes(INTEGRITY_BLOCK_CODE)) {
    return {
      reason: INTEGRITY_BLOCK_CODE,
      hint: "Windows hides this window's text from a lower-integrity host; capture it for pixels or OCR, or verify title_contains/window_exists instead",
    };
  }
  if (observation.gaveUp === 'tree_unusable') {
    return {
      reason: 'accessibility_unusable',
      hint: "this window's accessibility tree is cached as unusable (an earlier read timed out or returned no elements), so verify stopped without polling; capture the window for pixels or OCR, or verify title_contains/window_exists instead",
    };
  }
  if (observation.gaveUp === 'repeated_timeouts') {
    return {
      reason: 'provider_timeout',
      hint: 'consecutive window reads timed out, so verify stopped before its deadline instead of restarting the provider again; the window may be busy, so capture it or verify title_contains/window_exists',
    };
  }
  if (observation.providerError?.includes('computer_command_timeout')) {
    return {
      reason: 'provider_timeout',
      hint: 'the latest window read did not answer within its budget and the deadline passed without a decision; the window may be busy, so retry with a longer timeout_ms or verify title_contains/window_exists',
    };
  }
  if (observation.providerError) {
    return {
      reason: 'provider_error',
      hint: 'the latest window read failed and the deadline passed without a decision; see provider_error, retry, or verify title_contains/window_exists',
    };
  }
  if (!observation.needsElementText || observation.textComplete === true) return null;
  const reasons = (observation.incompleteReasons || []).filter(Boolean);
  const detail = reasons.length > 0 ? ` (failed completeness checks: ${reasons.join(', ')})` : '';
  const stopped =
    observation.gaveUp === 'repeated_incomplete'
      ? '; verify stopped early because repeated reads failed the same completeness check'
      : '';
  return observation.observedElements > 0
    ? {
        reason: 'element_text_incomplete',
        hint: `the provider did not complete its element-text read${detail}${stopped}; capture the window for visible evidence, or verify title_contains/window_exists instead`,
      }
    : {
        reason: 'element_text_empty',
        hint: `the window published no element text${detail}${stopped}, which never proves a string is absent; capture the window to see what it exposes`,
      };
}

export function evaluateVerifyPredicate(
  predicate: Record<string, unknown>,
  observation: VerifyObservation
): VerifyStatus {
  if (!observation.ok) return 'unknown';
  if (typeof predicate.window_exists === 'boolean') {
    return observation.exists === predicate.window_exists ? 'satisfied' : 'unsatisfied';
  }
  if (!observation.exists) return 'unknown';
  const contains = (needle: string) => {
    const lower = needle.toLowerCase();
    return (
      observation.haystack.includes(lower) ||
      Boolean(observation.matchedTexts?.some((matched) => matched.toLowerCase() === lower))
    );
  };
  if (typeof predicate.present === 'string') {
    if (contains(predicate.present)) return 'satisfied';
    return observation.textComplete === true ? 'unsatisfied' : 'unknown';
  }
  if (typeof predicate.absent === 'string') {
    if (contains(predicate.absent)) return 'unsatisfied';
    return observation.textComplete === true ? 'satisfied' : 'unknown';
  }
  if (typeof predicate.title_contains === 'string') {
    return observation.title.toLowerCase().includes(predicate.title_contains.toLowerCase())
      ? 'satisfied'
      : 'unsatisfied';
  }
  return 'unknown';
}
