import { fixedErrorCopy } from './error-copy';
import { t } from './i18n';
import { formatElapsed } from './text-format';

// Fixed sentences from the session runtime (presentErrorText / transportErrorText), optionally with a
// diagnostic code in parentheses that stays untranslated. Static t() literals keep the catalog extractor's keys.
const FIXED_REASONS: ReadonlyMap<string, () => string> = new Map([
  ['Connection to the provider was lost', () => t('Connection to the provider was lost')],
  ['Could not reach the provider', () => t('Could not reach the provider')],
  ['The provider did not respond in time', () => t('The provider did not respond in time')],
  ['Provider TLS certificate check failed', () => t('Provider TLS certificate check failed')],
  ['Provider is temporarily unavailable', () => t('Provider is temporarily unavailable')],
  ['Provider is busy at capacity', () => t('Provider is busy at capacity')],
  ['Provider authentication failed', () => t('Provider authentication failed')],
  ['Session state changed unexpectedly', () => t('Session state changed unexpectedly')],
  ['Context too large', () => t('Context too large')],
  ['Compact failed', () => t('Compact failed')],
  ['Provider is rate-limited', () => t('Provider is rate-limited')],
  ['Provider usage limit reached', () => t('Provider usage limit reached')],
  ['Not included in your plan', () => t('Not included in your plan')],
  ['Out of credits or at spend limit', () => t('Out of credits or at spend limit')],
  ['Access denied by the provider', () => t('Access denied by the provider')],
  ['Refused by the provider safety policy', () => t('Refused by the provider safety policy')],
]);

const FIXED_REASON_RE = /^(.+?)(?:\s+\(([^()]+)\))?(\.)?$/;

// Timeout sentences carrying a duration, the provider name and an attempt
// count (presentErrorText); each part is re-spoken through keyed copy.
const STILL_THINKING_RE = /^Model still thinking: no output in (\S+); (.+) sent nothing yet(?:; attempts: (\d+))?\.?$/;
const AGENT_WATCHDOG_RE = /^Agent watchdog stopped the run: no model response in (\S+?)\.?$/;

function localizedTimeoutReason(text: string): string | null {
  const thinking = STILL_THINKING_RE.exec(text);
  if (thinking) {
    const provider = thinking[2] === 'the provider' ? t('the provider') : thinking[2];
    return thinking[3]
      ? t('Model still thinking: no output in {{wait}}; {{provider}} sent nothing yet; attempts: {{attempts}}.', {
          wait: thinking[1],
          provider,
          attempts: thinking[3],
        })
      : t('Model still thinking: no output in {{wait}}; {{provider}} sent nothing yet.', {
          wait: thinking[1],
          provider,
        });
  }
  const watchdog = AGENT_WATCHDOG_RE.exec(text);
  if (watchdog) return t('Agent watchdog stopped the run: no model response in {{wait}}.', { wait: watchdog[1] });
  return null;
}

// Sentences of the latest-message-too-large failure (compact/runner.mjs); the error notice and the
// transcript show different subsets, so each is localized on its own.
const LATEST_TURN_SENTENCES: ReadonlyArray<[RegExp, (match: RegExpExecArray) => string]> = [
  [
    /^The latest message cannot fit this model: it needs about ([\d,]+) tokens, but the ([\d,]+)-token window leaves ([\d,]+) for it\.$/,
    ([, needed, window, room]) =>
      t(
        'The latest message cannot fit this model: it needs about {{needed}} tokens, but the {{window}}-token window leaves {{room}} for it.',
        { needed, window, room }
      ),
  ],
  [
    /^The latest message cannot fit this model: it needs about ([\d,]+) tokens, but the current window leaves ([\d,]+) for it\.$/,
    ([, needed, room]) =>
      t(
        'The latest message cannot fit this model: it needs about {{needed}} tokens, but the current window leaves {{room}} for it.',
        { needed, room }
      ),
  ],
  [
    /^Its attachments alone are about ([\d,]+) tokens\.$/,
    ([, tokens]) => t('Its attachments alone are about {{tokens}} tokens.', { tokens }),
  ],
  [
    /^The latest message and protected session context \(system rules, tool definitions\) are that large\.$/,
    () => t('The latest message and protected session context (system rules, tool definitions) are that large.'),
  ],
  [
    /^Shorten the message or move large pasted text into a file the model can read\.$/,
    () => t('Shorten the message or move large pasted text into a file the model can read.'),
  ],
  [
    /^A larger context window helps only if it holds ([\d,]+) tokens plus room for the answer\.$/,
    ([, needed]) =>
      t('A larger context window helps only if it holds {{needed}} tokens plus room for the answer.', { needed }),
  ],
];

