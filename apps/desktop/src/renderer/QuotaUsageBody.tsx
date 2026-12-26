import { useEffect, useLayoutEffect, useMemo, useRef, useState } from 'react';
import {
  ChartPie,
  ChevronDown,
  ChevronLeft,
  ChevronRight,
  CircleDollarSign,
  CircleDot,
  Gauge,
  Hash,
  TimerOff,
} from 'lucide-react';
import { Coin } from './composer-usage-readout';
import type { DayRange } from './DateRangePicker';
import { ErrorNotice } from './ErrorNotice';
import { t, uiFormatLocale } from './i18n';
import { timeFormatOptions } from './time-format-preference';
import { useMediaBand } from './use-responsive-shell-bands';
import { OpenSelect } from './OpenSelect';
import { customProviderDisplayNames, resolveProviderDisplayName } from './model-catalog';
import { ProviderIcon } from './provider-display';
import { type SidebarReferenceKey, useSidebarReferences } from './sidebar-reference-cache';
import { QuotaTrend } from './QuotaTrend';
import {
  quotaClock,
  quotaPace,
  quotaPercent,
  quotaSeries,
  quotaTone,
  quotaUnattributedNote,
  quotaValue,
  quotaValueBreakdown,
  quotaValueCaution,
} from './quota-usage-model';
import {
  cachedQuotaAnswer,
  openingQuotaQuestion,
  quotaHistoryQuestion,
  readQuotaAnswer,
  rememberQuotaAnswer,
  type QuotaApi,
} from './quota-usage-cache';
import { record, rows } from './record-utils';
import { usageMoney, usageProviderLabel } from './usage-format';
import { UsagePeriodControls, usagePeriodOptions } from './UsagePeriodControls';
import { formatUsageResetRemaining } from './usage-reset-time';
import {
  BlankRouteCells,
  FigureMark,
  figureName,
  ModelNameCell,
  PHONE_TABLE_QUERY,
  RouteCells,
  StatCard,
  usageModelTitle,
} from './UsageStatsSurface';
import { usageModelKey } from './usage-model-tier';
import { useBotOrder } from './bot-order-store';
import { subscriptionLabel, subscriptionOrder } from './subscription-providers';
import {
  StatsValue,
  localDayKey,
  periodLabel,
  statsCount,
  statsNumber,
  trendPeriodLabel,
  type Row,
  type StatsView,
} from './usage-stats-model';
import { clearQuotaFocus, writeQuotaSubscription } from './usage-surface-mode';
import { subscribeAccountSwitches } from './usage-dashboard-store';
import { emptyStateHost } from './empty-state-host';

type QuotaView = StatsView | 'window';
type QuotaQuery = {
  provider: string;
  account: string;
  window: string;
  view: QuotaView;
  anchor?: string;
  dates?: DayRange;
};
type CardSpec = { label: string; value: string; note?: string; tone?: string; detail?: string };

const HOUR_MS = 60 * 60 * 1000;
const DAY_MS = 24 * HOUR_MS;
const ACCOUNT_SEPARATOR = '\u0000';

function quotaArgs(query: QuotaQuery): Row {
  return {
    provider: query.provider,
    account: query.account,
    window: query.window,
    view: query.view,
    ...(query.anchor ? { anchor: query.anchor } : {}),
    ...query.dates,
  };
}

function subscriptionName(provider: string, providerNames: Record<string, string>): string {
  return subscriptionLabel(provider) ?? usageProviderLabel(resolveProviderDisplayName(provider, providerNames));
}

/** The width below which the window history spells its dates in numbers (the stylesheet's 900px block). */
const COMPACT_HISTORY_QUERY = '(max-width: 900px)';

/** A window's span; compact spells the dates in numbers, without years or the hour's leading zero, so a narrow row keeps it short. */
function rangeLabel(fromMs: unknown, toMs: unknown, compact = false): string {
  if (compact) {
    const format = new Intl.DateTimeFormat(uiFormatLocale(), {
      month: 'numeric',
      day: 'numeric',
      hour: 'numeric',
      minute: '2-digit',
      ...timeFormatOptions(),
    });
    const from = new Date(statsNumber(fromMs));
    const to = new Date(statsNumber(toMs));
    if (from.getFullYear() === to.getFullYear()) return format.formatRange(from, to);
    // A span across New Year makes formatRange spell both years; a window lasts
    // days, so its dates alone are unambiguous.
    const separator = format.formatRangeToParts(from, to).find((part) => part.source === 'shared')?.value;
    return `${format.format(from)}${separator}${format.format(to)}`;
  }
  return trendPeriodLabel({
    fromMs: statsNumber(fromMs),
    toMs: statsNumber(toMs),
    startDay: '',
    endDay: '',
    label: '',
  });
}

