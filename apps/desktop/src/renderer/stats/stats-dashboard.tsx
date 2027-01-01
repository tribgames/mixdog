import {
  type CSSProperties,
  Fragment,
  type HTMLAttributes,
  type PointerEvent,
  type ReactNode,
  useContext,
  useRef,
  useState,
} from 'react';

import { t } from '../i18n';
import { ProviderIcon } from '../provider-display';
import { byFinger } from '../touch-gestures';
import { connectorName, extensionName } from './stats-addon-names';
import { cut } from './stats-charts';
import { dated, useDayPointing, waysOf } from './stats-curves';
import {
  type AddonKind,
  type CurveDay,
  figureOn,
  makerMark,
  partedNames,
  planLines,
  plansOf,
  risingOf,
  shareCurves,
  sharesOf,
  type SpeedFact,
  speedsOf,
  type StatsFigures,
  statsModelName,
  subscriptionOf,
  valuesOf,
} from './stats-figures';
import { people, points, sharePercent, times } from './stats-format';
import { AddonMark, speedFacts, type StatsView } from './stats-pages';
import {
  Big,
  hinted,
  inked,
  LoadingContext,
  ModelMark,
  modelEffort,
  told,
  useRoomOf,
  useStatsLayout,
  Word,
} from './stats-parts';
import { worthRow } from './stats-value';

type Target = 'picks' | 'share' | 'plans' | 'value' | 'extensions' | 'connectors';

/** A field of the dashboard: pressed anywhere it opens its page, for the keys through its head. Without figures it keeps
 *  its place, and has no page yet. */
function Tile({
  name,
  title,
  tip,
  known = true,
  missing,
  onPress,
  children,
  ...keys
}: {
  name: string;
  title: string;
  /** What its figure means. */
  tip: string;
  known?: boolean;
  missing?: ReactNode;
  onPress(): void;
  children: ReactNode;
} & Pick<HTMLAttributes<HTMLElement>, 'onKeyDown' | 'onBlur'>) {
  const loading = useContext(LoadingContext);
  return (
    // biome-ignore lint/a11y/useKeyWithClickEvents: the button in its head answers to the keys
    // biome-ignore lint/a11y/noStaticElementInteractions: the button in its head is what it is
    <section
      className={`pubstats-tilefield is-${name}`}
      data-empty={known ? undefined : ''}
      data-loading={loading ? '' : undefined}
      onClick={known ? onPress : undefined}
      {...keys}
    >
      <h3>
        {known ? (
          <button type="button" className="pubstats-to" {...hinted(tip)}>
            {title}
          </button>
        ) : (
          <span {...told(tip)}>{title}</span>
        )}
      </h3>
      {known
        ? children
        : (missing ?? (
            <p className="pubstats-wait">
              <Word>{t('Collecting data')}</Word>
            </p>
          ))}
    </section>
  );
}

/** The agents whose model matters most. */
const LEADING = new Set(['lead', 'worker', 'reviewer']);

/** The first of the recommended models of the three leading agents, once these have the names the app gives them. */
function PicksTile({ view: { figures, agents, routes, isOwn }, onPress }: { view: StatsView; onPress(): void }) {
  const loading = useContext(LoadingContext);
  const best = agents.flatMap((agent) => {
    const [row] = LEADING.has(agent.id) ? sharesOf(figures, undefined, agent.id) : [];
    return row ? [{ agent, row }] : [];
  });
  return (
    <LoadingContext.Provider value={loading || (isOwn && !routes.agents.length)}>
      <Tile
        name="picks"
        title={t('Statistics: Recommended')}
        tip={t("By share of each agent's requests")}
        known={best.length > 0}
        onPress={onPress}
      >
        <ol>
          {best.map(({ agent, row }, index) => (
            // biome-ignore lint/suspicious/noArrayIndexKey: each has its place
            <li key={index}>
              <ModelMark maker={row.maker} model={row.model} size={44} />
              <span>
                <small>
                  <span>
                    <Word>{agent.name}</Word>
                  </span>
                  {row.effort && (
                    <span>
                      <Word>{modelEffort(row.effort)}</Word>
                    </span>
                  )}
                </small>
                <b>
                  <Word>{statsModelName(row.model)}</Word>
                </b>
              </span>
            </li>
          ))}
        </ol>
      </Tile>
    </LoadingContext.Provider>
  );
}

