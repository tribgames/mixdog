import { useEffect, useLayoutEffect, useMemo, useRef, useState, type RefObject } from 'react';
import { ChartPie, ChevronDown, ChevronLeft, ChevronRight, Gauge, Hash, type LucideIcon } from 'lucide-react';
import { Coin } from './composer-usage-readout';
import { ErrorNotice } from './ErrorNotice';
import { t } from './i18n';
import { customProviderDisplayNames, resolveProviderDisplayName } from './model-catalog';
import { modelDisplayName } from './provider-display';
import { usageModelId, usageModelKey, usageTierBadge } from './usage-model-tier';
import { record, rows } from './record-utils';
import { useMediaBand } from './use-responsive-shell-bands';
import { requestOpenSession } from './worktree-session-events';
import { type SidebarReferenceKey, useSidebarReferences } from './sidebar-reference-cache';
import { usageNumber, usageProviderLabel } from './usage-format';
import {
  StatsValue,
  localDayKey,
  partialHitNote,
  periodLabel,
  promptDetail,
  promptTokens,
  statsCount,
  statsMoney,
  statsNumber,
  statsPercent,
  statsPlan,
  statsPlanLabel,
  statsSpeed,
  statsTokens,
  unpricedTurns,
} from './usage-stats-model';
import type { Row, SortKey, StatsRequest, StatsView } from './usage-stats-model';
import { UsagePeriodControls, usagePeriodOptions } from './UsagePeriodControls';
import { UsageTrend } from './UsageTrend';
import { emptyStateHost } from './empty-state-host';

export { resolveUsageTrendGrouping } from './usage-stats-model';

export function StatCard({
  label,
  value,
  detail,
  note,
  tone,
  loading,
}: {
  label: string;
  value: string;
  detail?: string;
  /** A second line under the figure: what it means right now. */
  note?: string;
  tone?: string;
  loading?: boolean;
}) {
  return (
    <div className="stats-card" data-tone={tone || undefined}>
      <small title={detail}>{label}</small>
      <b title={detail}>
        <StatsValue value={value} loading={loading} />
      </b>
      {note && !loading && <em title={note}>{note}</em>}
    </div>
  );
}

function TokenMix({ totals, loading }: { totals: Row; loading: boolean }) {
  const incomplete = statsNumber(totals.unmeasuredTurns) > 0;
  // Cache hits stay OUT of the bar. They run two orders of magnitude above the
  // rest on a long session, so including them painted one flat grey block and
  // buried the only split worth reading here: how much was sent versus generated.
  const parts = [
    { key: 'input', label: t('Input'), value: promptTokens(totals), title: promptDetail(totals, incomplete) },
    { key: 'output', label: t('Output'), value: statsNumber(totals.output), title: undefined },
  ];
  const cache = statsNumber(totals.cacheRead);
  const total = parts.reduce((sum, part) => sum + part.value, 0);
  return (
    <section className="stats-mix">
      <header>
        <h4>{t('Token mix')}</h4>
        {(cache > 0 || loading) && (
          <span title={partialHitNote(totals)}>
            {t('Cache hit rate')} <StatsValue value={statsPercent(totals.cacheHitRate)} loading={loading} />
          </span>
        )}
      </header>
      <div className={`stats-mix-bar${loading ? ' usage-skeleton' : ''}`} role="img" aria-label={t('Token mix')}>
        {total > 0 ? (
          parts
            .filter((part) => part.value > 0)
            .map((part) => (
              <i key={part.key} data-part={part.key} style={{ width: `${(part.value / total) * 100}%` }} />
            ))
        ) : (
          <i data-part="empty" style={{ width: '100%' }} />
        )}
      </div>
      <ul>
        {parts.map((part) => (
          <li key={part.key} title={part.title}>
            <i data-part={part.key} aria-hidden="true" />
            {part.label}
            <b>
              <StatsValue value={statsTokens(part.value, incomplete && part.key === 'input')} loading={loading} />
            </b>
          </li>
        ))}
        <li>
          <i data-part="cache" aria-hidden="true" />
          {t('Cache hits')}
          <b>
            <StatsValue value={statsTokens(cache, incomplete)} loading={loading} />
          </b>
        </li>
      </ul>
    </section>
  );
}

