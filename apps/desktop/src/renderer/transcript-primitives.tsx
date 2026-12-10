import { createContext, useLayoutEffect, useRef, useState, type CSSProperties } from 'react';
import type { TranscriptItem } from './desktop-types';
import { t, uiFormatLocale } from './i18n';
import { uiTimeUnit } from './ui-format';
import { MxIcon } from './MxIcon';
import { copyTextToClipboard } from './text-format';
import { announceStatus } from './status-announcer';
import { lockDecorativeLoops } from './decorative-motion-sync';

/** True inside AgentChatRow, which paints the shared chat bubble time itself. */
export const TranscriptBubbleTimeSuppressedContext = createContext(false);

const tokenFormatters = new Map<string, Intl.NumberFormat>();
export function formatTokenCount(value: number): string {
  const tokens = Math.max(0, Number(value) || 0);
  const locale = uiFormatLocale();
  const key = `${locale}:${tokens >= 1000}`;
  let formatter = tokenFormatters.get(key);
  if (!formatter) {
    formatter = new Intl.NumberFormat(locale, {
      notation: tokens >= 1000 ? 'compact' : 'standard',
      maximumFractionDigits: tokens >= 1000 ? 1 : 0,
    });
    tokenFormatters.set(key, formatter);
  }
  const text = formatter.format(tokens);
  return locale === 'en' ? text.toUpperCase() : text;
}

export function timeMs(value: unknown): number {
  if (typeof value === 'number' && Number.isFinite(value) && value > 0) return value;
  const text = String(value || '').trim();
  if (/^\d+(?:\.\d+)?$/.test(text)) {
    const numeric = Number(text);
    if (Number.isFinite(numeric) && numeric > 0) return numeric;
  }
  const parsed = Date.parse(text);
  return Number.isFinite(parsed) ? parsed : 0;
}

export function formatWorkElapsed(value: unknown): string {
  const elapsed = Math.max(0, Number(value) || 0);
  if (!Number.isFinite(elapsed) || elapsed < 1_000) return '';
  const days = Math.floor(elapsed / 86_400_000);
  const hours = Math.floor((elapsed % 86_400_000) / 3_600_000);
  const minutes = Math.floor((elapsed % 3_600_000) / 60_000);
  const seconds = Math.floor((elapsed % 60_000) / 1_000);
  if (days > 0) return `${uiTimeUnit(days, 'day')} ${uiTimeUnit(hours, 'hour')} ${uiTimeUnit(minutes, 'minute')}`;
  if (hours > 0)
    return `${uiTimeUnit(hours, 'hour')} ${uiTimeUnit(minutes, 'minute')} ${uiTimeUnit(seconds, 'second')}`;
  if (minutes > 0) return `${uiTimeUnit(minutes, 'minute')} ${uiTimeUnit(seconds, 'second')}`;
  return uiTimeUnit(seconds, 'second');
}

/** A running clock read at a glance: seconds under a minute, then minutes alone ("24m"), hours and minutes past an
 *  hour, days and hours past a day. */
export function formatWorkClock(value: unknown): string {
  const elapsed = Math.max(0, Number(value) || 0);
  if (!Number.isFinite(elapsed) || elapsed < 1_000) return '';
  const days = Math.floor(elapsed / 86_400_000);
  const hours = Math.floor((elapsed % 86_400_000) / 3_600_000);
  const minutes = Math.floor((elapsed % 3_600_000) / 60_000);
  if (days > 0) return `${uiTimeUnit(days, 'day')} ${uiTimeUnit(hours, 'hour')}`;
  if (hours > 0) return `${uiTimeUnit(hours, 'hour')} ${uiTimeUnit(minutes, 'minute')}`;
  if (minutes > 0) return uiTimeUnit(minutes, 'minute');
  return uiTimeUnit(Math.floor(elapsed / 1_000), 'second');
}

// CSS measures the shimmer in terminal cells, where CJK characters are wide.
const WIDE_CELL =
  /[\u1100-\u115F\u2E80-\u303E\u3041-\u33FF\u3400-\u4DBF\u4E00-\u9FFF\uA000-\uA4CF\uAC00-\uD7A3\uF900-\uFAFF\uFE30-\uFE6F\uFF00-\uFF60\uFFE0-\uFFE6]/;

function shimmerCells(text: string): number {
  let cells = 0;
  for (const character of text) cells += WIDE_CELL.test(character) ? 2 : 1;
  return cells || 1;
}