function localizedLatestTurnSentence(sentence: string): string | null {
  for (const [pattern, speak] of LATEST_TURN_SENTENCES) {
    const match = pattern.exec(sentence);
    if (match) return speak(match);
  }
  return null;
}

function localizedLatestTurnSentences(text: string): string[] | null {
  // Sentence ends: a period before a capital (the sizes carry commas only).
  const sentences = text.split(/(?<=\.) (?=[A-Z])/);
  const localized: string[] = [];
  for (const sentence of sentences) {
    const spoken = localizedLatestTurnSentence(sentence);
    if (spoken === null) return null;
    localized.push(spoken);
  }
  return localized;
}

/** A fixed sentence in the UI language, with the diagnostic code or retry wait it was written with. */
type FixedReason = { sentence: string; ended: boolean; code: string; waitMs: number | null };

function fixedReason(text: string): FixedReason | null {
  const match = FIXED_REASON_RE.exec(text);
  const localize = match ? FIXED_REASONS.get(match[1]) : undefined;
  if (!match || !localize) return null;
  const wait = match[2] ? /^retry in (\d+)(ms|s|m)$/.exec(match[2]) : null;
  return {
    sentence: localize(),
    ended: Boolean(match[3]),
    code: wait ? '' : (match[2] ?? ''),
    waitMs: wait ? Number(wait[1]) * { ms: 1, s: 1_000, m: 60_000 }[wait[2] as 'ms' | 's' | 'm'] : null,
  };
}

const waitText = (waitMs: number) => formatElapsed(Math.ceil(waitMs / 1_000) * 1_000);

const fixedHeadline = (fixed: FixedReason) =>
  fixed.ended ? t('{{sentence}}.', { sentence: fixed.sentence }) : fixed.sentence;

// The wait a failure reported stays the wait it asked for, not a countdown read later.
function fixedDetail(fixed: FixedReason): string[] {
  if (fixed.waitMs !== null) {
    return [t('The provider asked to wait {{wait}} before retrying.', { wait: waitText(fixed.waitMs) })];
  }
  return fixed.code ? [fixed.code] : [];
}

// A compaction that failed on a summary route (presentErrorText): the route stays as named, its cause is re-spoken.
const COMPACT_ROUTE_CAUSE_RE = /^Compact failed on (.+?): (.+)$/;
const COMPACT_ROUTE_RE = /^Compact failed on (.+)\.$/;

// The cause may carry the provider's own words after the fixed sentence ("Provider is rate-limited (retry in 90s): …"):
// the sentence is re-spoken, the provider's words stay as written.
function localizedCompactCause(cause: string): string {
  const parts = /^(.+?): (.+)$/.exec(cause);
  if (!parts) return localizedTurnFailureReason(cause);
  const sentence = localizedTurnFailureReason(parts[1]);
  return sentence === parts[1] ? cause : `${sentence}: ${parts[2]}`;
}

function localizedCompactRouteReason(text: string): string | null {
  const caused = COMPACT_ROUTE_CAUSE_RE.exec(text);
  if (caused) {
    return t('Compact failed on {{route}}: {{reason}}', {
      route: caused[1],
      reason: localizedCompactCause(caused[2]),
    });
  }
  const bare = COMPACT_ROUTE_RE.exec(text);
  return bare ? t('Compact failed on {{route}}.', { route: bare[1] }) : null;
}