/** What the period's cost went to, each part with the ink it takes from the token mix. */
function UsesCard({ uses }: { uses: Row[] }) {
  const words: Record<string, { ink: string; label: string }> = {
    conversation: { ink: 'input', label: t('Conversation') },
    agent: { ink: 'output', label: t('Agents') },
    other: { ink: 'rest', label: t('Everything else') },
  };
  const parts = uses.flatMap((row) => {
    const word = words[String(row.part)];
    return word ? [{ ...word, row, cost: statsNumber(row.costUsd) }] : [];
  });
  const total = parts.reduce((sum, part) => sum + part.cost, 0);
  return (
    <section className="stats-mix">
      <header>
        <h4>{t('Usage purpose')}</h4>
        <span>{t('Cost')}</span>
      </header>
      <div className="stats-mix-bar" role="img" aria-label={t('Usage purpose')}>
        {total > 0 ? (
          parts
            .filter((part) => part.cost > 0)
            .map((part) => <i key={part.ink} data-part={part.ink} style={{ width: `${(part.cost / total) * 100}%` }} />)
        ) : (
          <i data-part="empty" style={{ width: '100%' }} />
        )}
      </div>
      <ul>
        {parts.map(({ ink, label, row }) => (
          <li
            key={ink}
            title={`${t('Tokens')} ${statsTokens(row.tokens, statsNumber(row.unmeasuredTurns) > 0)} · ${t('Requests')} ${statsCount(row.turns)}`}
          >
            <i data-part={ink} aria-hidden="true" />
            {label}
            <b>{statsMoney(row)}</b>
            <span title={partialHitNote(row)}>
              {t('Hit rate')} {statsPercent(row.cacheHitRate)}
            </span>
          </li>
        ))}
      </ul>
    </section>
  );
}

type ModelNameProps = { row: Row; provider: string };

export function UsageModelName({ row, provider }: ModelNameProps) {
  const name = modelDisplayName(usageModelId(row), provider);
  const badge = usageTierBadge(row);
  // The name alone truncates on a phone, so the tier marker stays readable.
  return (
    <span className="usage-model-label">
      <span className="usage-model-name">{name}</span>
      {badge && (
        <span className="usage-model-fast">
          {' · '}
          <span className={badge.className}>{badge.label}</span>
        </span>
      )}
    </span>
  );
}

/** The width below which the usage tables narrow (the stylesheet's 680px block); keep both in step. */
export const PHONE_TABLE_QUERY = '(max-width: 680px)';

/** A model row's name cell. On a phone the name truncates, so a tap (or Enter/Space) unclips it in place. */
export function ModelNameCell({ row, provider }: ModelNameProps) {
  const [expanded, setExpanded] = useState(false);
  const phone = useMediaBand(PHONE_TABLE_QUERY);
  const name = <UsageModelName row={row} provider={provider} />;
  return (
    <td className="stats-model-cell" title={usageModelTitle(row, provider)} data-expanded={expanded}>
      {phone ? (
        <button
          type="button"
          className="usage-model-toggle"
          aria-expanded={expanded}
          onClick={() => setExpanded((value) => !value)}
        >
          {name}
        </button>
      ) : (
        name
      )}
    </td>
  );
}

export function usageModelTitle(row: Row, provider: string) {
  const name = modelDisplayName(usageModelId(row), provider);
  const badge = usageTierBadge(row);
  return badge ? `${name} · ${badge.label}` : name;
}

/** A figure's mark in a two-line row: an icon, or a short string where no icon reads clearly. */
export type FigureMarkKind = LucideIcon | string;

/** The mark standing in for a figure's column label; the label itself is its title. */
export function FigureMark({ mark: Mark, label }: { mark: FigureMarkKind; label: string }) {
  return (
    <span className="usage-figure-mark" title={label} aria-hidden="true">
      {typeof Mark === 'string' ? Mark : <Mark />}
    </span>
  );
}

/** What assistive technology reads for a two-line figure: its column, then its value. */
export function figureName(figures: boolean | undefined, label: string, value: string): string | undefined {
  return figures ? `${label} ${value}` : undefined;
}