export function TextShimmer({ text, active = true }: { text: string; active?: boolean }) {
  return (
    // biome-ignore lint/a11y/useAriaPropsSupportedByRole: aria-label carries the full text while the inner copy is aria-hidden; adding a role would change semantics
    <span
      data-component="text-shimmer"
      data-active={active ? 'true' : 'false'}
      aria-label={text}
      style={{ '--text-shimmer-cells': shimmerCells(text) } as CSSProperties}
    >
      <span key={text} data-slot="text-shimmer-char" data-run={active ? 'true' : 'false'} aria-hidden="true">
        {text}
        {/* The glint's lit copy is CSS content, so the label's text is never doubled. */}
        {active && <span data-slot="text-shimmer-glint" data-text={text} ref={lockDecorativeLoops} />}
      </span>
    </span>
  );
}

export function CopyControl({
  value,
  label,
  labelOptions,
  className,
  tooltipSide = 'top',
}: {
  value: string;
  /** Catalog key; interpolated with `labelOptions`. */
  label: string;
  labelOptions?: Record<string, unknown>;
  className: string;
  tooltipSide?: 'top' | 'bottom' | 'left' | 'right';
}) {
  const copiedTimer = useRef<number | undefined>(undefined);
  const generation = useRef(0);
  const pending = useRef(false);
  const [status, setStatus] = useState<'idle' | 'pending' | 'copied' | 'failed'>('idle');
  // biome-ignore lint/correctness/useExhaustiveDependencies: value is the reset trigger; the body does not read it
  useLayoutEffect(() => {
    pending.current = false;
    setStatus('idle');
    return () => {
      generation.current += 1;
      window.clearTimeout(copiedTimer.current);
    };
  }, [value]);
  const copy = async () => {
    if (!value || pending.current) return;
    const requestGeneration = generation.current;
    pending.current = true;
    window.clearTimeout(copiedTimer.current);
    setStatus('pending');
    try {
      await copyTextToClipboard(value);
      if (requestGeneration !== generation.current) return;
      setStatus('copied');
      announceStatus(t('Copied'));
      copiedTimer.current = window.setTimeout(() => setStatus('idle'), 1_600);
    } catch {
      if (requestGeneration !== generation.current) return;
      setStatus('failed');
      announceStatus(t('Copy failed'));
    } finally {
      if (requestGeneration === generation.current) pending.current = false;
    }
  };
  const copied = status === 'copied';
  let feedback = '';
  if (copied) feedback = t('Copied');
  else if (status === 'failed') feedback = t('Copy failed');
  return (
    <button
      type="button"
      className={className}
      onClick={() => void copy()}
      disabled={!value || status === 'pending'}
      aria-busy={status === 'pending' || undefined}
      aria-label={feedback || t(label, labelOptions)}
      data-copied={copied || undefined}
      data-tooltip={feedback || t(label, labelOptions)}
      data-tooltip-side={tooltipSide}
    >
      {copied ? <MxIcon name="check" size={14} /> : <MxIcon name="copy" size={14} />}
    </button>
  );
}

/** A turn end whose turn a message the user sent now took over (the core's `cause: "message"`). */
export function isTakenOverTurnEnd(item: TranscriptItem): boolean {
  return item.kind === 'turndone' && item.cause === 'message';
}

/** A compaction's divider (or the status line its check leaves): it lands where the working band stood. */
export function isCompactionDivider(item: TranscriptItem | undefined): boolean {
  return item?.kind === 'statusdone' && completionTone(item) === 'compaction';
}

const SESSION_CHANGE_STATUSES = new Set([
  'inherited',
  'model-switched',
  'workflow-switched',
  'orchestration-mode-switched',
]);

/** A row that draws a divider across the thread: a compaction's, or a session-level change's (fork, model,
 *  workflow or delegation switch). */
export function isThreadDivider(item: TranscriptItem | undefined): boolean {
  if (item?.kind !== 'statusdone') return false;
  return SESSION_CHANGE_STATUSES.has(String(item.status || '')) || completionTone(item) === 'compaction';
}

/** The id of the compaction divider standing directly above the working band; '' when another row does. */
export const BandDividerContext = createContext('');

export function completionTone(item: TranscriptItem): 'complete' | 'failed' | 'interrupted' | 'compaction' {
  const label = String(item.label || item.status || '').trim();
  const status = String(item.status || '').toLowerCase();
  // The user's own message took the turn over: an ordinary end, not a stop.
  if (isTakenOverTurnEnd(item)) return 'complete';
  if (status === 'failed' || item.tone === 'error' || /failed|error/i.test(label)) return 'failed';
  if (
    /^(?:cancelled|canceled|aborted|interrupted)$/.test(status) ||
    /cancelled|canceled|aborted|interrupted/i.test(label)
  )
    return 'interrupted';
  // `compacted`: the divider a compaction leaves between its archived rows
  // and the live conversation (e.g. an auto-clear's "Auto-clear complete").
  if (item.kind === 'statusdone' && (status === 'compacted' || /compact/i.test(label))) return 'compaction';
  return 'complete';
}
