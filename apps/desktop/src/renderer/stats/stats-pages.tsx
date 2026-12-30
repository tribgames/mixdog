import { ArrowDown } from 'lucide-react';
import { type CSSProperties, Fragment, type ReactNode } from 'react';

import { CapabilityIcon } from '../CapabilityIcon';
import { ConnectorIcon } from '../connector-icon';
import { ConnectorLoginDialogs } from '../connector-login-dialogs';
import { uiFormatLocale, t } from '../i18n';
import { ProviderIcon } from '../provider-display';
import { ConnectorAct, connectorName, extensionName, useConnectorServers, useStatsExtensions } from './stats-addons';
import { PlanFlow, Rod, Spark } from './stats-charts';
import {
  type AddonKind,
  type EffortSpeed,
  inOrder,
  KEPT,
  type ModelFilter,
  modelLines,
  plansOf,
  type ShareRow,
  sharesOf,
  SPEED_FACTS,
  type SpeedFact,
  type SpeedSort,
  speedSort,
  speedsOf,
  type StatsAgent,
  type StatsFigures,
  statsModelName,
  subscriptionOf,
  TREND_FACTS,
  type TrendFact,
  trendFacts,
} from './stats-figures';
import {
  byPercent,
  duration,
  limitPercent,
  onOneLine,
  people,
  perSecond,
  points,
  sharePercent,
  tokens,
  whole,
} from './stats-format';
import {
  Act,
  actRoom,
  Cell,
  Empty,
  Head,
  hinted,
  inked,
  ModelMark,
  ModelName,
  NoFigures,
  penned,
  Rank,
  StatsList,
  useStatsLayout,
  Word,
} from './stats-parts';
import type { StatsApi, StatsRoutes } from './stats-routes';
import { isDrawn, MOST_MODELS, TrendCards, type TrendScale } from './stats-trend';
import { uiNumber } from '../ui-format';

/** What every page is drawn from. */
export interface StatsView {
  figures: StatsFigures;
  /** The agents of this app, in its order. */
  agents: readonly StatsAgent[];
  filter?: ModelFilter;
  /** The same for one agent: of the usable models those that it can use. */
  filterOf(agent: string): ModelFilter | undefined;
  /** `all`, or the id of an agent. */
  agent: string;
  /** `null` until a column is chosen. */
  sort: SpeedSort | null;
  onSort(sort: SpeedSort): void;
  routes: StatsRoutes;
  /** Whose settings a page can change; without anybody nothing on it is about that. */
  isOwn: boolean;
  onConnectProvider(): void;
}

/** What stands where no row is left: `told`, there are some, and the filter leaves none of them. */
export const nothing = (told: boolean) => (told ? <Empty text={t('No models')} /> : <NoFigures />);

/** The button of a recommendation: only what a connected provider runs can be set, the rest leads to connecting one. */
function PickAct({ view, agent, row }: { view: StatsView; agent: StatsAgent; row: ShareRow }) {
  const { routes } = view;
  const place = routes.placeOf(agent.id, row);
  const usable = place !== 'elsewhere';
  return (
    <Act
      used={place === 'unknown' ? undefined : place === 'used'}
      label={usable ? t('Apply') : t('Connect')}
      name={`${agent.name} ${statsModelName(row.model)}`}
      busy={routes.isSaving(agent.id, row)}
      disabled={routes.saving}
      onPress={() => (usable ? void routes.apply(agent.id, row) : view.onConnectProvider())}
    />
  );
}

/** How many of the models an agent uses the most are recommended for it. */
const MOST_PICKS = 3;

export function PicksPage({ view }: { view: StatsView }) {
  const { figures, filterOf, agents, isOwn } = view;
  const all = agents
    .map((agent) => ({ agent, rows: sharesOf(figures, filterOf(agent.id), agent.id).slice(0, MOST_PICKS) }))
    .filter(({ rows }) => rows.length);
  if (!all.length) return nothing(agents.some(({ id }) => sharesOf(figures, undefined, id).length));
  return (
    <div className="pubstats-page">
      <div
        className="pubstats-picks"
        data-own={isOwn ? '' : undefined}
        style={{ '--act': `${actRoom(t('Apply'), t('Connect'))}px` } as CSSProperties}
      >
        {all.map(({ agent, rows }, index) => (
          // biome-ignore lint/suspicious/noArrayIndexKey: each has its place
          <section key={index}>
            <h3>{agent.name}</h3>
            <ol style={{ '--least': view.filter ? rows.length : MOST_PICKS } as CSSProperties}>
              {rows.map((row, place) => (
                // biome-ignore lint/suspicious/noArrayIndexKey: a row is its place in the ranking
                <li key={place}>
                  <Fragment key={`${agent.id} ${row.model}`}>
                    <span className="pubstats-place">
                      <Word>{uiNumber(row.rank)}</Word>
                    </span>
                    <ModelMark maker={row.maker} model={row.model} />
                    <ModelName model={row.model} effort={row.effort} />
                    <b className="pubstats-big">
                      <Word>{sharePercent(row.share)}</Word>
                    </b>
                    {isOwn && <PickAct view={view} agent={agent} row={row} />}
                  </Fragment>
                </li>
              ))}
            </ol>
          </section>
        ))}
      </div>
    </div>
  );
}