export function RouteCells({
  route,
  costValue,
  costLabel,
  speed,
  figures,
}: {
  route: Row;
  costValue?: string;
  /** Names the value column as its header does; the subscription tables' is the estimate. */
  costLabel?: string;
  speed?: boolean;
  /** The row reads as two lines: each figure carries its mark and names itself. */
  figures?: boolean;
}) {
  const incomplete = statsNumber(route.unmeasuredTurns) > 0;
  const priceMissing = unpricedTurns(route);
  const priceUnavailable = priceMissing > 0 && priceMissing >= statsNumber(route.turns);
  let priceTitle: string | undefined;
  if (priceUnavailable) priceTitle = t('Price unavailable');
  else if (priceMissing > 0) priceTitle = t('Partial cost');
  const requests = statsCount(route.turns);
  const tokensValue = statsTokens(route.tokens, incomplete);
  const speedValue = statsSpeed(route.outputTokensPerSecond);
  const cost = costValue ?? statsMoney(route);
  return (
    <>
      <td aria-label={figureName(figures, t('Requests'), requests)}>
        {figures && <FigureMark mark={Hash} label={t('Requests')} />}
        {requests}
      </td>
      {speed && (
        <td className="stats-optional" aria-label={figureName(figures, 'tok/s', speedValue)}>
          {figures && <FigureMark mark={Gauge} label="tok/s" />}
          {speedValue}
        </td>
      )}
      <td className="stats-breakdown" title={promptDetail(route, incomplete)}>
        {statsTokens(promptTokens(route), incomplete)}
      </td>
      <td className="stats-breakdown">{statsTokens(route.output)}</td>
      <td className="stats-breakdown">{statsTokens(route.cacheRead, incomplete)}</td>
      <td className="stats-optional" title={partialHitNote(route)}>
        {statsPercent(route.cacheHitRate)}
      </td>
      <td className="stats-total-cell" aria-label={figureName(figures, t('Tokens'), tokensValue)}>
        {figures && <FigureMark mark={Coin} label={t('Tokens')} />}
        {tokensValue}
      </td>
      <td
        className="stats-cost-cell"
        data-price={priceUnavailable ? 'unavailable' : undefined}
        title={priceTitle}
        aria-label={figureName(figures, costLabel ?? t('Est. value'), cost)}
      >
        {cost}
      </td>
    </>
  );
}

/** RouteCells' columns between Share and the value, left empty: each folds with its header. */
export function BlankRouteCells() {
  return (
    <>
      <td />
      <td className="stats-optional" />
      <td className="stats-breakdown" />
      <td className="stats-breakdown" />
      <td className="stats-breakdown" />
      <td className="stats-optional" />
      <td className="stats-total-cell" />
    </>
  );
}

function SortHeader({
  label,
  column,
  sort,
  onSort,
  className,
  mark,
}: {
  label: string;
  column: SortKey;
  sort: SortKey;
  /** Absent on a table of one fixed order. */
  onSort?: (next: SortKey) => void;
  className?: string;
  /** The column's mark on a two-line table's header band. */
  mark?: FigureMarkKind;
}) {
  const active = sort === column;
  if (!onSort) {
    return (
      <th scope="col" className={className} aria-sort={active ? 'descending' : undefined}>
        {mark && <FigureMark mark={mark} label={label} />}
        {active ? (
          <span className="stats-sort" data-active="true">
            {label}
          </span>
        ) : (
          label
        )}
      </th>
    );
  }
  return (
    <th scope="col" className={className} aria-sort={active ? 'descending' : 'none'}>
      {mark && <FigureMark mark={mark} label={label} />}
      <button
        type="button"
        className="stats-sort"
        data-active={active ? 'true' : 'false'}
        onClick={() => onSort(column)}
      >
        {label}
      </button>
    </th>
  );
}

/** The header of a table of RouteCells rows: what its rows are, then their columns. */
function RouteHead({
  name,
  sort,
  onSort,
  figures,
}: {
  name: string;
  sort: SortKey;
  onSort?: (next: SortKey) => void;
  figures: boolean;
}) {
  return (
    <thead>
      <tr>
        <th scope="col">{name}</th>
        <th scope="col" className="stats-share-col">
          {figures && <FigureMark mark={ChartPie} label={t('Share')} />}
          {t('Share')}
        </th>
        <SortHeader
          label={t('Requests')}
          column="turns"
          sort={sort}
          onSort={onSort}
          mark={figures ? Hash : undefined}
        />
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
        <SortHeader
          label={t('Tokens')}
          column="tokens"
          sort={sort}
          onSort={onSort}
          className="stats-total-cell"
          mark={figures ? Coin : undefined}
        />
        <SortHeader label={t('Cost')} column="costUsd" sort={sort} onSort={onSort} className="stats-cost-cell" />
      </tr>
    </thead>
  );
}

