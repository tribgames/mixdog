import { ArrowDown } from 'lucide-react';
import { type ReactNode, useState } from 'react';

import { CapabilityIcon } from '../CapabilityIcon';
import { ConnectorIcon } from '../connector-icon';
import { ConnectorLoginDialogs } from '../connector-login-dialogs';
import { uiFormatLocale, t } from '../i18n';
import { ProviderIcon } from '../provider-display';
import { formatTurnDuration } from '../text-format';
import { ConnectorAct, connectorName, extensionName, useConnectorServers, useStatsExtensions } from './stats-addons';
import { PlanFlow, Rod, Spark } from './stats-charts';
import { CurveChart, spanOf, stepOf } from './stats-curves';
import {
  byLead,
  evenedOf,
  hasDays,
  type ModelFilter,
  type PickRow,
  picksOf,
  plansOf,
  sharesOf,
  SPEED_FACTS,
  type SpeedFact,
  type SpeedRow,
  type SpeedSort,
  speedSort,
  speedsOf,
  STATS_AGENTS,
  type StatsFigures,
  statsInk,
  statsModelName,
  subscriptionOf,
  type TrendFact,
  valueOn,
} from './stats-figures';
import {
  Act,
  Cell,
  Empty,
  Head,
  hinted,
  inked,
  ModelMark,
  ModelName,
  percent,
  Rank,
  StatsList,
  useStatsLayout,
  Word,
} from './stats-parts';
import type { StatsApi, StatsRoutes } from './stats-routes';

/** What every page is drawn from. */
export interface StatsView {
  figures: StatsFigures;
  filter?: ModelFilter;
  /** `all`, or the id of an agent. */
  agent: string;
  sort: SpeedSort;
  onSort(sort: SpeedSort): void;
  routes: StatsRoutes;
  onConnectProvider(): void;
}

export const collecting = () => <Empty text={t('Collecting data')} />;
export const nothing = ({ filter }: StatsView) => (filter ? <Empty text={t('No models')} /> : collecting());

/** The button of a recommendation: only what a connected provider runs can be set, the rest leads to connecting one. */
function PickAct({ view, agent, row }: { view: StatsView; agent: { id: string; name: string }; row: PickRow }) {
  const { routes } = view;
  if (!routes.ready) return <span className="pubstats-act" />;
  const usable = routes.routeOf(agent.id, row) !== null;
  const key = `${agent.id} ${row.model}`;
  return (
    <Act
      used={usable && routes.inUse(agent.id, row)}
      label={usable ? t('Apply') : t('Connect')}
      name={`${agent.name} ${statsModelName(row.model)}`}
      busy={routes.saving === key}
      disabled={Boolean(routes.saving)}
      onPress={() => (usable ? void routes.apply(key, [{ agent: agent.id, row }]) : view.onConnectProvider())}
    />
  );
}

export function PicksPage({ view }: { view: StatsView }) {
  const { figures, filter } = view;
  const all = STATS_AGENTS.map((agent) => ({ agent, rows: picksOf(figures, agent.id, filter) })).filter(
    ({ rows }) => rows.length
  );
  if (!all.length) return nothing(view);
  return (
    <div className="pubstats-page">
      <div className="pubstats-picks">
        {all.map(({ agent, rows }) => (
          <section key={agent.id}>
            <h3>{agent.name}</h3>
            <ol>
              {rows.map((row, index) => (
                <li key={row.model}>
                  <span className="pubstats-place">
                    <Word>{index + 1}</Word>
                  </span>
                  <ModelMark maker={row.maker} model={row.model} />
                  <ModelName model={row.model} effort={row.effort} />
                  <b className="pubstats-big">
                    <Word>{`${Math.round(row.share)}%`}</Word>
                  </b>
                  <PickAct view={view} agent={agent} row={row} />
                </li>
              ))}
            </ol>
          </section>
        ))}
      </div>
    </div>
  );
}