const ModelCell = ({
  row: { model, maker },
  effort,
  opens,
}: {
  row: { model: string; maker: string };
  /** The one the figures beside it are of. */
  effort?: string;
  opens?: boolean;
}) => (
  <Cell className="pubstats-who">
    <ModelMark maker={maker} model={model} />
    <ModelName model={model} effort={effort} opens={opens} />
  </Cell>
);

export function SharePage({ view }: { view: StatsView }) {
  const { phone, small, tight } = useStatsLayout();
  const all = sharesOf(view.figures, view.filter);
  if (!all.length) return nothing(sharesOf(view.figures).length > 0);
  const wide = small ? 28 : phone ? 32 : tight ? 88 : 168;
  return (
    <div className="pubstats-page">
      <StatsList
        label={t('Model share')}
        cols={`${small ? 32 : phone ? 34 : 64}px minmax(0,1fr) ${wide}px ${small ? 50 : phone ? 64 : tight ? 60 : 120}px`}
        className="pubstats-shares"
        heads={
          <>
            <Head>{t('Rank')}</Head>
            <Head className="pubstats-in">{t('Model')}</Head>
            <Head>{t('Trend')}</Head>
            <Head className="pubstats-end" tip={t('Of all requests')}>
              {t('Share')}
            </Head>
          </>
        }
        count={all.length}
        keyOf={(index) => `${all[index]?.model}`}
        row={(index) => {
          const row = all[index];
          if (!row) return null;
          return (
            <>
              <Cell>
                <Rank rank={row.rank} move={row.move} />
              </Cell>
              <ModelCell row={row} />
              <Cell>
                <Spark course={row.course} wide={wide} high={32} />
              </Cell>
              <Cell className="pubstats-end pubstats-big">
                <Word>{sharePercent(row.share)}</Word>
              </Cell>
            </>
          );
        }}
      />
    </div>
  );
}

const headed = (name: string) => ({ name: onOneLine(name), folded: name.replace(' ', '\n') });

/** What the columns of 모델 성능 are called and mean, what they say, and what a figure that is missing means. */
export const speedFacts = (): Record<
  SpeedFact,
  { name: string; folded: string; tip: string; say(value: number): string; none: string }
> => ({
  kept: {
    ...headed(t('Code kept')),
    tip: t('Lines still there 24 hours after they were written'),
    say: whole,
    none: t('No measurement'),
  },
  taskTokens: {
    ...headed(t('Tokens per task')),
    tip: t('All tokens of one task'),
    say: tokens,
    none: t('No measurement'),
  },
  taskLimit: {
    ...headed(t('Limit per task')),
    tip: t('Of a $20 subscription'),
    say: limitPercent,
    none: t('No such subscription'),
  },
  taskMs: {
    ...headed(t('Time per task')),
    tip: t('Without waiting for you'),
    say: duration,
    none: t('No measurement'),
  },
  tokS: {
    ...headed('tok/s'),
    tip: t('Output tokens per second'),
    say: perSecond,
    none: t('Speed not provided'),
  },
});

function speedFigure(
  row: EffortSpeed,
  key: SpeedFact,
  { say, none }: { say(value: number): string; none: string }
): ReactNode {
  const value = row[key];
  // Of a model with few requests nothing but its kept code is told, whatever its provider.
  const hasTasks = row.taskMs !== undefined || row.taskTokens !== undefined;
  return value === undefined ? (
    <span className="pubstats-none" {...hinted(hasTasks ? none : t('No measurement'))}>
      —
    </span>
  ) : (
    <Word>{say(value)}</Word>
  );
}