/** One figure and whose it is. */
function FactTile({
  label,
  tip,
  figure,
  none,
  model,
  effort,
  onPress,
}: {
  label: string;
  tip: string;
  figure?: string;
  /** Why there is none, where it is known that there is none. */
  none?: string;
  model?: string;
  effort?: string;
  onPress(): void;
}) {
  return (
    <Tile
      name="fact"
      title={label}
      tip={tip}
      known={figure !== undefined}
      missing={
        <p>
          <Word>{none ?? t('Collecting data')}</Word>
        </p>
      }
      onPress={onPress}
    >
      <Big key={figure}>{figure ?? ''}</Big>
      {model && (
        <b key={`${model} ${effort}`}>
          <Word>{statsModelName(model)}</Word>{' '}
          {effort && (
            <small>
              <Word>{modelEffort(effort)}</Word>
            </small>
          )}
        </b>
      )}
    </Tile>
  );
}

/** The colours of the models by their places: far apart, most of all where the curves run close to each other. */
const SHARE_INKS = [2, 1, 3, 5, 4].map((line) => `var(--stats-line-${line})`);
interface ShareLine {
  model: string;
  maker: string;
  share: number;
  days: readonly CurveDay[];
  ink: string;
}

/** A model that was not used on a day has nothing of it. */
const shareOn = (line: ShareLine, ago: number) => figureOn(line.days, ago) ?? 0;

/** The maker's logo in the model's colour, or the model's letter. */
function ShareMark({ line: { maker, model, ink } }: { line: ShareLine }) {
  const icon = makerMark(maker);
  return icon ? (
    <ProviderIcon provider={icon} width={16} height={16} />
  ) : (
    <ModelMark maker={maker} model={model} size={16} ink={ink} />
  );
}

/** From a name beside the curves to the next. */
const NAME_LINE = 20;
/** Each name level with the end of its curve; where these lie close, a line apart and within `high`. */
function namesPlaced(ends: readonly number[], high: number): number[] {
  const names = ends.map((top, index) => ({ top, index })).sort((a, b) => a.top - b.top);
  let edge = NAME_LINE / 2 - 1;
  for (const name of names) {
    name.top = Math.max(name.top, edge);
    edge = name.top + NAME_LINE;
  }
  edge = high - NAME_LINE / 2 + 1;
  for (const name of names.toReversed()) {
    name.top = Math.min(name.top, edge);
    edge = name.top - NAME_LINE;
  }
  return names.sort((a, b) => a.index - b.index).map(({ top }) => top);
}