const ModelCell = ({ row, opens }: { row: { model: string; maker: string; effort?: string }; opens?: boolean }) => (
  <Cell className="pubstats-who">
    <ModelMark maker={row.maker} model={row.model} />
    <ModelName model={row.model} effort={row.effort} opens={opens} />
  </Cell>
);

export function SharePage({ view }: { view: StatsView }) {
  const { phone, tight } = useStatsLayout();
  const all = sharesOf(view.figures, view.filter);
  if (!all.length) return nothing(view);
  const wide = phone ? 32 : tight ? 88 : 168;
  // A single day has no course.
  const course = all.some((row) => row.course);
  return (
    <div className="pubstats-page">
      <StatsList
        label={t('Model share')}
        cols={`${phone ? 54 : 64}px minmax(0,1fr) ${course ? `${wide}px ` : ''}${phone ? 60 : tight ? 96 : 104}px`}
        heads={
          <>
            <Head>{t('Rank')}</Head>
            <Head className="pubstats-in">{t('Model')}</Head>
            {course && <Head>{t('Trend')}</Head>}
            <Head className="pubstats-end" tip={t('Of all requests')}>
              {t('Share')}
            </Head>
          </>
        }
        count={all.length}
        row={(index) => {
          const row = all[index];
          if (!row) return null;
          return (
            <>
              <Cell>
                <Rank rank={row.rank} move={row.move} />
              </Cell>
              <ModelCell row={row} />
              {course && (
                <Cell>
                  <Spark course={row.course} wide={wide} high={32} />
                </Cell>
              )}
              <Cell className="pubstats-end pubstats-big">
                <Word>{percent(row.share)}</Word>
              </Cell>
            </>
          );
        }}
      />
    </div>
  );
}

export const thousands = (tokens: number) =>
  `${tokens >= 9_950 ? Math.round(tokens / 1000) : (tokens / 1000).toFixed(1)}k`;

/** Published as whole per cents. */
export const whole = (value: number) => `${Number(value.toFixed(1))}%`;

/** What the columns of 모델 성능 are called and mean, what they say, and what a figure that is missing means. */
export const speedFacts = (): Record<
  SpeedFact,
  { name: string; tip: string; say(value: number): string; none: string }
> => ({
  kept: { name: t('Code kept'), tip: t('Lines still in git after 7 days'), say: whole, none: t('No measurement') },
  taskTokens: {
    name: t('Tokens per task'),
    tip: t('All tokens of one task'),
    say: thousands,
    none: t('No measurement'),
  },
  taskLimit: {
    name: t('Limit per task'),
    tip: t('Of a $20 subscription'),
    say: (value) => `${value < 1 ? Number(value.toPrecision(2)) : value.toFixed(1)}%`,
    none: t('No such subscription'),
  },
  taskMs: {
    name: t('Time per task'),
    tip: t('Without waiting for you'),
    say: (value) => formatTurnDuration(value) || formatTurnDuration(1000),
    none: t('No measurement'),
  },
  tokS: {
    name: 'tok/s',
    tip: t('Output tokens per second'),
    say: (value) => String(Math.round(value)),
    none: t('Speed not provided'),
  },
  ttftMs: {
    name: 'TTFT',
    tip: t('Time to the first token'),
    say: (value) => t('{{seconds}}s', { seconds: (value / 1000).toFixed(1) }),
    none: t('Speed not provided'),
  },
});

export function speedFigure(
  row: SpeedRow,
  key: SpeedFact,
  { say, none }: { say(value: number): string; none: string }
): ReactNode {
  const value = row[key];
  return value === undefined ? (
    <span className="pubstats-none" title={none}>
      —
    </span>
  ) : (
    <Word>{say(value)}</Word>
  );
}