/** A runtime failure reason as a notice shows it: `headline` the fixed reason alone, `route` the summary route a
 *  compaction failed on ('' for none), and `detail` the lines behind the notice's expander (the full route, cause,
 *  sizes, attempt count, reported retry wait, the provider's own words, diagnostic code). `known` is false for a
 *  reason none of the runtime's fixed sentences matches: it is its own headline, as written. */
export interface TurnFailureParts {
  headline: string;
  route: string;
  detail: string[];
  known: boolean;
}

function reasonParts(text: string): Omit<TurnFailureParts, 'route'> {
  const timeout = localizedTimeoutReason(text);
  if (timeout) {
    return {
      headline: t('{{sentence}}.', { sentence: t('The provider did not respond in time') }),
      detail: [timeout],
      known: true,
    };
  }
  const latestTurn = localizedLatestTurnSentences(text);
  if (latestTurn) return { headline: t('The latest message cannot fit this model.'), detail: latestTurn, known: true };
  const fixed = fixedReason(text);
  if (fixed) return { headline: fixedHeadline(fixed), detail: fixedDetail(fixed), known: true };
  const copy = fixedErrorCopy(text);
  if (copy) return { headline: copy, detail: [], known: true };
  return { headline: localizedTurnFailureReason(text), detail: [], known: false };
}

// The cause may carry the provider's own words after its fixed sentence ("Provider is rate-limited (retry in 90s): …").
function compactCauseDetail(cause: string): string[] {
  const whole = reasonParts(cause);
  if (whole.known) return [whole.headline, ...whole.detail];
  const parts = /^(.+?): (.+)$/.exec(cause);
  const sentence = parts ? reasonParts(parts[1]) : null;
  if (parts && sentence?.known) return [sentence.headline, ...sentence.detail, parts[2]];
  return [localizedCompactCause(cause)];
}

export function turnFailureParts(reason: string): TurnFailureParts {
  const text = String(reason || '').trim();
  const compact = COMPACT_ROUTE_CAUSE_RE.exec(text) ?? COMPACT_ROUTE_RE.exec(text);
  if (compact) {
    return {
      headline: t('Compact failed'),
      route: compact[1],
      detail: [
        t('Compact failed on {{route}}.', { route: compact[1] }),
        ...(compact[2] ? compactCauseDetail(compact[2]) : []),
      ],
      known: true,
    };
  }
  return { ...reasonParts(text), route: '' };
}

/** A fixed reason heading an error notice: localized as a reason, keeping the
 *  sentence end it was written with in the UI language's own mark. */
export function localizedFailureHeadline(reason: string): string {
  const text = String(reason || '').trim();
  const fixed = fixedReason(text);
  const spoken = localizedTurnFailureReason(text);
  return fixed?.ended ? t('{{sentence}}.', { sentence: spoken }) : spoken;
}

/** Localize a runtime failure reason when it is one of the fixed sentences;
 *  anything else is shown verbatim. */
export function localizedTurnFailureReason(reason: string): string {
  const text = String(reason || '').trim();
  if (!text) return '';
  const timeout = localizedTimeoutReason(text);
  if (timeout) return timeout;
  const latestTurn = localizedLatestTurnSentences(text);
  if (latestTurn) return latestTurn.join(' ');
  const compactRoute = localizedCompactRouteReason(text);
  if (compactRoute) return compactRoute;
  const fixed = fixedReason(text);
  if (!fixed) return text;
  if (fixed.waitMs !== null) {
    return t('{{sentence}} (retry in {{wait}})', { sentence: fixed.sentence, wait: waitText(fixed.waitMs) });
  }
  return fixed.code ? `${fixed.sentence} (${fixed.code})` : fixed.sentence;
}