/** The shares over the days, and where each curve ends its model with the last one, or with that of the day pointed at. */
function ShareCurves({
  lines,
  days,
  day,
  onDay,
}: {
  lines: readonly ShareLine[];
  days: readonly number[];
  day: number | null;
  onDay(day: number | null): void;
}) {
  const plot = useRef<HTMLDivElement>(null);
  const { width, height } = useRoomOf(plot);
  const pointing = useDayPointing(() => onDay(null));
  const [first = 0, last = 0] = [days[0], days.at(-1)];
  const most = Math.max(...lines.flatMap((line) => line.days.map(({ value }) => value))) || 1;
  const foot = height - 5;
  const x = (ago: number) => cut(1 + ((first - ago) / (first - last)) * (width - 1));
  // By the square root: else the many small shares are one line on the ground.
  const y = (value: number) => cut(foot - Math.sqrt(value / most) * (foot - 6));
  const places = namesPlaced(
    lines.map((line) => y(shareOn(line, last))),
    height
  );
  const names = partedNames(lines.map(({ model }) => model));
  const point = (event: PointerEvent<HTMLElement>) => {
    const spot = event.clientX - event.currentTarget.getBoundingClientRect().left;
    const ago = first - ((spot - 1) / (width - 1)) * (first - last);
    onDay([...days].sort((a, b) => Math.abs(a - ago) - Math.abs(b - ago))[0] ?? null);
  };
  // The largest lies over the others.
  const drawn = lines.toReversed();
  return (
    <div
      className="pubstats-courses"
      {...pointing(point)}
      onPointerLeave={(event) => {
        if (!byFinger(event)) onDay(null);
      }}
    >
      <div ref={plot}>
        {width > 0 && (
          <svg width={width} height={height} aria-hidden="true">
            <path className="is-ground" d={`M0 ${foot + 0.5}H${width}`} />
            {drawn.map((line) => {
              const { known, over, alone } = waysOf(line.days, ({ ago, value }) => [x(ago), y(value)]);
              return (
                <g key={line.model} style={inked(line.ink)}>
                  <path d={known} />
                  {over && <path strokeDasharray="1 6" d={over} />}
                  {alone.map(({ ago, value }) => (
                    <circle key={ago} className="is-day" cx={x(ago)} cy={y(value)} r="3" />
                  ))}
                  <circle className="is-end" cx={x(last)} cy={y(shareOn(line, last))} r="4" />
                </g>
              );
            })}
            {day !== null && (
              <>
                <path className="is-at" d={`M${x(day)} 0V${foot}`} />
                {drawn.map((line) => (
                  <circle
                    key={line.model}
                    className="is-day"
                    style={inked(line.ink)}
                    cx={x(day)}
                    cy={y(shareOn(line, day))}
                    r="4.5"
                  />
                ))}
              </>
            )}
          </svg>
        )}
      </div>
      <ol>
        {lines.map((line, index) => {
          const { family, own } = names[index] ?? { family: '', own: line.model };
          return (
            // biome-ignore lint/suspicious/noArrayIndexKey: a row is its place in the ranking
            <li key={index} style={{ ...inked(line.ink), top: places[index] }}>
              <ShareMark line={line} />
              <span>
                {family && <span className="sr-only">{family}</span>}
                <Word>{own}</Word>
              </span>
              <b data-word={sharePercent(88.8)}>
                <Word>{sharePercent(shareOn(line, day ?? last))}</Word>
              </b>
            </li>
          );
        })}
      </ol>
    </div>
  );
}

/** The shares of a single day make no curves: each has a bar. Where no day has any, they are those of all days. */
function ShareBars({ lines }: { lines: readonly ShareLine[] }) {
  const shares = lines.map(({ days, share }) => days[0]?.value ?? share);
  const most = Math.max(...shares) || 1;
  return (
    <ol>
      {lines.map((line, index) => {
        const share = shares[index] ?? 0;
        return (
          // biome-ignore lint/suspicious/noArrayIndexKey: a row is its place in the ranking
          <li key={index} style={inked(line.ink, { '--h': (share / most).toFixed(4) })}>
            <span>
              <ShareMark line={line} />
            </span>
            <span>
              <Word>{statsModelName(line.model)}</Word>
            </span>
            <i className="pubstats-whole" />
            <b>
              <Word>{sharePercent(share)}</Word>
            </b>
          </li>
        );
      })}
    </ol>
  );
}

/** The models most used, with the day their shares are of: the last one, or the one pointed at. */
function ShareTile({ figures, onPress }: { figures: StatsFigures; onPress(): void }) {
  const [pointed, setDay] = useState<number | null>(null);
  const all = shareCurves(figures);
  const lines = SHARE_INKS.flatMap((ink, index) => {
    const row = all[index];
    return row ? [{ ...row, ink }] : [];
  });
  const days = (lines[0]?.days ?? []).map(({ ago }) => ago);
  const isDrawn = days.length > 1;
  // Newer figures may not have it.
  const day = pointed !== null && days.includes(pointed) ? pointed : null;
  const shown = day ?? days.at(-1);
  return (
    <Tile
      name="share"
      title={t('Model share')}
      tip={t('Of all requests')}
      known={lines.length > 0}
      onPress={onPress}
      onKeyDown={(event) => {
        if (!isDrawn || (event.key !== 'ArrowLeft' && event.key !== 'ArrowRight')) return;
        event.preventDefault();
        const at = day === null ? days.length : days.indexOf(day);
        setDay(days[at + (event.key === 'ArrowLeft' ? -1 : 1)] ?? day);
      }}
      onBlur={() => setDay(null)}
    >
      {shown !== undefined && (
        <p className="pubstats-share-day">
          <Word>{dated(figures, shown)}</Word>
        </p>
      )}
      {isDrawn ? <ShareCurves lines={lines} days={days} day={day} onDay={setDay} /> : <ShareBars lines={lines} />}
      <p className="sr-only" role="status">
        {day !== null &&
          `${dated(figures, day)}: ${lines
            .map((line) => `${statsModelName(line.model)} ${sharePercent(shareOn(line, day))}`)
            .join(', ')}`}
      </p>
    </Tile>
  );
}