const USAGE_REFERENCE_KEYS = ['providerSetup'] as const satisfies readonly SidebarReferenceKey[];

const LATEST_QUESTION: Row = { view: 'hour' };

function useUsageStatsReload(request: StatsRequest, loaded: Row) {
  // Read initial data directly: an effect-based copy exposed an empty frame
  // between the loading placeholder and the first real response.
  const [selection, setSelection] = useState<{ view: StatsView; stats: Row; question: Row } | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState('');
  const sequence = useRef(0);
  const reload = (nextView: StatsView, anchor?: string, dates?: { startDay: string; endDay: string }) => {
    const ticket = ++sequence.current;
    setError('');
    // The last 24 hours is the live figure the surface is handed: follow it again.
    if (nextView === 'hour' && !anchor && !dates) {
      setSelection(null);
      setBusy(false);
      return;
    }
    setBusy(true);
    const question = { view: nextView, ...(anchor ? { anchor } : {}), ...dates };
    void request('getUsageStats', [question])
      .then((value) => {
        if (sequence.current === ticket) {
          setSelection({ stats: record(value), view: nextView, question });
        }
      })
      .catch((reason) => {
        if (sequence.current === ticket) setError(String(reason?.message || reason));
      })
      .finally(() => {
        if (sequence.current === ticket) setBusy(false);
      });
  };
  return {
    stats: selection?.stats ?? loaded,
    view: selection?.view ?? ('hour' as StatsView),
    question: selection?.question ?? LATEST_QUESTION,
    busy,
    error,
    reload,
  };
}

/** The page of conversations under `stats`, the answer to `question`: read by that answer's own clock, so both speak of
 *  one period. A host whose answer does not say what its cost was for has none, and is not asked. */
function useUsageConversations(request: StatsRequest, question: Row, stats: Row) {
  const told = Array.isArray(stats.uses);
  const asOf = statsNumber(stats.generatedAt);
  const subject = JSON.stringify(question);
  const [paging, setPaging] = useState({ subject, page: 0 });
  const page = paging.subject === subject ? paging.page : 0;
  const [answer, setAnswer] = useState<{ subject: string; page: number; conversations: Row } | null>(null);
  const [error, setError] = useState('');
  useEffect(() => {
    if (!told) return undefined;
    let current = true;
    setError('');
    request('getUsageStats', [{ ...record(JSON.parse(subject)), page, asOf }])
      .then((value) => {
        if (current) setAnswer({ subject, page, conversations: record(record(value).conversations) });
      })
      .catch((reason) => {
        if (current) setError(String(reason?.message || reason));
      });
    return () => {
      current = false;
    };
  }, [request, told, subject, page, asOf]);
  // Another period's rows never stand in while this one's are read.
  const shown = told && answer?.subject === subject ? answer : null;
  const turning = shown !== null && shown.page !== page;
  return {
    conversations: shown?.conversations ?? null,
    // A list grown shorter answers a page past its end with its last one.
    page: shown && !turning ? statsNumber(shown.conversations.page) : page,
    turning,
    error: told ? error : '',
    turn: (next: number) => setPaging({ subject, page: next }),
  };
}

