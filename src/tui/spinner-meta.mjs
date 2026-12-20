import { quietProgressLabel, quietProgressParts } from '../../packages/protocol-client/src/rows/quiet-progress.mjs';

const compactNumberFormatter = new Intl.NumberFormat('en-US', {
  notation: 'compact',
  maximumFractionDigits: 1,
  minimumFractionDigits: 0,
});

function formatSpinnerTokens(value) {
  const tokens = Math.max(0, Number(value || 0));
  if (tokens >= 1000) return compactNumberFormatter.format(tokens).toLowerCase();
  return String(Math.round(tokens));
}

/**
 * Structured thinking label: `{ kind: 'thinking' }` while a thinking block is open (the core's segment, or the older
 * `thinking` flag), null otherwise: a finished block leaves nothing behind. Each surface formats it: the TUI through
 * spinnerThinkingLabel (lowercase English), the desktop through its i18n.
 */
export function spinnerThinkingParts({ thinking = false, thinkingSince = 0 } = {}) {
  return thinking || Number(thinkingSince) > 0 ? { kind: 'thinking' } : null;
}

/** `thinking` while a thinking block is open, nothing otherwise. */
export function spinnerThinkingLabel(options = {}) {
  return spinnerThinkingParts(options) ? 'thinking' : '';
}

/**
 * Byline pieces for one live turn. Width gating stays with each surface (the
 * TUI measures terminal columns, the desktop wraps in CSS) — this only decides
 * WHAT is worth showing and how it reads.
 */
export function buildSpinnerMeta({
  elapsedMs: _elapsedMs = 0,
  outputTokens = 0,
  thinking = false,
  thinkingSince = 0,
  // The turn's published quiet state (`spinner.quiet`) and the clock it is read at.
  quiet = null,
  now = Date.now(),
  verbose: _verbose = false,
} = {}) {
  const tokens = Math.max(0, Number(outputTokens) || 0);
  const quietParts = quietProgressParts(quiet, now, quiet?.warnMs);
  const thinkingParts = spinnerThinkingParts({ thinking, thinkingSince });
  return {
    // Structured twins of tokensText / thinkingText for surfaces that translate them.
    tokensCount: tokens > 0 ? formatSpinnerTokens(tokens) : '',
    thinkingParts,
    tokensText: tokens > 0 ? `${formatSpinnerTokens(tokens)} tokens` : '',
    // The count appears with the FIRST token (user: 30초가 아니라 바로).
    // Elapsed is never gated, so showing tokens with the first token keeps the
    // byline from growing a second field mid-turn; both arrive together.
    showTokens: tokens > 0,
    thinkingText: spinnerThinkingLabel({ thinking, thinkingSince }),
    thinkingActive: Boolean(thinkingParts),
    // Quiet-time cue: structured for the desktop's i18n, English for the TUI;
    // `escalated` once the silence reaches the stall watchdog's warn point.
    quietParts,
    quietText: quietProgressLabel(quietParts),
  };
}

/**
 * Reduced motion: one switch for the whole process — animation is a nicety,
 * and low-power/SSH/recording sessions must be able to drop it without losing
 * the timer or the token readout.
 */
export function isReducedMotion(env) {
  const source = env || (typeof process !== 'undefined' && process?.env) || {};
  const value = String(source.MIXDOG_REDUCED_MOTION ?? '')
    .trim()
    .toLowerCase();
  return value === '1' || value === 'true' || value === 'on' || value === 'yes';
}