function QuotaMix({
  models,
  outside,
  unattributed,
  remaining,
  provider,
  seriesInk,
  loading,
}: {
  models: Row[];
  outside: number;
  unattributed: number;
  remaining: number | null;
  provider: string;
  seriesInk: (model: string) => string;
  loading: boolean;
}) {
  const parts: { key: string; ink: string; label: string; value: number; title?: string }[] = [
    ...models
      .filter((row) => statsNumber(row.consumed) > 0)
      .map((row) => ({
        key: usageModelKey(row),
        ink: seriesInk(usageModelKey(row)),
        label: usageModelTitle(row, provider),
        value: statsNumber(row.consumed),
      })),
    ...(outside > 0 ? [{ key: 'outside', ink: 'outside', label: t('Outside Mixdog'), value: outside }] : []),
    ...(unattributed > 0
      ? [
          {
            key: 'unattributed',
            ink: 'unattributed',
            label: t('Unattributed'),
            value: unattributed,
            title: quotaUnattributedNote(),
          },
        ]
      : []),
    ...(remaining !== null ? [{ key: 'remaining', ink: 'remaining', label: t('Remaining'), value: remaining }] : []),
  ];
  const total = parts.reduce((sum, part) => sum + part.value, 0);
  return (
    <section className="stats-mix quota-mix">
      <header>
        <h4>{t('Consumption mix')}</h4>
        <span title={t('Model shares are estimates split by list-price value.')}>{t('Estimated')}</span>
      </header>
      <div className={`stats-mix-bar${loading ? ' usage-skeleton' : ''}`} role="img" aria-label={t('Consumption mix')}>
        {total > 0 ? (
          parts
            .filter((part) => part.value > 0)
            .map((part) => (
              <i key={part.key} data-series={part.ink} style={{ width: `${(part.value / total) * 100}%` }} />
            ))
        ) : (
          <i data-part="empty" style={{ width: '100%' }} />
        )}
      </div>
      <ul>
        {parts.map((part) => (
          <li key={part.key} title={part.title}>
            <i data-series={part.ink} aria-hidden="true" />
            {part.label}
            <b>
              <StatsValue value={quotaPercent(part.value)} loading={loading} />
            </b>
          </li>
        ))}
      </ul>
    </section>
  );
}

function ShareCell({ value, figures }: { value: unknown; figures: boolean }) {
  const share = quotaPercent(value);
  return (
    <td className="stats-share-cell" aria-label={figureName(figures, t('Share'), share)}>
      {figures && <FigureMark mark={ChartPie} label={t('Share')} />}
      {share}
    </td>
  );
}

/** Marks a subscription table's shell `data-tight` with the first step whose
 *  columns fit, none while they fit as they are: "wrap" lets headers and a
 *  window's range wrap between words and the first column hug its content,
 *  "break" also lets a header break inside a word. Auto table layout cannot rank
 *  that itself: a header allowed to break hands the width it frees to the first
 *  column's share before its own words, at every width. */
function useTightColumns<T extends HTMLElement>() {
  const ref = useRef<T>(null);
  useLayoutEffect(() => {
    const shell = ref.current;
    if (!shell) return undefined;
    const fit = () => {
      shell.removeAttribute('data-tight');
      for (const step of ['wrap', 'break']) {
        if (shell.scrollWidth <= shell.clientWidth) return;
        shell.setAttribute('data-tight', step);
      }
    };
    fit();
    document.fonts?.addEventListener('loadingdone', fit);
    // A resize refits a frame later: refitting changes the shell's height, which
    // inside the observer's own delivery is a resize loop.
    let frame = 0;
    const observer =
      typeof ResizeObserver === 'undefined'
        ? null
        : new ResizeObserver(() => {
            cancelAnimationFrame(frame);
            frame = requestAnimationFrame(fit);
          });
    observer?.observe(shell);
    return () => {
      cancelAnimationFrame(frame);
      observer?.disconnect();
      document.fonts?.removeEventListener('loadingdone', fit);
    };
  });
  return ref;
}

/** Laid out like token usage: the subscription's own row with its totals,
 *  its models beneath it, each with the share of the limit it used. */