function ProviderRows({
  provider,
  open,
  share,
  providerNames,
  figures,
  onToggle,
}: {
  provider: Row;
  open: boolean;
  share: number | null;
  providerNames: ReturnType<typeof customProviderDisplayNames>;
  /** Two-line rows (a phone): each figure carries its mark and names itself. */
  figures: boolean;
  onToggle: (id: string) => void;
}) {
  const id = String(provider.provider || '');
  const models = rows(provider.models);
  const plan = statsPlan(id, String(provider.providerKind || ''));
  const shareText = share === null ? '—' : `${share}%`;
  return (
    <tbody className="stats-provider" data-usage-provider={id} data-open={open ? 'true' : 'false'}>
      <tr className="stats-provider-row">
        <td className="stats-provider-cell">
          <button
            type="button"
            className="stats-provider-toggle"
            aria-expanded={open}
            disabled={!models.length}
            onClick={() => onToggle(id)}
          >
            <b>{usageProviderLabel(resolveProviderDisplayName(id, providerNames))}</b>
            <ChevronDown className="stats-provider-chevron" aria-hidden="true" />
            {plan && <span className="usage-plan">{statsPlanLabel(plan)}</span>}
          </button>
          <div className="stats-provider-share" aria-hidden="true">
            <i className="stats-share">
              <i style={{ width: `${share ?? 0}%` }} />
            </i>
          </div>
        </td>
        <td className="stats-share-cell" aria-label={figureName(figures, t('Share'), shareText)}>
          {figures && <FigureMark mark={ChartPie} label={t('Share')} />}
          {shareText}
        </td>
        <RouteCells route={provider} costLabel={t('Cost')} speed figures={figures} />
      </tr>
      {open &&
        models.map((model) => (
          <tr className="stats-model-row" key={usageModelKey(model)}>
            <ModelNameCell row={model} provider={id} />
            <td className="stats-share-cell" />
            <RouteCells route={model} costLabel={t('Cost')} speed figures={figures} />
          </tr>
        ))}
    </tbody>
  );
}

/** A table's pages below its rows; none while they fit one. */
export function TablePager({
  label,
  page,
  pageCount,
  onPage,
}: {
  label: string;
  page: number;
  pageCount: number;
  onPage: (page: number) => void;
}) {
  if (pageCount <= 1) return null;
  return (
    <nav className="quota-history-pager" aria-label={label}>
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
  );
}

/** Holds a table's columns on the edges of the one above it, which sizes them by its content. */
function useColumnsOf(source: RefObject<HTMLTableElement | null>, figures: boolean) {
  const table = useRef<HTMLTableElement>(null);
  useLayoutEffect(() => {
    const [from, to] = [source.current?.tHead?.rows[0], table.current?.tHead?.rows[0]];
    if (figures || !from || !to) return undefined;
    const heads = [...from.cells];
    const align = () => {
      heads.forEach((head, index) => {
        const cell = to.cells[index];
        if (cell) cell.style.width = `${head.getBoundingClientRect().width}px`;
      });
    };
    align();
    if (typeof ResizeObserver === 'undefined') return undefined;
    const observer = new ResizeObserver(align);
    for (const head of heads) observer.observe(head);
    return () => observer.disconnect();
  }, [source, figures]);
  return table;
}

function UsageConversations({
  conversations,
  page,
  turning,
  figures,
  above,
  onPage,
  onOpen,
}: {
  conversations: Row;
  page: number;
  /** The rows are still the page before the one asked for. */
  turning: boolean;
  figures: boolean;
  /** The providers' table, whose columns these stand under. */
  above: RefObject<HTMLTableElement | null>;
  onPage: (page: number) => void;
  onOpen: (sessionId: string) => void;
}) {
  const table = useColumnsOf(above, figures);
  return (
    <section className="usage-table-shell quota-history" aria-busy={turning ? 'true' : undefined}>
      <table
        key={figures ? 'lines' : 'columns'}
        className={`usage-table stats-table stats-conversations${figures ? ' usage-two-line' : ''}`}
        aria-label={t('Conversations')}
        ref={table}
      >
        <RouteHead name={t('Conversation')} sort="costUsd" figures={figures} />
        <tbody>
          {rows(conversations.rows).map((row) => {
            const id = String(row.sessionId);
            const deleted = row.deleted === true;
            const name = String(row.title || '') || (deleted ? t('Deleted conversation') : t('Untitled session'));
            const share = usageNumber(row.share);
            const shareText = share === null ? '—' : `${Math.round(share * 100)}%`;
            return (
              <tr key={id}>
                <td title={name}>
                  {row.openable === true ? (
                    <button type="button" className="quota-history-open" onClick={() => onOpen(id)}>
                      <span className="stats-conversation-name">{name}</span>
                    </button>
                  ) : (
                    <span className="stats-conversation-name" data-deleted={deleted ? 'true' : undefined}>
                      {name}
                    </span>
                  )}
                </td>
                <td className="stats-share-cell" aria-label={figureName(figures, t('Share'), shareText)}>
                  {figures && <FigureMark mark={ChartPie} label={t('Share')} />}
                  {shareText}
                </td>
                <RouteCells route={row} costLabel={t('Cost')} speed figures={figures} />
              </tr>
            );
          })}
        </tbody>
      </table>
      <TablePager
        label={t('Conversations')}
        page={page}
        pageCount={statsNumber(conversations.pageCount)}
        onPage={onPage}
      />
    </section>
  );
}