const SPEED_WIDE: Record<'full' | 'slim' | 'tight' | 'phone', Record<SpeedFact, number>> = {
  full: { kept: 96, taskLimit: 88, taskMs: 92, taskTokens: 92, tokS: 64, ttftMs: 64 },
  slim: { kept: 88, taskLimit: 78, taskMs: 82, taskTokens: 80, tokS: 54, ttftMs: 56 },
  tight: { kept: 48, taskLimit: 48, taskMs: 66, taskTokens: 48, tokS: 33, ttftMs: 36 },
  phone: { kept: 48, taskLimit: 48, taskMs: 66, taskTokens: 50, tokS: 44, ttftMs: 44 },
};

export function SpeedPage({
  view,
  lang,
  onOpen,
}: {
  view: StatsView;
  /** `all`, or one of the languages kept code is told by. */
  lang: string;
  /** Opens a Lead model's figures over time. */
  onOpen(model: string): void;
}) {
  if (lang !== 'all') return <LanguagePage view={view} lang={lang} />;
  return <AllSpeeds view={view} onOpen={onOpen} />;
}

function AllSpeeds({ view, onOpen }: { view: StatsView; onOpen(model: string): void }) {
  const { figures, filter, agent, sort: wanted, onSort } = view;
  const { phone, tight, slim } = useStatsLayout();
  // Words of two take two lines where the columns are slim, and in the languages whose words are long.
  const folded = tight || uiFormatLocale() !== 'ko';
  const rows = (figures.speed[agent] ?? []).filter(filter ?? (() => true));
  // What none of them has a figure for is no column: kept code comes a week after the first reports.
  const facts = SPEED_FACTS.filter(({ key }) => rows.some((row) => row[key] !== undefined));
  const shown = phone ? facts.slice(0, 3) : facts;
  const sort = speedSort(rows, shown.some(({ key }) => key === wanted.key) ? wanted : { key: 'kept', turned: false });
  const all = speedsOf(figures, agent, sort, filter);
  if (!all.length) return nothing(view);
  const leads = new Set((figures.speed.lead ?? []).map(({ model }) => model));
  const words = speedFacts();
  const wide = SPEED_WIDE[phone ? 'phone' : tight ? 'tight' : slim ? 'slim' : 'full'];
  const cols = shown.map(({ key }) => `${wide[key]}px`).join(' ');
  return (
    <div className="pubstats-page pubstats-speed" data-folded={folded ? '' : undefined}>
      <StatsList
        label={t('Model performance')}
        cols={`minmax(0,1fr) ${cols}`}
        heads={
          <>
            <Head className="pubstats-in">{t('Model')}</Head>
            {shown.map(({ key, low = false }) => {
              const { name, tip } = words[key];
              const on = sort.key === key;
              return (
                <Head key={key} className="pubstats-end">
                  <button
                    type="button"
                    className="pubstats-sort"
                    aria-label={`${name}, ${tip}`}
                    aria-pressed={on}
                    data-up={on && low !== sort.turned ? '' : undefined}
                    {...hinted(tip)}
                    onClick={() => onSort({ key, turned: on && !sort.turned })}
                  >
                    <span>
                      {on && <ArrowDown size={12} aria-hidden="true" />}
                      {folded ? name.replace(' ', '\n') : name}
                    </span>
                  </button>
                </Head>
              );
            })}
          </>
        }
        count={all.length}
        onRow={(index) => {
          const model = all[index]?.model ?? '';
          return leads.has(model) ? () => onOpen(model) : undefined;
        }}
        row={(index) => {
          const row = all[index];
          return (
            row && (
              <>
                <ModelCell row={row} opens={leads.has(row.model)} />
                {shown.map(({ key }, at) => (
                  <Cell key={key} className={at ? 'pubstats-end' : 'pubstats-end pubstats-big'}>
                    {speedFigure(row, key, words[key])}
                  </Cell>
                ))}
              </>
            )
          );
        }}
      />
    </div>
  );
}