const RING = 128;
const RING_THICK = 14;
/** What a tile has room for: with more, the largest five and the rest as one. */
const MOST_PARTS = 6;

/** All subscriptions as a ring; its middle says the largest part, or the one pointed at. */
function PlansTile({ figures, onPress }: { figures: StatsFigures; onPress(): void }) {
  const [part, setPart] = useState<string | null>(null);
  const all = plansOf(figures).map(({ provider, share }) => ({ id: provider, share, ...subscriptionOf(provider) }));
  const rest = all.length > MOST_PARTS ? all.splice(MOST_PARTS - 1) : [];
  if (rest.length) {
    const share = cut(rest.reduce((sum, one) => sum + one.share, 0));
    all.push({ id: 'other', name: t('Other'), icon: '', ink: 'var(--stats-grey)', share });
  }
  const radius = (RING - RING_THICK) / 2;
  const round = 2 * Math.PI * radius;
  const gap = all.length > 1 ? 2 : 0;
  const shown = all.find(({ id }) => id === part) ?? all[0];
  let from = 0;
  const arcs = all.map((one) => {
    const start = from;
    const long = (one.share / 100) * round;
    from += long;
    return { ...one, start, long };
  });
  const over = (id: string) => ({
    'data-on': part === id ? '' : undefined,
    onPointerEnter: (event: PointerEvent) => !byFinger(event) && setPart(id),
    onPointerLeave: () => setPart(null),
  });
  return (
    <Tile
      name="plans"
      title={t('Plan share')}
      tip={t('Of all connected subscriptions')}
      known={all.length > 0}
      onPress={onPress}
    >
      <div data-one={part === null ? undefined : ''}>
        <div>
          <svg className="pubstats-ring" width={RING} height={RING} aria-hidden="true">
            {arcs.map(({ id, ink, start, long }) => (
              <circle
                key={id}
                {...over(id)}
                style={inked(ink)}
                r={radius}
                cx={RING / 2}
                cy={RING / 2}
                strokeWidth={RING_THICK}
                strokeDasharray={gap ? `${cut(Math.max(0, long - gap))} ${cut(round - long + gap)}` : undefined}
                strokeDashoffset={gap ? cut(-start - gap / 2) : undefined}
              />
            ))}
          </svg>
          {shown && (
            <p>
              <Big>{sharePercent(shown.share)}</Big>
              <small>
                <Word>{shown.name}</Word>
              </small>
            </p>
          )}
        </div>
        <ol>
          {arcs.map(({ id, name, ink, share }, index) => (
            // biome-ignore lint/suspicious/noArrayIndexKey: a row is its place in the ranking
            <li key={index} {...over(id)} style={inked(ink)}>
              <i className="pubstats-whole" />
              <span>
                <Word>{name}</Word>
              </span>
              <b>
                <Word>{sharePercent(share)}</Word>
              </b>
            </li>
          ))}
        </ol>
      </div>
    </Tile>
  );
}

/** With fewer than these the columns stand as if all were there. */
const LEAST_COLUMNS = 4;

