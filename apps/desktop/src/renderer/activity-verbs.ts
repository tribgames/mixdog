import { t, uiFormatLocale, type UiLanguage } from './i18n';
import { formatElapsed, formatElapsedOrZero } from './text-format';
// @ts-expect-error The shared TUI module is plain ESM and has no declaration file.
import { SPINNER_MODE_OVERRIDE_VERBS, SPINNER_VERBS, spinnerVerbFor } from '../../../../src/tui/spinner-verbs.mjs';

/** Pool used outside English: every entry is a catalog key in all 11 locales. */
export const LOCALIZED_ACTIVITY_VERBS: string[] = [
  'Thinking',
  'Pondering',
  'Musing',
  'Mulling',
  'Ruminating',
  'Contemplating',
  'Considering',
  'Deliberating',
  'Cogitating',
  'Inferring',
  'Ideating',
  'Envisioning',
];

/** Catalog keys for the state modes; the shared table may carry a surface-specific
 *  (Korean) string for `task-wait` that is not a key. */
const MODE_VERB_KEYS: Record<string, string> = {
  compacting: 'Compacting conversation',
  'auto-clear': 'Auto-clearing conversation',
  resuming: 'Resuming conversation',
  'task-wait': 'Waiting for tasks',
  'model-thinking': 'Model thinking',
};

const RESPONSE_PHASE_MODES = new Set(['requesting', 'model-thinking', 'thinking', 'responding']);

export function isResponsePhaseMode(mode: string): boolean {
  return RESPONSE_PHASE_MODES.has(mode);
}

export type ResponsePhaseVerb = { phase: 'waiting' } | { phase: 'quiet'; elapsedMs: number };
const HAS_LATIN = /[A-Za-z]/;

export function activityVerbPool(language: UiLanguage = uiFormatLocale()): string[] {
  return language === 'en' ? (SPINNER_VERBS as string[]) : LOCALIZED_ACTIVITY_VERBS;
}

function localizedOrFallback(key: string, language: UiLanguage): string {
  const text = t(key);
  // An untranslated key echoes itself: outside English fall back to a localized word.
  if (language !== 'en' && text === key && HAS_LATIN.test(text)) return t('Working');
  return text;
}

// The wait tail of an engine retry status line (`… in 210s`, `… in 3m`).
const RETRY_WAIT_TAIL = /\s+in (\d+)(ms|s|m)$/;

// The engine's reason phrases (`reason_text` in the core's retry stage); anything else is a lost connection.
const RETRY_REASONS: [RegExp, string][] = [
  [/^Rate limited by the provider\b/, 'Waiting on the provider’s request limit…'],
  [/^Provider overloaded\b/, 'Provider overloaded…'],
  [/^Provider server error\b/, 'Provider server error…'],
  [/^Provider rejected the sign-in\b/, 'Provider rejected the sign-in…'],
  [/^Safety filter refused the reply\b/, 'Safety filter refused the reply…'],
  [/^(Model still thinking|No first response)\b/, 'No response from the provider yet…'],
  [/^No progress\b/, 'Provider stopped sending data…'],
];

// The renderer's own words per reason class of a structured retry stage.
const RETRY_STATUS: Record<string, string> = {
  rate_limited: 'Waiting on the provider’s request limit…',
  overloaded: 'Provider overloaded…',
  server_error: 'Provider server error…',
  auth: 'Provider rejected the sign-in…',
  policy: 'Safety filter refused the reply…',
  first_response_timeout: 'No response from the provider yet…',
  stalled: 'Provider stopped sending data…',
};

/** The structured fields a retry stage carries on the spinner (core `reconnecting` stage). */
export interface RetryStage {
  reasonClass?: string;
  /** The core's retry number: 1 is the first retry. */
  attempt?: number;
  /** Retries allowed; null when unbounded. */
  max?: number | null;
}

/** The first retry the band announces: a single blip (retry 1) is not news. */
const FIRST_SHOWN_RETRY = 2;

const waitLabel = (seconds: number) => formatElapsed(seconds * 1_000);
const retryDeadlines = new Map<string, number>();

function localRetryDeadline(key: string, retryInMs: number, now: number): number {
  for (const [other, deadline] of retryDeadlines) if (other !== key && deadline <= now) retryDeadlines.delete(other);
  const known = retryDeadlines.get(key);
  if (known !== undefined) return known;
  const deadline = now + Math.max(0, retryInMs);
  retryDeadlines.set(key, deadline);
  return deadline;
}

export interface ReconnectWait {
  /** Identifies one retry wait (the runtime's own next-attempt stamp); never compared to this clock. */
  retryKey?: string;
  /** Remaining wait when the runtime published this retry state. */
  retryInMs?: number;
  now?: number;
}

/** Whole seconds still to wait: from the locally anchored deadline when the
 *  surface knows the retry (so every repaint recomputes it), else from the
 *  text's tail as authored. 0 once the wait is over; null when neither names one. */
function remainingWaitSeconds(text: string, { retryKey = '', retryInMs, now = Date.now() }: ReconnectWait) {
  const tail = RETRY_WAIT_TAIL.exec(text);
  if (!tail) return null;
  if (retryKey && Number.isFinite(retryInMs)) {
    const left = localRetryDeadline(retryKey, Number(retryInMs), now) - now;
    return left > 0 ? Math.max(1, Math.round(left / 1_000)) : 0;
  }
  const value = Number(tail[1]);
  if (tail[2] === 'm') return value * 60;
  return tail[2] === 's' ? value : Math.ceil(value / 1_000);
}