/** Kept code by language: one figure, ranked. The others do not depend on the language. */
function LanguagePage({ view, lang }: { view: StatsView; lang: string }) {
  const { phone, tight } = useStatsLayout();
  const all = (view.figures.languages.find((one) => one.lang === lang)?.rows ?? []).filter(view.filter ?? (() => true));
  if (!all.length) return nothing(view);
  return (
    <div className="pubstats-page pubstats-speed" data-folded={tight ? '' : undefined}>
      <StatsList
        label={t('Model performance')}
        cols={phone ? 'minmax(0,1fr) 84px' : tight ? '64px minmax(0,1fr) 96px' : '64px 188px minmax(0,1fr) 96px'}
        className="pubstats-addons"
        heads={
          <>
            {!phone && <Head>{t('Rank')}</Head>}
            <Head className="pubstats-in">{t('Model')}</Head>
            {!tight && <Head />}
            <Head className="pubstats-end" tip={t('Lines still in git after 7 days')}>
              {t('Code kept')}
            </Head>
          </>
        }
        count={all.length}
        row={(index) => {
          const row = all[index];
          if (!row) return null;
          const rod = (
            <span className="pubstats-lone" style={inked(statsInk(row.maker))}>
              <Rod on={0} used={row.kept} />
            </span>
          );
          return (
            <>
              {!phone && (
                <Cell>
                  <Rank rank={index + 1} />
                </Cell>
              )}
              <Cell className="pubstats-who">
                <ModelMark maker={row.maker} model={row.model} />
                <span className="pubstats-name">
                  <b>
                    <Word>{statsModelName(row.model)}</Word>
                  </b>
                  {tight && rod}
                </span>
              </Cell>
              {!tight && <Cell>{rod}</Cell>}
              <Cell className="pubstats-end pubstats-big">
                <Word>{whole(row.kept)}</Word>
              </Cell>
            </>
          );
        }}
      />
    </div>
  );
}

/** As many curves as can be told apart. */
const TREND_MODELS = 6;
/** Kept code is measured seven days after it was written. */
const KEPT_LATER = 7;

/** A time as its curve has it: beyond a minute to ten seconds. */
const roundTime = (ms: number) =>
  Math.max(1000, ms < 59_500 ? Math.round(ms / 1000) * 1000 : Math.round(ms / 10_000) * 10_000);

/** 성능 추이: one figure of the most used Lead models over the days; the one that was pressed stands in front. */
export function SpeedTrendPage({
  figures,
  fact,
  opened,
}: {
  figures: StatsFigures;
  fact: TrendFact;
  opened: string | null;
}) {
  const { tight, height } = useStatsLayout();
  const [front, setFront] = useState(opened ?? undefined);
  const [day, setDay] = useState<number | null>(null);
  const all = figures.trend
    .filter((row) => hasDays(row[fact]))
    .sort(byLead(figures))
    .filter(({ model }, index) => index < TREND_MODELS || model === front);
  if (!all.length) return collecting();
  const words = speedFacts();
  const say = { kept: percent, taskMs: (value: number) => words.taskMs.say(roundTime(value)), tokS: words.tokS.say }[
    fact
  ];
  const last = fact === 'kept' ? KEPT_LATER : 0;
  const curves = all.map((row) => {
    const line = evenedOf(row[fact] ?? []).map(({ ago, value }) => ({ ago: ago + last, value }));
    const end = line.at(-1)?.value ?? 0;
    return {
      id: row.model,
      name: statsModelName(row.model),
      ink: statsInk(row.maker),
      days: line,
      end,
      said: say(end),
    };
  });
  const values = curves.flatMap(({ days: line }) => line.map(({ value }) => value));
  const top = Math.max(...values) * 1.12;
  const scale = {
    // A difference of a few points would not show from nothing.
    kept: {
      base: Math.min(70, Math.floor(Math.min(...values) / 10) * 10),
      top: 100,
      step: tight ? 10 : 5,
      tick: whole,
    },
    taskMs: {
      top,
      step: stepOf([15_000, 30_000, 60_000, 120_000, 300_000, 600_000, 1_200_000], top, 6.6),
      tick: (value: number) => (value ? words.taskMs.say(value) : '0'),
    },
    tokS: { top, step: stepOf([5, 10, 20, 50, 100, 200, 500], top, 6.6), tick: String },
  }[fact];
  return (
    <div className={tight ? 'pubstats-page pubstats-trend' : 'pubstats-page is-full'}>
      <section className="pubstats-frame">
        <CurveChart
          id="speed"
          label={words[fact].name}
          figures={figures}
          span={spanOf(curves.map(({ days }) => days))}
          last={last}
          curves={curves}
          scale={scale}
          side={tight ? 0 : 212}
          high={tight ? 320 : height - 60}
          front={front}
          onFront={setFront}
          day={day}
          onDay={setDay}
          pointed={(at) =>
            curves
              .flatMap(({ id, name, days: line }) => {
                const value = valueOn(line, at);
                return value === null ? [] : [{ id, name, value }];
              })
              .sort((a, b) => b.value - a.value)
              .map(({ id, name, value }) => ({ id, name, says: [say(value)] }))
          }
        />
      </section>
    </div>
  );
}