const SPEED_WIDE: Record<'full' | 'tight', Record<SpeedFact, number>> = {
  full: { kept: 88, taskLimit: 78, taskMs: 82, taskTokens: 80, tokS: 54 },
  tight: { kept: 48, taskLimit: 52, taskMs: 66, taskTokens: 48, tokS: 33 },
};
/** On a phone the figures have a line of their own under the name; these two are narrow at its ends, the others part the rest. */
const LINED = { kept: 72, tokS: 40 };
const LINED_SLIM = { kept: 58, tokS: 38 };
/** What is around that line (stats.css), and a name of a column on one line. */
const LINED_EDGES = 24;
const LINED_NAME = 58;

/** Opens a model's figures over time at an effort, with the one that is wanted first. */
type OpenSpeed = (row: EffortSpeed, fact: TrendFact) => void;

/** The models, each at each effort: one list, ranked over all of them. */
export function SpeedPage({ view, onOpen }: { view: StatsView; onOpen: OpenSpeed }) {
  const { figures, filter, agent, sort: wanted, onSort } = view;
  const { phone, tight, width } = useStatsLayout();
  const isSlim = phone ? (width - LINED_EDGES - LINED.kept - LINED.tokS) / 3 < LINED_NAME : tight;
  // Words of two take two lines where the columns are slim, and in the languages whose words are long.
  const folded = isSlim || uiFormatLocale() !== 'ko';
  const known = speedsOf(figures, agent, KEPT);
  // What an agent has no figure for with any model is no column, whichever are chosen: many write no code that is kept. Of
  // all together each has its place.
  const shown = SPEED_FACTS.filter(({ key }) => agent === 'all' || known.some((row) => row[key] !== undefined));
  const sort = speedSort(
    wanted,
    shown.map(({ key }) => key)
  );
  const all = speedsOf(figures, agent, sort, filter);
  if (!all.length) return nothing(known.length > 0);
  // What is told by day is told of all agents together.
  const everybody = agent === 'all' ? known : speedsOf(figures, 'all', KEPT);
  /** What the page of a pressed row stands on: the figure the rows are sorted by, or the first one that is told by day. */
  const opens = ({ model, effort }: EffortSpeed) => {
    const row = everybody.find((one) => one.model === model && one.effort === effort);
    const told = TREND_FACTS.filter((fact) => row?.[fact] !== undefined);
    return told.find((fact) => fact === sort.key) ?? told[0];
  };
  const words = speedFacts();
  const wide = SPEED_WIDE[tight ? 'tight' : 'full'];
  /** A long time has its room on one line where the figures beside it keep theirs: "20 Min. 20 Sek.". */
  const least = (key: SpeedFact) =>
    key === 'taskMs' && !isSlim ? Math.ceil((penned(duration(1_220_000), 400) * 13) / 12) : 0;
  const ends = isSlim ? LINED_SLIM : LINED;
  // The name above has the width of the columns: without one that takes the rest, the ends share it.
  const isFilled = shown.some(({ key }) => key !== 'kept' && key !== 'tokS');
  const lined = ({ key }: { key: SpeedFact }) => {
    if (key !== 'kept' && key !== 'tokS') return `minmax(${least(key)}px,1fr)`;
    return isFilled ? `${ends[key]}px` : `minmax(${ends[key]}px,1fr)`;
  };
  const cols = phone ? shown.map(lined) : shown.map(({ key }) => `${wide[key]}px`);
  return (
    <div
      className={phone ? 'pubstats-page pubstats-speed is-lined' : 'pubstats-page pubstats-speed'}
      data-folded={folded ? '' : undefined}
    >
      <StatsList
        label={t('Model performance')}
        cols={[...(phone ? [] : [tight ? '28px' : '48px', 'minmax(0,1fr)']), ...cols].join(' ')}
        rowHigh={phone ? 70 : undefined}
        heads={
          <>
            {!phone && <Head>{t('Rank')}</Head>}
            <Head className={phone ? 'sr-only' : 'pubstats-in'}>{t('Model')}</Head>
            {shown.map(({ key, low = false }) => {
              const { name, folded: twoLines, tip } = words[key];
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
                      {folded ? twoLines : name}
                    </span>
                  </button>
                </Head>
              );
            })}
          </>
        }
        count={all.length}
        keyOf={(index) => `${all[index]?.model} ${all[index]?.effort}`}
        onRow={(index) => {
          const row = all[index];
          const fact = row && opens(row);
          return fact && (() => onOpen(row, fact));
        }}
        row={(index) => {
          const row = all[index];
          return (
            row && (
              <>
                {!phone && <Cell>{row.rank && <Rank rank={row.rank} />}</Cell>}
                <ModelCell row={row} effort={row.effort} opens={opens(row) !== undefined} />
                {shown.map(({ key }) => (
                  <Cell key={key} className={key === sort.key ? 'pubstats-end pubstats-big' : 'pubstats-end'}>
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

const TREND_SCALES: Record<TrendFact, TrendScale> = {
  kept: { least: 10, most: 100, broad: 100 },
  taskMs: { least: 60_000, broad: 1_220_000, isMany: true },
  tokS: { least: 20, broad: 188, isMany: true },
};

/** 날짜별 추이: one figure of the best models over the days, by the best row model performance has of each, those without a
 *  curve last; the one that was pressed comes first with its effort in front, and is there whatever its place. */
export function SpeedTrendPage({
  view,
  fact,
  opened,
}: {
  view: StatsView;
  fact: TrendFact;
  opened: Pick<EffortSpeed, 'model' | 'effort'> | null;
}) {
  const { figures, filter } = view;
  const all = modelLines(figures, fact, filter);
  if (!all.length) return nothing(trendFacts(figures).includes(fact));
  const isOpened = ({ model }: { model: string }) => model === opened?.model;
  const models = all
    .sort((a, b) => Number(isOpened(b)) - Number(isOpened(a)))
    .slice(0, MOST_MODELS)
    .sort((a, b) => Number(isOpened(b)) - Number(isOpened(a)) || Number(isDrawn(b)) - Number(isDrawn(a)))
    .map(({ model, maker, lines }) => ({
      ...{ id: model, name: statsModelName(model), maker, lines },
      front: model === opened?.model ? opened.effort : undefined,
    }));
  const { name, say } = speedFacts()[fact];
  return (
    <div className="pubstats-page">
      <TrendCards
        label={name}
        figures={figures}
        models={models}
        scale={TREND_SCALES[fact]}
        say={say}
        change={(now, was) => (fact === 'kept' ? points(now - was) : byPercent(now, was))}
      />
    </div>
  );
}
export function PlansPage({ view: { figures } }: { view: StatsView }) {
  const { height } = useStatsLayout();
  const groups = plansOf(figures);
  if (!groups.length) return <NoFigures />;
  return (
    <div className="pubstats-page">
      <PlanFlow groups={groups} high={height - 32} />
    </div>
  );
}

export function MixPage({ view: { figures } }: { view: StatsView }) {
  const { phone, small, tight } = useStatsLayout();
  const all = figures.mix;
  if (!all.length) return <NoFigures />;
  // In one order, whichever is the largest: a column stays where it is.
  const providers = inOrder([
    ...plansOf(figures).map(({ provider }) => provider),
    ...all.flatMap((row) => row.members),
  ]);
  const named = !tight && providers.length <= 6;
  return (
    <div className="pubstats-page pubstats-mix">
      <StatsList
        label={t('Plan combinations')}
        cols={`${small ? 32 : phone ? 52 : 64}px repeat(${providers.length},minmax(0,1fr)) ${small ? 50 : phone ? 60 : 76}px`}
        heads={
          <>
            <Head>{t('Rank')}</Head>
            {providers.map((id) => {
              const { name, icon } = subscriptionOf(id);
              const size = named || small ? 14 : 18;
              return (
                <Head key={id} className="pubstats-mix-head">
                  {icon && <ProviderIcon provider={icon} width={size} height={size} />}
                  <span className={named || !icon ? undefined : 'sr-only'}>{name}</span>
                </Head>
              );
            })}
            <Head className="pubstats-end" tip={t('Of everybody with a subscription')}>
              {t('Share')}
            </Head>
          </>
        }
        count={all.length}
        keyOf={(index) => `${all[index]?.members}`}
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
                        {on[at] && <span className="sr-only">{name}</span>}
                      </Cell>
                    );
                  })}
                </>
              ) : (
                <Cell className="pubstats-many" style={{ gridColumn: `2 / ${providers.length + 2}` }}>
                  <Word>{t('5 or more')}</Word>
                </Cell>
              )}
              <Cell className="pubstats-end pubstats-big">
                <Word>{sharePercent(row.share)}</Word>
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

export function AddonMark({ kind, id, size = 28 }: { kind: AddonKind; id: string; size?: number }) {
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

/** The columns of a page of add-ons, before the button at the end of each row and without one. */
const ADDON_COLS = {
  small: { own: '', none: 'minmax(0,1fr) 50px 54px' },
  phone: { own: 'minmax(0,1fr) 50px 56px', none: 'minmax(0,1fr) 64px 72px' },
  tight: { own: '56px minmax(0,1fr) 56px 72px', none: '56px minmax(0,1fr) 72px 80px' },
  full: { own: '64px 172px minmax(0,1fr) 72px 76px', none: '64px 172px minmax(0,1fr) 72px 88px' },
};
/** Where they would leave a name less than `LEAST_NAME`, one figure stands under the other (stats.css). */
const SHORT_COLS = { phone: 'minmax(0,1fr) 62px', tight: '56px minmax(0,1fr) 62px' };
const LEAST_NAME = { phone: 96, tight: 64 };
/** What of the page is no name: its frame, the rank, the mark and the two figures. */
const REST = { phone: 24 + 40 + 106, tight: 32 + 56 + 48 + 128 };
/** How wide the column of the button is at the least, and at the most: with room between it and the figure before it. On a
 *  phone it is no more than a third. */
const ACT_WIDE = { phone: [84, 124], tight: [92, 124], full: [104, 180] } as const;

function AddonsPage({
  kind,
  figures,
  act,
}: {
  kind: AddonKind;
  figures: StatsFigures;
  /** What stands at the end of a row, where anything does. */
  act?(id: string, name: string): ReactNode;
}) {
  const { phone, small, tight, width } = useStatsLayout();
  const nameOf = kind === 'extensions' ? extensionName : connectorName;
  const all = figures[kind];
  if (!all.length) return <NoFigures />;
  const title = kind === 'extensions' ? t('Extensions') : t('Connectors');
  // Few have a connector: its bars are drawn against the longest.
  const most = kind === 'extensions' ? 100 : Math.max(1, ...all.map(({ on }) => on));
  const size = phone ? 'phone' : tight ? 'tight' : 'full';
  const [least, widest] = ACT_WIDE[size];
  const part = phone ? Math.round(width * 0.34) : width;
  const forAct = act ? Math.min(widest, part, Math.max(least, actRoom(t('Add')) + 12)) : 0;
  const isShort = act && size !== 'full' && width - REST[size] - forAct < LEAST_NAME[size];
  const cols = isShort ? SHORT_COLS[size] : ADDON_COLS[small ? 'small' : size][act ? 'own' : 'none'];
  return (
    <div className="pubstats-page">
      <StatsList
        label={title}
        cols={act ? `${cols} ${forAct}px` : cols}
        className={isShort ? 'pubstats-addons is-short' : 'pubstats-addons'}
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
            {act && <Head />}
          </>
        }
        count={all.length}
        keyOf={(index) => `${all[index]?.id}`}
        row={(index) => {
          const row = all[index];
          if (!row) return null;
          const name = nameOf(row.id);
          const rod = <Rod on={Math.max(0.5, row.on)} used={Math.max(0.5, row.used)} most={most} />;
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
                  {tight && rod}
                </span>
              </Cell>
              {!tight && <Cell>{rod}</Cell>}
              <Cell className="pubstats-end pubstats-big">
                <Word>{people(row.used)}</Word>
              </Cell>
              <Cell className="pubstats-end">
                <Word>{people(row.on)}</Word>
              </Cell>
              {act && <Cell className="pubstats-end">{act(row.id, name)}</Cell>}
            </>
          );
        }}
      />
    </div>
  );
}

export function ExtensionsPage({
  view: { figures, isOwn },
  api,
  onInstall,
}: {
  view: StatsView;
  api: StatsApi | undefined;
  /** Opens the settings that install the extension asked for. */
  onInstall(): void;
}) {
  const { stateOf, adding, add } = useStatsExtensions(api, onInstall);
  const act = (id: string, name: string) => (
    <Act
      used={stateOf(id)?.on}
      label={t('Add')}
      name={name}
      busy={adding === id}
      disabled={Boolean(adding)}
      onPress={() => void add(id)}
    />
  );
  return <AddonsPage kind="extensions" figures={figures} act={isOwn ? act : undefined} />;
}

export function ConnectorsPage({ view: { figures, isOwn }, onLeave }: { view: StatsView; onLeave(): void }) {
  const status = useConnectorServers();
  const act = (id: string) => <ConnectorAct id={id} status={status} onLeave={onLeave} />;
  return (
    <>
      <AddonsPage kind="connectors" figures={figures} act={isOwn ? act : undefined} />
      <ConnectorLoginDialogs />
    </>
  );
}