/** Whole seconds left of a structured retry's wait, anchored locally on first sight; 0 when it names none or is over. */
function stageWaitSeconds({ retryKey = '', retryInMs, now = Date.now() }: ReconnectWait): number {
  const published = Number(retryInMs);
  if (!Number.isFinite(published) || published <= 0) return 0;
  const left = retryKey ? localRetryDeadline(retryKey, published, now) - now : published;
  return left > 0 ? Math.max(1, Math.round(left / 1_000)) : 0;
}

/** The live status of a structured provider retry, in the renderer's words
 *  from its reason class, attempt and limit; null (the band keeps its working
 *  verb) before FIRST_SHOWN_RETRY. */
export function retryStageVerb(stage: RetryStage, wait: ReconnectWait = {}): string | null {
  const attempt = Number(stage.attempt);
  if (!(attempt >= FIRST_SHOWN_RETRY)) return null;
  const max = Number(stage.max);
  const counter = Number.isFinite(max) && max > 0 ? `${attempt}/${max}` : String(attempt);
  const reason = RETRY_STATUS[String(stage.reasonClass || '')];
  const seconds = stageWaitSeconds(wait);
  if (!seconds) return `${t(reason ?? 'Reconnecting…')} ${counter}`;
  const time = waitLabel(seconds);
  if (!reason) return t('Reconnecting… {{attempt}} · retry in {{time}}', { attempt: counter, time });
  if (stage.reasonClass === 'rate_limited') {
    return t('Waiting on the provider’s request limit… {{attempt}} · retry in {{time}}', { attempt: counter, time });
  }
  return `${t(reason)} ${counter} · ${t('retry in {{time}}', { time })}`;
}

/** A retry stage without structured fields (an older core) shows the engine's
 *  line: English as authored with the wait recounted locally; other languages
 *  get the localized "Reconnecting…" plus the attempt counter and the
 *  remaining wait when the text has them. */
export function reconnectActivityVerb(
  runtimeVerb: string,
  language: UiLanguage = uiFormatLocale(),
  wait: ReconnectWait = {}
): string {
  const text = String(runtimeVerb || '').trim();
  const seconds = remainingWaitSeconds(text, wait);
  if (language === 'en') {
    if (seconds === null) return text || t('Working');
    return text.replace(RETRY_WAIT_TAIL, seconds > 0 ? ` in ${waitLabel(seconds)}` : '');
  }
  const attempt = /(\d+)\s*\/\s*(\d+)/.exec(text);
  const reason = RETRY_REASONS.find(([pattern]) => pattern.test(text))?.[1];
  const base = reason ? t(reason) : t('Reconnecting…');
  const counter = attempt ? `${attempt[1]}/${attempt[2]}` : /\bretry (\d+)\b/.exec(text)?.[1];
  if (!counter) return base;
  if (!seconds) return `${base} ${counter}`;
  const time = waitLabel(seconds);
  if (!reason || reason === RETRY_REASONS[0][1]) {
    const key = reason
      ? 'Waiting on the provider’s request limit… {{attempt}} · retry in {{time}}'
      : 'Reconnecting… {{attempt}} · retry in {{time}}';
    return t(key, { attempt: counter, time });
  }
  return `${base} ${counter} · ${t('retry in {{time}}', { time })}`;
}

export function activityVerb({
  mode,
  runtimeVerb = '',
  retryKey = '',
  retryInMs,
  retry,
  response,
  anchor,
  now,
  language = uiFormatLocale(),
}: {
  mode: string;
  runtimeVerb?: string;
  /** Identity of a reconnect wait; '' when none. */
  retryKey?: string;
  /** That wait's remaining time at publish (runtime-relative ms). */
  retryInMs?: number;
  /** The retry stage's structured fields; absent from an older core. */
  retry?: RetryStage;
  /** Stalled response state, passed only once the quiet/stall signal is active. */
  response?: ResponsePhaseVerb;
  anchor: number;
  now: number;
  language?: UiLanguage;
}): string {
  if (mode === 'stopping') return localizedOrFallback('Stopping…', language);
  if (mode !== 'model-thinking' && SPINNER_MODE_OVERRIDE_VERBS[mode]) {
    const key = MODE_VERB_KEYS[mode] || String(SPINNER_MODE_OVERRIDE_VERBS[mode]);
    return localizedOrFallback(key, language);
  }
  if (mode === 'reconnecting') {
    if (retry?.attempt === undefined) return reconnectActivityVerb(runtimeVerb, language, { retryKey, retryInMs, now });
    const status = retryStageVerb(retry, { retryKey, retryInMs, now });
    if (status !== null) return status;
  }
  if (isResponsePhaseMode(mode) && response) {
    if (response.phase === 'waiting') return localizedOrFallback('Waiting for response', language);
    if (response.phase === 'quiet') {
      return t('No new response for {{duration}}', { duration: formatElapsedOrZero(response.elapsedMs) });
    }
  }
  if (mode === 'model-thinking') return localizedOrFallback(MODE_VERB_KEYS['model-thinking'], language);
  return localizedOrFallback(String(spinnerVerbFor(anchor, now, activityVerbPool(language))), language);
}

/** The "thinking" part of the byline. The effort word is the model chip's own
 *  name ("High"), kept spelled like the chip; the surrounding words localize. */
export function thinkingEffortLabel(effortWord: string, language: UiLanguage = uiFormatLocale()): string {
  if (effortWord) return t('Thinking ({{effort}})', { effort: effortWord });
  return t('Thinking (spinner)', { defaultValue: language === 'en' ? 'Thinking' : t('Thinking') });
}
