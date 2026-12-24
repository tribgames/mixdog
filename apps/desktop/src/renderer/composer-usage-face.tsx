import { RotateCw } from 'lucide-react';
import type { CSSProperties, ReactNode } from 'react';
import type {
  ContextFace,
  ContextTokens,
  UsageAmount,
  UsageFace,
  UsageGraph,
  UsageName,
  UsageReset,
} from './composer-layout';
import './composer-usage-face.css';
import { t, uiFormatLocale } from './i18n';
import { ProviderIcon } from './provider-display';
import { clockText } from './time-format-preference';
import { useClockStyle } from './transcript-message-time';
import { usageCompact } from './usage-format';
import type { UsageLimit } from './usage-limits';
import { displayUsagePercent, usageShareText, usageToneClass } from './usage-percent';
import { usageWindowWords } from './usage-pin-entries';
import { nextUsageResetTextAt, usageResetLetters } from './usage-reset-time';
import { usageResetSchedule } from './usage-window-text';
import { useClockForNext } from './use-clock';
import type { ProviderLimit, ProviderUsage } from './use-provider-usage';

function midnightAfter(time: number, days: number): number {
  const day = new Date(time);
  return new Date(day.getFullYear(), day.getMonth(), day.getDate() + days).getTime();
}

/** The moment of a reset: its clock time today, the weekday before it within the week, its date alone beyond. */
function resetClockText(resetAt: number, now: number): string {
  const at = new Date(resetAt);
  const locale = uiFormatLocale();
  if (resetAt >= midnightAfter(now, 7)) {
    return new Intl.DateTimeFormat(locale, { month: 'short', day: 'numeric' }).format(at);
  }
  const time = clockText(at, locale);
  if (resetAt < midnightAfter(now, 1)) return time;
  return `${new Intl.DateTimeFormat(locale, { weekday: 'short' }).format(at)} ${time}`;
}

type LimitReset = Pick<UsageLimit, 'resetAt' | 'resetOverride'>;

/** A limit's reset time in the given form, renewed when it next reads differently; '' for none. */
function useResetText({ resetAt, resetOverride }: LimitReset, form: UsageReset | null): string {
  const shown = form !== null && resetAt !== null && resetOverride === null;
  useClockStyle();
  const now = useClockForNext(shown, (clock) => {
    if (!shown || clock >= resetAt) return null;
    return form === 'clock' ? Math.min(midnightAfter(clock, 1), resetAt) : nextUsageResetTextAt(resetAt, clock);
  });
  if (form === null) return '';
  if (!shown) return resetOverride ?? '';
  const { state, time } = usageResetSchedule(resetAt);
  if (state !== 'in') return '—';
  if (form === 'clock') return resetClockText(resetAt, now);
  return form === 'letters' || form === 'mark-letters' ? usageResetLetters(resetAt - Date.now()) : time;
}

function Part({ part, tone = '', children }: { part: string; tone?: string; children: ReactNode }) {
  return (
    <span className={`usage-part${tone}`} data-part={part}>
      {children}
    </span>
  );
}

export function UsageLogoPart({ provider }: { provider: string }) {
  return (
    <Part part="logo">
      <ProviderIcon provider={provider} />
    </Part>
  );
}

export function UsageNamePart({ name, form }: { name: string; form: UsageName }) {
  return <Part part="name">{form === 'words' ? usageWindowWords(name) : name}</Part>;
}

/** How many of `all` marks are lit: one from the first use on, all of them only at the limit. */
function litMarks(used: number, all: number): number {
  return used >= 100 ? all : Math.min(all - 1, Math.ceil((used * all) / 100));
}

const MARKS = [1, 2, 3, 4, 5, 6, 7, 8];

function Marks({ used, all }: { used: number; all: number }) {
  const lit = litMarks(used, all);
  return MARKS.slice(0, all).map((mark) => <i key={mark} data-lit={mark <= lit || undefined} />);
}

/** A stroke over its own track; none at 0, where a round end would still draw a dot. */
function Arc({ used, path }: { used: number; path: ReactNode }) {
  return (
    <>
      <g className="usage-graph-track">{path}</g>
      {used > 0 && (
        <g className="usage-graph-fill" strokeDasharray={`${used} 200`}>
          {path}
        </g>
      )}
    </>
  );
}