function QuotaTable({
  provider,
  providerNames,
  totals,
  summary,
  consumed,
  models,
  outside,
  unattributed,
  loading,
}: {
  provider: string;
  providerNames: Record<string, string>;
  totals: Row;
  summary: Row;
  /** Share of the limit used in the period: by Mixdog, from outside it and what the readings cannot assign. */
  consumed: number;
  models: Row[];
  outside: number;
  unattributed: number;
  loading: boolean;
}) {
  const [open, setOpen] = useState(true);
  // On a phone each row reads as two lines; the header band then only keys the
  // marks, and each figure names itself to assistive technology.
  const figures = useMediaBand(PHONE_TABLE_QUERY);
  const outsideValue = summary.outsideCostUsd == null ? '—' : usageMoney(summary.outsideCostUsd);
  const shell = useTightColumns<HTMLDivElement>();
  return (
    <div className="usage-table-shell" ref={shell}>
      <table
        className={`usage-table stats-table quota-table${figures ? ' usage-two-line' : ''}`}
        aria-label={t('OAuth usage')}
        inert={loading ? true : undefined}
      >
        <thead aria-hidden={figures || undefined}>
          <tr>
            <th scope="col">{t('Provider')}</th>
            <th
              scope="col"
              className="stats-share-col"
              title={t('Model shares are estimates split by list-price value.')}
            >
              {figures && <FigureMark mark={ChartPie} label={t('Share')} />}
              {t('Share')}
            </th>
            <th scope="col">
              {figures && <FigureMark mark={Hash} label={t('Requests')} />}
              {t('Requests')}
            </th>
            <th scope="col" className="stats-optional" title={t('Speed')}>
              {figures && <FigureMark mark={Gauge} label="tok/s" />}
              tok/s
            </th>
            <th scope="col" className="stats-breakdown" title={t('Fresh input plus cache writes')}>
              {t('Input')}
            </th>
            <th scope="col" className="stats-breakdown">
              {t('Output')}
            </th>
            <th scope="col" className="stats-breakdown">
              {t('Cache hits')}
            </th>
            <th scope="col" className="stats-optional">
              {t('Hit rate')}
            </th>
            <th scope="col" className="stats-total-cell">
              {figures && <FigureMark mark={Coin} label={t('Tokens')} />}
              {t('Tokens')}
            </th>
            <th scope="col" className="stats-cost-cell" title={t('List-price value')}>
              {t('Est. value')}
            </th>
          </tr>
        </thead>
        {(models.length > 0 || outside > 0 || unattributed > 0) && (
          <tbody className="stats-provider" data-usage-provider={provider} data-open={open ? 'true' : 'false'}>
            <tr className="stats-provider-row">
              <td className="stats-provider-cell">
                <button
                  type="button"
                  className="stats-provider-toggle"
                  aria-expanded={open}
                  onClick={() => setOpen((current) => !current)}
                >
                  <b>{subscriptionName(provider, providerNames)}</b>
                  <ChevronDown className="stats-provider-chevron" aria-hidden="true" />
                </button>
                <div className="stats-provider-share" aria-hidden="true">
                  <i className="stats-share">
                    <i style={{ width: `${Math.min(100, consumed)}%` }} />
                  </i>
                </div>
              </td>
              <ShareCell value={consumed} figures={figures} />
              <RouteCells route={totals} costValue={quotaValue(summary)} speed figures={figures} />
            </tr>
            {open &&
              models.map((row) => (
                <tr className="stats-model-row" key={usageModelKey(row)}>
                  <ModelNameCell row={row} provider={provider} />
                  <ShareCell value={row.consumed} figures={figures} />
                  <RouteCells route={row} speed figures={figures} />
                </tr>
              ))}
            {open && outside > 0 && (
              <tr className="stats-model-row">
                <td className="stats-model-cell">{t('Outside Mixdog')}</td>
                <ShareCell value={outside} figures={figures} />
                <BlankRouteCells />
                <td
                  className="stats-cost-cell"
                  title={quotaValueCaution()}
                  aria-label={figureName(figures, t('Est. value'), outsideValue)}
                >
                  {outsideValue}
                </td>
              </tr>
            )}
            {open && unattributed > 0 && (
              <tr className="stats-model-row">
                <td className="stats-model-cell" title={quotaUnattributedNote()}>
                  {t('Unattributed')}
                </td>
                <ShareCell value={unattributed} figures={figures} />
                <BlankRouteCells />
                <td className="stats-cost-cell" aria-label={figureName(figures, t('Est. value'), '—')}>
                  —
                </td>
              </tr>
            )}
          </tbody>
        )}
        {loading && (
          <tbody aria-hidden="true">
            {[0, 1, 2].map((index) => (
              <tr className="usage-skeleton-row" key={index}>
                <td colSpan={10}>
                  <span className="usage-skeleton" style={{ width: '35%' }} />
                </td>
              </tr>
            ))}
          </tbody>
        )}
        {!loading && !models.length && !(outside > 0) && !(unattributed > 0) && (
          <tbody>
            <tr>
              <td className="usage-empty" colSpan={10}>
                <div className="mx-empty-state" ref={emptyStateHost}>
                  {t('No usage in this period.')}
                </div>
              </td>
            </tr>
          </tbody>
        )}
      </table>
    </div>
  );
}