export function UsageStatsBody({
  data,
  request,
  loading = false,
  onClose,
}: {
  data: Record<string, unknown>;
  request: StatsRequest;
  loading?: boolean;
  /** Puts the dialog away before a conversation opens behind it. */
  onClose?: () => void;
}) {
  const loaded = useMemo(() => record(data.getUsageStats), [data.getUsageStats]);
  // A custom provider is named by what the user registered, not its generated id.
  const { values } = useSidebarReferences(window.mixdogDesktop, USAGE_REFERENCE_KEYS, true);
  const providerNames = useMemo(() => customProviderDisplayNames(values.providerSetup), [values.providerSetup]);
  const { stats, view, question, busy, error, reload } = useUsageStatsReload(request, loaded);
  const listed = useUsageConversations(request, question, stats);
  const providerTable = useRef<HTMLTableElement>(null);
  const initialPeriod = useMemo(() => {
    const toMs = Date.now();
    return { fromMs: toMs - 24 * 60 * 60 * 1000, toMs };
  }, []);
  const [sort, setSort] = useState<SortKey>('tokens');
  // On a phone each row reads as two lines, as the subscription tables do.
  const figures = useMediaBand(PHONE_TABLE_QUERY);
  // Models start visible, including providers arriving with a new period.
  // Only explicit collapses are retained.
  const [collapsed, setCollapsed] = useState<ReadonlySet<string>>(() => new Set<string>());
  const toggleExpanded = (id: string) =>
    setCollapsed((current) => {
      const next = new Set(current);
      if (!next.delete(id)) next.add(id);
      return next;
    });

  const totals = record(stats.totals);
  const period: Row = loading ? initialPeriod : record(stats.period);
  const coverage = record(stats.coverage);
  const daily = rows(stats.daily);
  const hourly = rows(stats.hourly);
  const providerRows = rows(stats.providers);
  const providers = [...providerRows].sort((a, b) => statsNumber(b[sort]) - statsNumber(a[sort]));
  // Traffic determines band order. Provider identity owns its fixed colour.
  const providerOrder = [...providerRows]
    .sort((a, b) => statsNumber(b.tokens) - statsNumber(a.tokens))
    .map((row) => String(row.provider || ''));
  const subscriptionRows = providers.filter(
    (row) => statsPlan(String(row.provider || ''), String(row.providerKind || '')) === 'subscription'
  );
  const apiRows = providers.filter(
    (row) => statsPlan(String(row.provider || ''), String(row.providerKind || '')) === 'api'
  );
  const moneyFor = (group: Row[]) =>
    statsMoney({
      costUsd: group.reduce((sum, row) => sum + statsNumber(row.costUsd), 0),
      turns: group.reduce((sum, row) => sum + statsNumber(row.turns), 0),
      costUnpricedTurns: group.reduce((sum, row) => sum + unpricedTurns(row), 0),
    });
  const tokens = statsNumber(totals.tokens);
  const turns = statsNumber(totals.turns);
  const historyDays = statsNumber(coverage.historyDays);
  const partialDays = statsNumber(coverage.partialDays);
  const incomplete = statsNumber(totals.unmeasuredTurns) > 0;
  let historyNote = '';
  if (historyDays > 0) historyNote = t('Some historical days use estimated token counts, dates and costs.');
  else if (partialDays > 0) historyNote = t('Historical records may be incomplete; only surviving usage is counted.');
  const tokenInfo = [t('Input, output and cache hits combined.'), historyNote].filter(Boolean).join('\n');
  const waiting = busy || loading;
  // The server's clock, not this renderer's: a served period already knows
  // where "now" is, and tests pin it.
  const today = localDayKey(statsNumber(stats.generatedAt) || Date.now());
  const firstDay = String(record(stats.range).firstDay || '');
  return (
    <div
      className="stats-surface"
      aria-busy={waiting ? 'true' : undefined}
      data-loading={loading ? 'true' : undefined}
      data-empty={!loading && turns === 0 && !providers.length ? 'true' : undefined}
    >
      {loading && (
        <p className="sr-only" role="status">
          {t('Loading…')}
        </p>
      )}
      <UsagePeriodControls
        views={usagePeriodOptions()}
        view={view}
        period={period}
        periodText={periodLabel(view, period, firstDay)}
        firstDay={firstDay}
        today={today}
        fallback={initialPeriod}
        waiting={waiting}
        paged={view !== 'hour' && view !== 'year'}
        onLoad={(next, anchor, dates) => reload(next as StatsView, anchor, dates)}
      />
      <div className="stats-cards">
        <StatCard
          label={t('Est. value')}
          value={moneyFor(subscriptionRows)}
          detail={t('OAuth values use list prices. API costs may be estimates; neither is an invoice.')}
          loading={loading}
        />
        <StatCard
          label={t('API cost')}
          value={moneyFor(apiRows)}
          detail={t('OAuth values use list prices. API costs may be estimates; neither is an invoice.')}
          loading={loading}
        />
        <StatCard label={t('Tokens')} value={statsTokens(tokens, incomplete)} detail={tokenInfo} loading={loading} />
        <StatCard label={t('Requests')} value={statsCount(turns)} loading={loading} />
      </div>
      <div className="stats-mixes">
        <TokenMix totals={totals} loading={loading} />
        {Array.isArray(stats.uses) && !loading && <UsesCard uses={rows(stats.uses)} />}
      </div>
      {/* The legend and every bar band read from one order, so a provider keeps
        its colour no matter which metric or grain is showing. */}
      <UsageTrend
        daily={daily}
        hourly={hourly}
        view={view}
        providerOrder={providerOrder}
        providers={providers}
        providerNames={providerNames}
        period={period}
        loading={loading}
      />
      {error && <ErrorNotice error={error} failed={t("Couldn't load usage.")} className="stats-error" />}
      <div className="usage-table-shell">
        <table
          className={`usage-table stats-table${figures ? ' usage-two-line' : ''}`}
          aria-label={t('Token usage')}
          inert={loading ? true : undefined}
          ref={providerTable}
        >
          {/* The sort buttons stay reachable, so the header band is never hidden from assistive technology. */}
          <RouteHead name={t('Provider')} sort={sort} onSort={setSort} figures={figures} />
          {providers.map((provider) => {
            const id = String(provider.provider || '');
            const shareValue = usageNumber(provider.share);
            return (
              <ProviderRows
                key={id}
                provider={provider}
                open={!collapsed.has(id)}
                share={shareValue === null ? null : Math.round(shareValue * 100)}
                providerNames={providerNames}
                figures={figures}
                onToggle={toggleExpanded}
              />
            );
          })}
          {loading && (
            <tbody aria-hidden="true">
              {[0, 1, 2].map((row) => (
                <tr className="usage-skeleton-row" key={row}>
                  <td colSpan={10}>
                    <span className="usage-skeleton" style={{ width: '35%' }} />
                  </td>
                </tr>
              ))}
            </tbody>
          )}
          {!loading && !providers.length && (
            <tbody>
              <tr>
                <td className="usage-empty" colSpan={10}>
                  <div className="mx-empty-state" ref={emptyStateHost}>
                    {t('No usage recorded yet.')}
                  </div>
                </td>
              </tr>
            </tbody>
          )}
        </table>
      </div>
      {listed.error && !error && (
        <ErrorNotice error={listed.error} failed={t("Couldn't load usage.")} className="stats-error" />
      )}
      {!loading && rows(listed.conversations?.rows).length > 0 && (
        <UsageConversations
          conversations={record(listed.conversations)}
          page={listed.page}
          turning={listed.turning}
          figures={figures}
          above={providerTable}
          onPage={listed.turn}
          onOpen={(id) => {
            onClose?.();
            requestOpenSession(id);
          }}
        />
      )}
    </div>
  );
}