function graphOf(graph: UsageGraph, used: number): ReactNode {
  switch (graph) {
    case 'blocks':
      return <Marks used={used} all={8} />;
    case 'dots':
    case 'steps':
      return <Marks used={used} all={5} />;
    case 'ring':
      return (
        <svg width="15" height="15" viewBox="0 0 20 20" aria-hidden="true">
          <Arc used={used} path={<circle cx="10" cy="10" r="8" pathLength="100" transform="rotate(-90 10 10)" />} />
        </svg>
      );
    case 'pie':
      return (
        <svg width="15" height="15" viewBox="0 0 20 20" aria-hidden="true">
          <circle className="usage-graph-plate" cx="10" cy="10" r="9" />
          <circle
            className="usage-graph-fill"
            cx="10"
            cy="10"
            r="4.5"
            pathLength="100"
            strokeDasharray={`${used} 100`}
            transform="rotate(-90 10 10)"
          />
        </svg>
      );
    case 'half':
      return (
        <svg width="20" height="12" viewBox="0 0 20 12" aria-hidden="true">
          <Arc used={used} path={<path d="M2 10.5a8 8 0 0 1 16 0" pathLength="100" />} />
        </svg>
      );
    default:
      return null;
  }
}

/** A share of a limit, or of the context window (`of`), drawn. */
export function UsageGraphPart({
  graph,
  percent,
  of = 'usage',
}: {
  graph: UsageGraph;
  percent: number | null;
  of?: 'usage' | 'context';
}) {
  const used = percent ?? 0;
  return (
    <span
      className={`usage-part${usageToneClass(percent)}`}
      data-part="graph"
      data-graph={graph}
      data-of={of}
      role="img"
      aria-label={usedWords(percent)}
      style={{ '--usage-graph-share': `${used}%` } as CSSProperties}
    >
      {graphOf(graph, used)}
    </span>
  );
}

function usedWords(percent: number | null): string {
  const shown = displayUsagePercent(percent);
  return shown === null ? '—' : t('{{percent}}% used', { percent: shown });
}

export function UsageAmountPart({ percent, form }: { percent: number | null; form: UsageAmount }) {
  const shown = displayUsagePercent(percent);
  const left = form === 'left' && shown !== null;
  const figure = left ? `${100 - shown}%` : usageShareText(percent);
  const [before, after] = (left ? t('{{left}} left', { left: figure }) : figure).split(figure);
  return (
    <Part part="amount" tone={usageToneClass(percent)}>
      {before}
      <b>{figure}</b>
      {after}
    </Part>
  );
}

function ResetPart({ text, form }: { text: string; form: UsageReset }) {
  return (
    <Part part="reset">
      {(form === 'mark' || form === 'mark-letters') && <RotateCw size={12} aria-hidden="true" />}
      {text}
    </Part>
  );
}

export function UsageResetPart({ limit, form }: { limit: LimitReset; form: UsageReset }) {
  const text = useResetText(limit, form);
  return text ? <ResetPart text={text} form={form} /> : null;
}

export function ContextTokensPart({ used, limit, form }: { used: number; limit: number; form: ContextTokens }) {
  return (
    <Part part="tokens">
      <b>{usageCompact(used)}</b>
      {form === 'of' && limit > 0 && ` / ${usageCompact(limit)}`}
    </Part>
  );
}

/** The limit used the most among those the model in use counts against, else among all. */
export function mostUsedLimit(limits: readonly ProviderLimit[]): ProviderLimit | undefined {
  const counted = limits.filter((limit) => limit.counts);
  return (counted.length > 0 ? counted : limits).reduce<ProviderLimit | undefined>(
    (most, limit) => (most && (most.percent ?? -1) >= (limit.percent ?? -1) ? most : limit),
    undefined
  );
}