function QuotaHistory({
  windows,
  page,
  pageCount,
  turning,
  anchor,
  forecastAt,
  now,
  onOpen,
  onPage,
}: {
  windows: Row[];
  page: number;
  pageCount: number;
  /** The rows are still the page before the one asked for. */
  turning: boolean;
  /** The window the chart shows, when it shows one. */
  anchor: string;
  forecastAt: number;
  now: number;
  onOpen: (key: string) => void;
  onPage: (page: number) => void;
}) {
  // On a phone each row reads as two lines; from a split window down the dates
  // are spelled in numbers so six columns fit.
  const figures = useMediaBand(PHONE_TABLE_QUERY);
  const compact = useMediaBand(COMPACT_HISTORY_QUERY);
  const shell = useTightColumns<HTMLElement>();
  if (!windows.length) return null;
  const perMark = quotaPercent(1);
  const fullMark = quotaPercent(100);
  return (
    // Headed by its column labels like the model table above; past one page a
    // pager sits below the rows.
    <section className="usage-table-shell quota-history" aria-busy={turning ? 'true' : undefined} ref={shell}>
      <table
        className={`usage-table stats-table quota-history-table${figures ? ' usage-two-line' : ''}`}
        aria-label={t('Window history')}
      >
        <thead aria-hidden={figures || undefined}>
          <tr>
            <th scope="col">{t('Period')}</th>
            <th scope="col">{t('Used')}</th>
            <th scope="col">
              {figures && <FigureMark mark={TimerOff} label={t('Maxed out')} />}
              {t('Maxed out')}
            </th>
            <th scope="col" title={t('List-price value')}>
              {figures && <FigureMark mark={CircleDollarSign} label={t('Est. value')} />}
              {t('Est. value')}
            </th>
            <th scope="col">
              {figures && <FigureMark mark={perMark} label={t('Per 1%')} />}
              {t('Per 1%')}
            </th>
            <th scope="col">
              {figures && <FigureMark mark={fullMark} label={t('At 100%')} />}
              {t('At 100%')}
            </th>
          </tr>
        </thead>
        <tbody>
          {windows.map((row) => {
            const key = String(row.key);
            const exhaustedAt = statsNumber(row.exhaustedAt);
            const estimated = !exhaustedAt && row.current === true && forecastAt > 0;
            let maxed = '—';
            if (exhaustedAt) maxed = quotaClock(exhaustedAt, now, compact);
            else if (estimated) maxed = quotaClock(forecastAt, now, compact);
            // What the window's requests cost at list price: in all, per
            // percent of the limit, and the whole limit at Mixdog's rate.
            const perPercent = row.costPerPercent == null ? null : statsNumber(row.costPerPercent);
            const used = quotaPercent(row.peak);
            const value = quotaValue(row);
            const per = perPercent === null ? '—' : usageMoney(perPercent);
            const full = quotaValue(row, true);
            const range = rangeLabel(row.startMs, row.endMs);
            return (
              <tr key={key} aria-current={key === anchor ? 'true' : undefined}>
                <td>
                  <button
                    type="button"
                    className="quota-history-open"
                    title={compact ? range : undefined}
                    onClick={() => onOpen(key)}
                  >
                    {compact ? rangeLabel(row.startMs, row.endMs, true) : range}
                    {row.current === true &&
                      (figures ? (
                        <span className="quota-history-live" title={t('In progress')}>
                          <CircleDot aria-hidden="true" />
                          <span className="sr-only">{t('In progress')}</span>
                        </span>
                      ) : (
                        <span className="usage-plan">{t('In progress')}</span>
                      ))}
                  </button>
                </td>
                <td aria-label={figureName(figures, t('Used'), used)}>{used}</td>
                <td aria-label={figureName(figures, t('Maxed out'), estimated ? `${maxed} ${t('Estimated')}` : maxed)}>
                  {figures && <FigureMark mark={TimerOff} label={t('Maxed out')} />}
                  {/* A forecast reads as approximate: on a two-line row "≈" stands for the word. */}
                  {estimated && figures && (
                    <span className="quota-history-approx" title={t('Estimated')} aria-hidden="true">
                      ≈
                    </span>
                  )}
                  {maxed}
                  {estimated && (
                    <span className={figures ? 'sr-only' : 'quota-history-estimate'}>{t('Estimated')}</span>
                  )}
                </td>
                <td
                  title={`${quotaValueBreakdown(row)}\n${quotaValueCaution()}`}
                  aria-label={figureName(figures, t('Est. value'), value)}
                >
                  {figures && <FigureMark mark={CircleDollarSign} label={t('Est. value')} />}
                  {value}
                </td>
                <td aria-label={figureName(figures, t('Per 1%'), per)}>
                  {figures && <FigureMark mark={perMark} label={t('Per 1%')} />}
                  {per}
                </td>
                <td aria-label={figureName(figures, t('At 100%'), full)}>
                  {figures && <FigureMark mark={fullMark} label={t('At 100%')} />}
                  {full}
                </td>
              </tr>
            );
          })}
        </tbody>
      </table>
      {pageCount > 1 && (
        <nav className="quota-history-pager" aria-label={t('Window history')}>
          <button
            type="button"
            className="mx-icon-button is-sm stats-period-arrow"
            aria-label={t('Previous')}
            title={t('Previous')}
            disabled={page <= 0}
            onClick={() => onPage(page - 1)}
          >
            <ChevronLeft aria-hidden="true" />
          </button>
          <span>{`${page + 1} / ${pageCount}`}</span>
          <button
            type="button"
            className="mx-icon-button is-sm stats-period-arrow"
            aria-label={t('Next')}
            title={t('Next')}
            disabled={page >= pageCount - 1}
            onClick={() => onPage(page + 1)}
          >
            <ChevronRight aria-hidden="true" />
          </button>
        </nav>
      )}
    </section>
  );
}