export function PlansPage({ view: { figures } }: { view: StatsView }) {
  const { phone, height } = useStatsLayout();
  const groups = plansOf(figures);
  if (!groups.length) return collecting();
  return (
    <div className="pubstats-page">
      <PlanFlow groups={groups} high={phone ? 620 : height - 64} />
    </div>
  );
}

export function MixPage({ view: { figures } }: { view: StatsView }) {
  const { phone, tight } = useStatsLayout();
  const all = figures.mix;
  if (!all.length) return collecting();
  const providers = [
    ...new Set([...plansOf(figures).map(({ provider }) => provider), ...all.flatMap(({ members }) => members)]),
  ];
  const named = !tight && providers.length <= 6;
  return (
    <div className="pubstats-page pubstats-mix">
      <StatsList
        label={t('Plan combinations')}
        cols={`${phone ? 52 : 64}px repeat(${providers.length},minmax(0,1fr)) ${phone ? 60 : 76}px`}
        heads={
          <>
            <Head>{t('Rank')}</Head>
            {providers.map((id) => {
              const { name, icon } = subscriptionOf(id);
              const size = named ? 14 : 18;
              return (
                <Head key={id} className="pubstats-mix-head">
                  {icon && <ProviderIcon provider={icon} width={size} height={size} />}
                  <span className={named || !icon ? undefined : 'pubstats-sr'}>{name}</span>
                </Head>
              );
            })}
            <Head className="pubstats-end" tip={t('Of everybody with a subscription')}>
              {t('Share')}
            </Head>
          </>
        }
        count={all.length}
        row={(index) => {
          const row = all[index];
          if (!row) return null;
          const on = providers.map((id) => row.members.includes(id));
          const [from, till] = [on.indexOf(true), on.lastIndexOf(true)];
          return (
            <>
              <Cell>
                <Rank rank={row.rank} move={row.move} />
              </Cell>
              {row.members.length ? (
                <>
                  {till > from && (
                    <i
                      className="pubstats-tie"
                      style={inked('var(--mx-text)', {
                        gridColumn: `${from + 2} / ${till + 3}`,
                        '--n': till - from + 1,
                      })}
                    />
                  )}
                  {providers.map((id, at) => {
                    const { name, ink } = subscriptionOf(id);
                    return (
                      <Cell
                        key={id}
                        className={on[at] ? 'pubstats-dot is-on' : 'pubstats-dot'}
                        style={inked(ink, { gridColumn: at + 2 })}
                      >
                        {on[at] && <span className="pubstats-sr">{name}</span>}
                      </Cell>
                    );
                  })}
                </>
              ) : (
                <Cell className="pubstats-many" style={{ gridColumn: `2 / ${providers.length + 2}` }}>
                  {t('5 or more')}
                </Cell>
              )}
              <Cell className="pubstats-end pubstats-big">
                <Word>{percent(row.share)}</Word>
              </Cell>
            </>
          );
        }}
      />
    </div>
  );
}

const Swatch = ({ soft = false }: { soft?: boolean }) => (
  <i className={soft ? 'pubstats-swatch is-soft' : 'pubstats-swatch'} />
);