/** The limits a face shows; picked ones that are all gone fall back to the one used the most. */
export function shownUsageLimits(
  limits: readonly ProviderLimit[],
  pick: UsageFace['limits']
): readonly ProviderLimit[] {
  if (pick === 'all') return limits;
  const picked = pick === 'most' ? [] : limits.filter((limit) => pick.includes(limit.key));
  if (picked.length > 0) return picked;
  const most = mostUsedLimit(limits);
  return most ? [most] : [];
}

/** One limit's parts, and its whole reading in words, which narrowing never cuts. */
function LimitFace({
  limit,
  face,
  provider,
  most,
}: {
  limit: ProviderLimit;
  face: UsageFace;
  /** Whose logo stands with this limit; null on every limit but the first. */
  provider: string | null;
  most: boolean;
}) {
  const reset = useResetText(limit, face.reset);
  const parts: Record<UsageFace['order'][number], ReactNode> = {
    logo: face.logo && provider !== null && <UsageLogoPart key="logo" provider={provider} />,
    name: face.name && <UsageNamePart key="name" name={limit.name} form={face.name} />,
    graph: face.graph && <UsageGraphPart key="graph" graph={face.graph} percent={limit.percent} />,
    amount: face.amount && <UsageAmountPart key="amount" percent={limit.percent} form={face.amount} />,
    reset: face.reset && reset && <ResetPart key="reset" text={reset} form={face.reset} />,
  };
  const words = [`${usageWindowWords(limit.name)} ${usedWords(limit.percent)}`];
  const { time } = usageResetSchedule(reset ? limit.resetAt : null);
  if (time) {
    // The words change with the shown text alone: beside a clock time, a countdown would stand still till midnight.
    const at = face.reset === 'clock';
    words.push(`(${at ? t('resets {{time}}', { time: reset }) : t('resets in {{time}}', { time })})`);
  }
  return (
    <span className="usage-face-limit" data-most={most || undefined}>
      <span className="sr-only">{words.join(' ')}</span>
      <span className="usage-face-parts" aria-hidden="true">
        {face.order.map((part) => parts[part])}
      </span>
    </span>
  );
}

/** A provider's usage in the chosen face. An ancestor's `data-composer-fold` (1 to 5) narrows it by style alone. */
export function UsageFaceView({ usage, face }: { usage: ProviderUsage; face: UsageFace }) {
  const limits = shownUsageLimits(usage.limits, face.limits);
  const most = mostUsedLimit(limits);
  return (
    <span className="usage-face" data-of="usage" data-several={limits.length > 1 || undefined}>
      <span className="sr-only">{usage.label}</span>
      {limits.map((limit, index) => [
        index > 0 && <i key={`${limit.id}:divider`} className="usage-face-divider" />,
        <LimitFace
          key={limit.id}
          limit={limit}
          face={face}
          provider={index === 0 ? usage.provider : null}
          most={limit === most}
        />,
      ])}
    </span>
  );
}

/** The context window's fill in the chosen face; narrows as UsageFaceView. */
export function ContextFaceView({
  percent,
  used,
  limit,
  face,
}: {
  percent: number | null;
  used: number | null;
  /** The window in tokens; 0 while it is not known. */
  limit: number;
  face: ContextFace;
}) {
  if (percent === null && used === null) return null;
  const parts: Record<ContextFace['order'][number], ReactNode> = {
    graph: face.graph && <UsageGraphPart key="graph" graph={face.graph} percent={percent} of="context" />,
    amount: face.amount && <UsageAmountPart key="amount" percent={percent} form={face.amount} />,
    tokens: face.tokens && used !== null && (
      <ContextTokensPart key="tokens" used={used} limit={limit} form={face.tokens} />
    ),
  };
  const tokens = used === null ? '' : `${usageCompact(used)}${limit > 0 ? ` / ${usageCompact(limit)}` : ''}`;
  const share = displayUsagePercent(percent);
  const words = share === null ? t('Context usage') : t('Context {{value0}}% used', { value0: share });
  return (
    <span className="usage-face" data-of="context">
      <span className="sr-only">{[words, tokens].filter(Boolean).join(' · ')}</span>
      <span className="usage-face-parts" aria-hidden="true">
        {face.order.map((part) => parts[part])}
      </span>
    </span>
  );
}