/** The answer for query: what was cached shows at once while the newest
 *  question is read, and only the newest question may publish. */
function useQuotaAnswer(api: QuotaApi, query: QuotaQuery) {
  const [data, setData] = useState<Row | null>(() => cachedQuotaAnswer(api, quotaArgs(query)) ?? null);
  const [busy, setBusy] = useState(true);
  const [error, setError] = useState('');
  // Only the newest query may publish: clicking through the chips must not
  // let a slower earlier answer overwrite the current selection. A question
  // answered before paints that answer at once while the new one is read.
  useEffect(() => {
    let current = true;
    const question = quotaArgs(query);
    const known = cachedQuotaAnswer(api, question);
    if (known) setData(known);
    setBusy(true);
    setError('');
    readQuotaAnswer(api, question)
      .then((answer) => {
        if (!current) return;
        setData(answer);
        const shown = record(answer.selection);
        if (shown.provider) {
          const resolved = {
            provider: String(shown.provider),
            account: String(shown.account || ''),
            window: String(shown.label || ''),
          };
          // The next opening asks for what was shown, which may differ from
          // what was asked (a default window, a window this one lacks).
          rememberQuotaAnswer(api, quotaArgs({ ...query, ...resolved }), answer);
          // Openings ask for the account in use without naming it.
          if (!query.account) rememberQuotaAnswer(api, quotaArgs({ ...query, ...resolved, account: '' }), answer);
          writeQuotaSubscription({ provider: resolved.provider, window: resolved.window });
        }
      })
      .catch((reason) => {
        if (current) setError(String(reason?.message || reason));
      })
      .finally(() => {
        if (current) setBusy(false);
      });
    return () => {
      current = false;
    };
  }, [api, query]);
  return { data, busy, error };
}

function useQuotaHistoryAnswer(api: QuotaApi, historyQuestion: ReturnType<typeof quotaHistoryQuestion> | null) {
  const [historyAnswer, setHistoryAnswer] = useState<Row | null>(null);
  const [historyError, setHistoryError] = useState('');
  const [attempt, setAttempt] = useState(0);
  // biome-ignore lint/correctness/useExhaustiveDependencies: another attempt reads the same question again
  useEffect(() => {
    if (!historyQuestion) return undefined;
    let current = true;
    const known = cachedQuotaAnswer(api, historyQuestion);
    if (known) setHistoryAnswer(known);
    setHistoryError('');
    readQuotaAnswer(api, historyQuestion)
      .then((answer) => {
        if (current) setHistoryAnswer(answer);
      })
      .catch((reason) => {
        if (current) setHistoryError(String(reason?.message || reason));
      });
    return () => {
      current = false;
    };
  }, [api, historyQuestion, attempt]);
  return { historyAnswer, historyError, reloadHistory: () => setAttempt((count) => count + 1) };
}

