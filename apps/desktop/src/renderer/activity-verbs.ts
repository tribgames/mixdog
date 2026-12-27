import { t, uiFormatLocale, type UiLanguage } from './i18n';
import { formatElapsed } from './text-format';
// @ts-expect-error The shared TUI module is plain ESM and has no declaration file.
import { SPINNER_VERBS, spinnerVerbFor } from '../../../../src/tui/spinner-verbs.mjs';

/** The phrases of a turn at work outside English: every one is a catalog key in all 11 locales. */
const LOCALIZED_WORK_PHRASES: string[] = [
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

/** What a mode that is a state, not the turn's work, says for as long as it lasts. */
const MODE_VERB_KEYS: Record<string, string> = {
  compacting: 'Compacting conversation',
  'auto-clear': 'Auto-clearing conversation',
  resuming: 'Resuming conversation',
  'worktree-setup': 'Installing dependencies',
  'task-wait': 'Waiting for tasks',
};

const RESPONSE_PHASE_MODES = new Set(['requesting', 'model-thinking', 'thinking', 'responding']);

export function isResponsePhaseMode(mode: string): boolean {
  return RESPONSE_PHASE_MODES.has(mode);
}

const HAS_LATIN = /[A-Za-z]/;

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
  [/^Rate limited by the provider\b/, 'rate_limited'],
  [/^Provider overloaded\b/, 'overloaded'],
  [/^Provider server error\b/, 'server_error'],
  [/^Provider rejected the sign-in\b/, 'auth'],
  [/^Safety filter refused the reply\b/, 'policy'],
  [/^(Model still thinking|No first response)\b/, 'first_response_timeout'],
  [/^No progress\b/, 'stalled'],
];

// The renderer's own words per reason class of a retry stage.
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
interface RetryStage {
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

interface ReconnectWait {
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

/** The words of a retry for its reason, the retries so far and the seconds left to wait, as far as each is known. */
function retryWords(reasonClass: string, counter: string | undefined, seconds: number | null): string {
  const reason = RETRY_STATUS[reasonClass];
  const base = t(reason ?? 'Reconnecting…');
  if (!counter) return base;
  if (!seconds) return `${base} ${counter}`;
  const time = waitLabel(seconds);
  if (!reason) return t('Reconnecting… {{attempt}} · retry in {{time}}', { attempt: counter, time });
  if (reasonClass === 'rate_limited') {
    return t('Waiting on the provider’s request limit… {{attempt}} · retry in {{time}}', { attempt: counter, time });
  }
  return `${base} ${counter} · ${t('retry in {{time}}', { time })}`;
}

/** The live status of a structured provider retry, in the renderer's words
 *  from its reason class, attempt and limit; null (the band keeps its working
 *  verb) before FIRST_SHOWN_RETRY. */
function retryStageVerb(stage: RetryStage, wait: ReconnectWait): string | null {
  const attempt = Number(stage.attempt);
  if (!(attempt >= FIRST_SHOWN_RETRY)) return null;
  const max = Number(stage.max);
  const counter = Number.isFinite(max) && max > 0 ? `${attempt}/${max}` : String(attempt);
  return retryWords(String(stage.reasonClass || ''), counter, stageWaitSeconds(wait));
}

/** A retry stage without structured fields (an older core) shows the engine's
 *  line: English as authored with the wait recounted locally; other languages
 *  get the localized "Reconnecting…" plus the attempt counter and the
 *  remaining wait when the text has them. */
function reconnectActivityVerb(runtimeVerb: string, language: UiLanguage, wait: ReconnectWait): string {
  const text = String(runtimeVerb || '').trim();
  const seconds = remainingWaitSeconds(text, wait);
  if (language === 'en') {
    if (seconds === null) return text || t('Working');
    return text.replace(RETRY_WAIT_TAIL, seconds > 0 ? ` in ${waitLabel(seconds)}` : '');
  }
  const attempt = /(\d+)\s*\/\s*(\d+)/.exec(text);
  const reasonClass = RETRY_REASONS.find(([pattern]) => pattern.test(text))?.[1] ?? '';
  const counter = attempt ? `${attempt[1]}/${attempt[2]}` : /\bretry (\d+)\b/.exec(text)?.[1];
  return retryWords(reasonClass, counter, seconds);
}

/** The phrase of the turn that began at `since`: the time alone turns it to another, never what the turn does meanwhile. */
export function workPhrase(since: number, now: number, language: UiLanguage = uiFormatLocale()): string {
  const pool = language === 'en' ? SPINNER_VERBS : LOCALIZED_WORK_PHRASES;
  return localizedOrFallback(String(spinnerVerbFor(since, now, pool)), language);
}

/** What the turn's state says in place of its phrase (a compaction, a retry, a stall, the stop); null while it works. */
export function activityVerb({
  mode,
  runtimeVerb = '',
  retryKey = '',
  retryInMs,
  retry,
  response,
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
  response?: 'waiting' | 'quiet';
  now: number;
  language?: UiLanguage;
}): string | null {
  if (mode === 'stopping') return localizedOrFallback('Stopping…', language);
  const state = MODE_VERB_KEYS[mode];
  if (state) return localizedOrFallback(state, language);
  if (mode === 'reconnecting') {
    if (retry?.attempt === undefined) return reconnectActivityVerb(runtimeVerb, language, { retryKey, retryInMs, now });
    const status = retryStageVerb(retry, { retryKey, retryInMs, now });
    if (status !== null) return status;
  }
  if (isResponsePhaseMode(mode) && response) {
    // One verb for the whole silence: changing it every second restarted its sweep.
    return localizedOrFallback(response === 'waiting' ? 'Waiting for response' : 'Still thinking', language);
  }
  return null;
}

/** What the working line says behind its numbers while the model thinks. */
export function thinkingLabel(language: UiLanguage = uiFormatLocale()): string {
  return t('Thinking (spinner)', { defaultValue: language === 'en' ? 'Thinking' : t('Thinking') });
}