/** The best plan of each provider as a slim column; pointing says what its full limit is worth. */
function ValueTile({ figures, onPress }: { figures: StatsFigures; onPress(): void }) {
  const [pointed, setPointed] = useState<string | null>(null);
  const all = valuesOf(figures)
    .slice(0, MOST_PARTS)
    .flatMap(({ provider, plans: [best] }) => (best ? [{ provider, best, row: worthRow(best, best.factor) }] : []));
  const most = all[0]?.best.factor || 1;
  const shown = all.find(({ provider }) => provider === pointed);
  const spelled = (says: (typeof all)[number]['row']['says']) =>
    says
      .slice(1)
      .map((said) =>
        typeof said === 'string' ? said : [said.before, said.figure, said.after].filter(Boolean).join(' ')
      )
      .join(' ');
  return (
    <Tile
      name="value"
      title={t('Plan value')}
      tip={t('Full limit at API prices and standard speed, against the plan price')}
      known={all.length > 0}
      onPress={onPress}
    >
      <ol data-one={shown ? '' : undefined} style={{ '--n': Math.max(LEAST_COLUMNS, all.length) } as CSSProperties}>
        {all.map(({ provider, best, row }, index) => (
          <li
            // biome-ignore lint/suspicious/noArrayIndexKey: a column is its place in the ranking
            key={index}
            data-on={provider === pointed ? '' : undefined}
            style={inked(subscriptionOf(provider).ink, { '--h': (best.factor / most).toFixed(4) })}
            onPointerEnter={(event) => !byFinger(event) && setPointed(provider)}
            onPointerLeave={() => setPointed(null)}
          >
            {/* A column of another height is another one, and the figure over it. */}
            <Fragment key={`${best.factor} ${most}`}>
              <b>
                <Word>{times(best.factor)}</Word>
              </b>
              <i className="pubstats-whole" />
            </Fragment>
            <span>
              {planLines(provider, best.tier).map((line) => (
                <span key={line}>
                  <Word>{line}</Word>
                </span>
              ))}
            </span>
            <span className="sr-only">{spelled(row.says)}</span>
          </li>
        ))}
      </ol>
      {shown && (
        <p>
          <b>{times(shown.best.factor)}</b> {spelled(shown.row.says)}
        </p>
      )}
    </Tile>
  );
}

function AddonsTile({
  kind,
  figures,
  title,
  onPress,
}: {
  kind: AddonKind;
  figures: StatsFigures;
  title: string;
  onPress(): void;
}) {
  const { slim } = useStatsLayout();
  const nameOf = kind === 'extensions' ? extensionName : connectorName;
  const all = figures[kind].slice(0, 3);
  return (
    <Tile name="addons" title={title} tip={t('People who used it')} known={all.length > 0} onPress={onPress}>
      <ol>
        {all.map(({ id, used }, index) => (
          // biome-ignore lint/suspicious/noArrayIndexKey: a row is its place in the ranking
          <li key={index}>
            <AddonMark key={id} kind={kind} id={id} size={slim ? 24 : 28} />
            <span>
              <b>
                <Word>{nameOf(id)}</Word>
              </b>
              <small>
                <Word>{people(used)}</Word>
              </small>
            </span>
          </li>
        ))}
      </ol>
    </Tile>
  );
}

export function DashboardPage({
  view,
  onPage,
  onDiscipline,
}: {
  view: StatsView;
  onPage(page: Target): void;
  /** Opens the performance of the models, sorted by `key`. */
  onDiscipline(key: SpeedFact): void;
}) {
  const { figures } = view;
  const facts = speedFacts();
  /** The best by `key` of those with a figure for code kept: one that ran a few tiny tasks alone would lead in time and limit. */
  const first = (key: SpeedFact, label: string) => {
    const row = speedsOf(figures, 'all', { key, turned: false }).find(({ kept }) => kept !== undefined);
    const value = row?.[key];
    return (
      <FactTile
        label={label}
        tip={facts[key].tip}
        figure={value === undefined ? undefined : facts[key].say(value)}
        model={row?.model}
        effort={row?.effort}
        onPress={() => onDiscipline(key)}
      />
    );
  };
  const rising = risingOf(figures);
  return (
    <div className="pubstats-page is-full">
      <div className="pubstats-board">
        <PicksTile view={view} onPress={() => onPage('picks')} />
        <div className="pubstats-strip is-facts">
          {first('kept', t('Best kept code'))}
          {first('taskLimit', t('Lowest limit per task'))}
          {first('taskMs', t('Fastest'))}
          <FactTile
            label={t('Statistics: Rising')}
            tip={t('Last day against the first')}
            figure={rising ? points(rising.rise) : undefined}
            none={rising === null ? t('No change') : undefined}
            model={rising?.model}
            onPress={() => onPage('share')}
          />
        </div>
        <ShareTile figures={figures} onPress={() => onPage('share')} />
        <div className="pubstats-strip">
          <AddonsTile
            kind="extensions"
            figures={figures}
            title={t('Extensions')}
            onPress={() => onPage('extensions')}
          />
          <AddonsTile
            kind="connectors"
            figures={figures}
            title={t('Connectors')}
            onPress={() => onPage('connectors')}
          />
        </div>
        <PlansTile figures={figures} onPress={() => onPage('plans')} />
        <ValueTile figures={figures} onPress={() => onPage('value')} />
      </div>
    </div>
  );
}