/** The four summary cards, the sentence under their row and the run-out time the rest of the body reads. */
function quotaCards(loaded: Row, windowView: boolean, current: boolean, now: number, summary: Row) {
  const focus = record(loaded.focus);
  const forecast = record(loaded.forecast);
  const used = statsNumber(focus.usedPct);
  const resetAt = statsNumber(focus.resetAt);
  const runsOutAt = statsNumber(forecast.exhaustAt);
  // A limit window: the whole limit at Mixdog's own rate, outside use excluded.
  const perPercent = summary.costPerPercent == null ? null : statsNumber(summary.costPerPercent);
  const unmeasured = perPercent === null ? t('Not enough measured usage to estimate.') : '';
  const valueCard: CardSpec = {
    label: t('Est. value'),
    value: quotaValue(summary, windowView),
    detail: `${quotaValueBreakdown(summary)}\n${quotaValueCaution()}\n${t('OAuth values use list prices. API costs may be estimates; neither is an invoice.')}`,
  };
  const perPercentCard: CardSpec = {
    label: t('Per 1%'),
    value: perPercent === null ? '—' : usageMoney(perPercent),
    // A window is valued over its whole limit, which needs Mixdog's rate: there the row says it for both figures.
    note: windowView ? '' : unmeasured,
    detail: quotaValueCaution(),
  };
  const rowNote = windowView ? unmeasured : '';
  const unitFor = (ms: number) => (ms > DAY_MS ? DAY_MS : HOUR_MS);
  const perUnit = (percent: number, unitMs: number) =>
    unitMs === DAY_MS
      ? t('{{percent}} a day', { percent: quotaPercent(percent) })
      : t('{{percent}} an hour', { percent: quotaPercent(percent) });
  if (!windowView) {
    const cards: CardSpec[] = [
      { label: t('Times maxed out'), value: statsCount(summary.maxedOut) },
      { label: t('Period usage'), value: quotaPercent(summary.consumed) },
      valueCard,
      perPercentCard,
    ];
    return { cards, rowNote, used, runsOutAt };
  }
  if (!current) {
    const spanMs = statsNumber(focus.endMs) - statsNumber(focus.startMs);
    const unitMs = unitFor(spanMs);
    const cards: CardSpec[] = [
      { label: t('Used'), value: quotaPercent(used) },
      {
        label: t('Average pace'),
        value: spanMs > 0 ? perUnit((statsNumber(focus.peak) * unitMs) / spanMs, unitMs) : '—',
      },
      valueCard,
      perPercentCard,
    ];
    return { cards, rowNote, used, runsOutAt };
  }
  const pace = focus.paced === true ? quotaPace(statsNumber(focus.startMs), statsNumber(focus.endMs), now) : null;
  const paceDelta = pace === null ? null : used - pace;
  const points = paceDelta === null ? 0 : Math.round(paceDelta);
  const maxedOut = used >= 100;
  let leftNote = '';
  if (maxedOut) leftNote = t('Maxed out');
  else if (points > 0) leftNote = t('{{points}} pts over pace', { points });
  else if (points < 0) leftNote = t('{{points}} pts under pace', { points: -points });
  const left = Math.max(0, 100 - used);
  const leftMs = resetAt - now;
  const unitMs = unitFor(leftMs);
  const cards: CardSpec[] = [
    {
      label: t('Remaining'),
      value: quotaPercent(left),
      note: leftNote,
      tone: quotaTone(used, paceDelta, runsOutAt > 0),
    },
    {
      label: t('Until reset'),
      value: leftMs > 0 ? formatUsageResetRemaining(leftMs) : '—',
      note: leftMs > 0 ? quotaClock(resetAt, now) : '',
    },
    {
      label: t('Allowance to reset'),
      value: !maxedOut && leftMs > 0 ? perUnit(Math.min(left, (left * unitMs) / leftMs), unitMs) : '—',
    },
    { ...valueCard, note: perPercent === null ? '' : `${t('Per 1%')} ${usageMoney(perPercent)}` },
  ];
  return { cards, rowNote, used, runsOutAt };
}
const QUOTA_REFERENCE_KEYS = ['providerSetup'] as const satisfies readonly SidebarReferenceKey[];