export function AddonMark({ kind, id, size = 28 }: { kind: 'extensions' | 'connectors'; id: string; size?: number }) {
  return (
    <span className="pubstats-tile is-raw" style={{ '--s': `${size}px` } as React.CSSProperties} aria-hidden="true">
      {kind === 'extensions' ? (
        <CapabilityIcon kind="builtin" name={id} size={size} />
      ) : (
        <ConnectorIcon id={id} name={connectorName(id)} className="pubstats-connector" />
      )}
    </span>
  );
}

function AddonsPage({
  kind,
  figures,
  act,
}: {
  kind: 'extensions' | 'connectors';
  figures: StatsFigures;
  /** What stands at the end of a row. */
  act(id: string, name: string): ReactNode;
}) {
  const { phone, tight } = useStatsLayout();
  const all = figures[kind];
  if (!all.length) return collecting();
  const nameOf = kind === 'extensions' ? extensionName : connectorName;
  const title = kind === 'extensions' ? t('Extensions') : t('Connectors');
  const cols = phone
    ? 'minmax(0,1fr) 42px 54px 74px'
    : tight
      ? '56px minmax(0,1fr) 56px 72px 92px'
      : '64px 172px minmax(0,1fr) 72px 76px 104px';
  return (
    <div className="pubstats-page">
      <StatsList
        label={title}
        cols={cols}
        className="pubstats-addons"
        heads={
          <>
            {!phone && <Head>{t('Rank')}</Head>}
            <Head className="pubstats-in">{title}</Head>
            {!tight && <Head />}
            <Head className="pubstats-end" tip={t('People who used it')}>
              <Swatch />
              {t('Statistics: Used')}
            </Head>
            <Head className="pubstats-end" tip={t('People who have it on')}>
              <Swatch soft />
              {t('Enabled')}
            </Head>
            <Head />
          </>
        }
        count={all.length}
        row={(index) => {
          const row = all[index];
          if (!row) return null;
          const name = nameOf(row.id);
          return (
            <>
              {!phone && (
                <Cell>
                  <Rank rank={row.rank} move={row.move} />
                </Cell>
              )}
              <Cell className="pubstats-who">
                <AddonMark kind={kind} id={row.id} />
                <span className="pubstats-name">
                  <b>
                    <Word>{name}</Word>
                  </b>
                  {tight && <Rod on={row.on} used={row.used} />}
                </span>
              </Cell>
              {!tight && (
                <Cell>
                  <Rod on={row.on} used={row.used} />
                </Cell>
              )}
              <Cell className="pubstats-end">
                <Word>{`${row.used}%`}</Word>
              </Cell>
              <Cell className="pubstats-end pubstats-big">
                <Word>{`${row.on}%`}</Word>
              </Cell>
              <Cell className="pubstats-end">{act(row.id, name)}</Cell>
            </>
          );
        }}
      />
    </div>
  );
}

export function ExtensionsPage({
  figures,
  api,
  onInstall,
}: {
  figures: StatsFigures;
  api: StatsApi | undefined;
  /** Opens the settings that install the extension asked for. */
  onInstall(): void;
}) {
  const { inUse, adding, add } = useStatsExtensions(api, onInstall);
  return (
    <AddonsPage
      kind="extensions"
      figures={figures}
      act={(id, name) => (
        <Act
          used={inUse(id)}
          label={t('Add')}
          name={name}
          busy={adding === id}
          disabled={Boolean(adding)}
          onPress={() => void add(id)}
        />
      )}
    />
  );
}

export function ConnectorsPage({ figures, onLeave }: { figures: StatsFigures; onLeave(): void }) {
  const status = useConnectorServers();
  return (
    <>
      <AddonsPage
        kind="connectors"
        figures={figures}
        act={(id) => <ConnectorAct id={id} status={status} onLeave={onLeave} />}
      />
      <ConnectorLoginDialogs />
    </>
  );
}