export function QuotaUsageBody({ api }: { api: QuotaApi }) {
  const { values: references } = useSidebarReferences(window.mixdogDesktop, QUOTA_REFERENCE_KEYS, true);
  const providerNames = useMemo(() => customProviderDisplayNames(references.providerSetup), [references.providerSetup]);
  const providerOrder = useBotOrder();
  // A provider meter that opened the dialog picks the subscription; otherwise
  // the one shown last does.
  const [query, setQuery] = useState<QuotaQuery>(() => openingQuotaQuestion());
  useEffect(() => clearQuotaFocus(), []);
  const { data, busy, error } = useQuotaAnswer(api, query);

  const loaded: Row = data ?? {};
  const loading = !data;
  const selection = record(loaded.selection);
  const provider = String(selection.provider || query.provider);
  const account = String(selection.account || '');
  const label = String(selection.label || query.window);

  // The shown subscription switching its account in use (an exhausted one
  // replaced automatically, or another picked by hand) moves to the new one.
  useEffect(
    () =>
      subscribeAccountSwitches((switched) => {
        if (switched !== provider) return;
        setQuery((current) => ({
          ...current,
          provider,
          account: '',
          window: label,
          ...(current.view === 'window' ? { anchor: undefined } : {}),
        }));
      }),
    [provider, label]
  );

  // The window history is read on its own, a page at a time, for the
  // subscription and window on show; another one starts at its newest page.
  const shownSelection = Boolean(selection.provider);
  const subject = [provider, account, label].join(ACCOUNT_SEPARATOR);
  const [paging, setPaging] = useState({ subject, page: 0 });
  const historyPage = paging.subject === subject ? paging.page : 0;
  const historyQuestion = useMemo(
    () => (shownSelection ? quotaHistoryQuestion(provider, account, label, historyPage) : null),
    [shownSelection, provider, account, label, historyPage]
  );
  const { historyAnswer, historyError, reloadHistory } = useQuotaHistoryAnswer(api, historyQuestion);
  // Another subscription's rows never stand in while this one's are read.
  const historyOf = record(historyAnswer?.selection);
  const history =
    historyOf.provider === provider && historyOf.account === account && historyOf.label === label
      ? record(historyAnswer)
      : {};
  const historyRows = rows(history.windows);
  const subscriptions = rows(loaded.subscriptions);
  const period = record(loaded.period);
  const view = String(loaded.view || query.view) as QuotaView;
  const windowView = view === 'window';
  const now = statsNumber(loaded.generatedAt) || Date.now();
  const summary = record(loaded.summary);
  const models = rows(loaded.models);
  const outside = statsNumber(loaded.outside);
  const unattributed = statsNumber(loaded.unattributed);
  const firstDay = String(record(loaded.range).firstDay || '');
  const empty = !loading && !subscriptions.length;
  const ranks = new Map(models.map((row, index) => [usageModelKey(row), index]));
  const seriesInk = (model: string) => quotaSeries(ranks.get(model) ?? -1);
  const change = (next: Partial<QuotaQuery>) => {
    // A calendar period survives a change of subscription or window; a
    // limit window is that subscription's own, so it restarts at the latest.
    const keepsAnchor = query.view !== 'window';
    setQuery({ ...query, provider, account, window: label, ...(keepsAnchor ? {} : { anchor: undefined }), ...next });
  };

  const subscriptionIds = subscriptions.map((row) => String(row.provider || ''));
  const subscriptionOptions = subscriptionOrder(subscriptionIds, providerOrder)
    .sort((a, b) => Number(b === provider) - Number(a === provider))
    .map((id) => ({ value: id, label: subscriptionName(id, providerNames) }));
  const rosterRank = (row: Row) => (typeof row.accountRank === 'number' ? row.accountRank : Number.MAX_SAFE_INTEGER);
  const accountOptions = subscriptions
    .filter((row) => row.provider === provider && row.accountInRoster !== false)
    .sort((a, b) => Number(b.account === account) - Number(a.account === account) || rosterRank(a) - rosterRank(b))
    .map((row) => ({ value: String(row.account || ''), label: String(row.accountLabel || row.account || '') }));
  const windowLabels = subscriptions
    .filter((row) => row.provider === provider && row.account === account)
    .flatMap((row) => (Array.isArray(row.windows) ? row.windows.map(String) : []));

  // The first opening asks for the running window: its cards keep their names from the first frame.
  const currentWindow = windowView && (loading ? !query.anchor : record(loaded.focus).current === true);
  const { cards, rowNote, used, runsOutAt } = quotaCards(loaded, windowView, currentWindow, now, summary);
  const selectors = (
    <div className="quota-selectors">
      {subscriptionOptions.length > 0 && (
        <OpenSelect
          className="quota-subscription"
          ariaLabel={t('OAuth')}
          options={subscriptionOptions}
          value={provider}
          disabled={busy}
          leading={<ProviderIcon provider={provider} />}
          onChange={(value) => {
            // Another subscription opens on its account in use.
            if (value !== provider) change({ provider: value, account: '' });
          }}
        />
      )}
      {accountOptions.length > 1 && (
        <OpenSelect
          className="quota-account"
          ariaLabel={t('Account')}
          options={accountOptions}
          value={account}
          disabled={busy}
          onChange={(value) => {
            if (value !== account) change({ account: value });
          }}
        />
      )}
      {/* biome-ignore lint/a11y/useSemanticElements: tag must stay a div; <fieldset> brings its own border and padding. */}
      <div className="mx-segmented mx-segmented-compact quota-windows" role="group" aria-label={t('Limit window')}>
        {windowLabels.map((option) => (
          <button
            key={option}
            type="button"
            aria-pressed={option === label}
            disabled={busy}
            onClick={() => {
              if (option !== label) change({ window: option });
            }}
          >
            {option}
          </button>
        ))}
      </div>
    </div>
  );

  const failedWhole = Boolean(error) && !subscriptions.length;
  const notice = (
    <ErrorNotice
      alone={failedWhole}
      error={error || historyError}
      failed={t("Couldn't load usage.")}
      className="stats-error"
      onRetry={() => {
        // The same question as a new one reads it again.
        if (error) setQuery({ ...query });
        if (historyError) reloadHistory();
      }}
      retryDisabled={busy}
    />
  );
  if (failedWhole) return <div className="stats-surface quota-surface">{notice}</div>;
  return (
    <div
      className="stats-surface quota-surface"
      aria-busy={busy ? 'true' : undefined}
      data-loading={loading ? 'true' : undefined}
      data-empty={empty ? 'true' : undefined}
    >
      {loading && (
        <p className="sr-only" role="status">
          {t('Loading…')}
        </p>
      )}
      {empty ? (
        <p className="quota-empty mx-empty-state" ref={emptyStateHost}>
          <b>{t('No OAuth usage recorded yet.')}</b>
          <span>{t('Recorded from now on whenever provider usage is checked.')}</span>
        </p>
      ) : (
        <>
          <UsagePeriodControls
            leading={selectors}
            views={[{ key: 'window', label: t('Since last reset') }, ...usagePeriodOptions()]}
            view={view}
            period={period}
            periodText={periodLabel(view, period, firstDay)}
            firstDay={firstDay}
            today={localDayKey(now)}
            fallback={{ fromMs: now - DAY_MS, toMs: now }}
            waiting={busy}
            paged={view !== 'hour' && view !== 'year'}
            onLoad={(next, anchor, dates) =>
              setQuery({ provider, account, window: label, view: next as QuotaView, anchor, dates })
            }
          />
          <div className="stats-cards">
            {cards.map((card) => (
              <StatCard key={card.label} {...card} loading={loading} />
            ))}
          </div>
          {rowNote && !loading && <p className="stats-note">{rowNote}</p>}
          <QuotaMix
            models={models}
            outside={outside}
            unattributed={unattributed}
            remaining={windowView && !loading ? Math.max(0, 100 - used) : null}
            provider={provider}
            seriesInk={seriesInk}
            loading={loading}
          />
          <QuotaTrend
            data={loaded}
            provider={provider}
            windowView={windowView}
            seriesInk={seriesInk}
            loading={loading}
          />
          {(error || historyError) && notice}
          <QuotaTable
            provider={provider}
            providerNames={providerNames}
            totals={record(loaded.totals)}
            summary={summary}
            consumed={statsNumber(summary.consumed)}
            models={models}
            outside={outside}
            unattributed={unattributed}
            loading={loading}
          />
          <QuotaHistory
            windows={historyRows}
            page={historyPage}
            pageCount={statsNumber(history.pageCount)}
            turning={historyRows.length > 0 && statsNumber(history.page) !== historyPage}
            anchor={windowView ? String(period.anchor || '') : ''}
            forecastAt={runsOutAt}
            now={now}
            onOpen={(key) => setQuery({ provider, account, window: label, view: 'window', anchor: key })}
            onPage={(page) => setPaging({ subject, page })}
          />
        </>
      )}
    </div>
  );
}
