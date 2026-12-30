// Several models over the days: a card for each, with a line for each of its efforts over the days it was used. All stand on one
// scale, so the same height is the same figure.
import { type CSSProperties, Fragment, type PointerEvent, useId, useState } from 'react';

import { t } from '../i18n';
import { byFinger } from '../touch-gestures';
import { cut } from './stats-charts';
import { curved, dated, runsOf, useDayPointing } from './stats-curves';
import { type CurveDay, type EffortLine, EFFORTS, figureOn, type StatsFigures } from './stats-figures';
import { spanName } from './stats-format';
import { inked, ModelMark, modelEffort, penned, useStatsLayout, Word } from './stats-parts';

export const MOST_MODELS = 10;

interface TrendModel {
  id: string;
  name: string;
  maker: string;
  /** The best first, one at the least. */
  lines: readonly EffortLine[];
  /** The effort that is in front to begin with, if not the best. */
  front?: string;
}

/** A model that is told of single days alone has its figure, and no chart. */
export const isDrawn = ({ lines }: Pick<TrendModel, 'lines'>) => lines.some(({ days }) => days.length);

/** An effort has the same colour on every card (stats.css); those most used side by side have the ones farthest apart. */
const EFFORT_INKS = ['high', 'medium', 'xhigh', 'max', 'low', 'ultra', 'persistent', 'none', 'minimal'];
function inkOf({ effort = '' }: EffortLine): string {
  const at = EFFORT_INKS.indexOf(effort);
  return at < 0 ? 'var(--mx-text)' : `var(--stats-line-${at + 1})`;
}

/** What the height of the charts stands for: `least` at the least, so that chance is no leap, and nothing over `most`. */
export interface TrendScale {
  least: number;
  most?: number;
  /** A figure whose words are among the widest. */
  broad: number;
  /** Models have it at many efforts, which have their room on every card whether one has them or not. */
  isMany?: boolean;
}

/** From a little under the lowest figure to a little over the highest: lines that lie close come apart. */
function spreadOf(values: readonly number[], { least, most = Number.POSITIVE_INFINITY }: TrendScale) {
  const [low, high] = [Math.min(...values), Math.max(...values)];
  const room = Math.max(high - low, least) * 1.12;
  const from = Math.max(0, Math.min((low + high - room) / 2, most - room));
  return { from, to: Math.min(most, from + room) };
}

/** What a card has around its chart and its names (stats.css). */
const AROUND = 80;
/** So many lines of cards fill the page, however many there are. */
const LINES = 2;
const GAP = 12;
const NO_FIGURE = '—';

interface Look {
  figures: StatsFigures;
  /** Of a chart. */
  wide: number;
  high: number;
  from: number;
  to: number;
  names: Names;
  /** The room of a line's figure on any of its days, and of a wide one: the names beside it stand still. */
  widest(line: EffortLine): number;
  say(value: number): string;
  change(now: number, was: number): string;
}

const effortName = ({ effort }: EffortLine) => (effort ? modelEffort(effort) : '');
/** From the lowest up: with other figures each keeps its place. */
const othersThan = (front: EffortLine, lines: readonly EffortLine[]) => {
  const placeOf = ({ effort = '' }: EffortLine) => EFFORTS.indexOf(effort);
  return lines.filter((line) => line !== front).sort((a, b) => placeOf(a) - placeOf(b));
};

/** The figure in front and the names of the others with theirs, which have the same room on every card, whichever is in
 *  front: a card with other efforts moves nothing. */
interface Names {
  /** They stand under the figure: beside it two lines are not enough. */
  stacked: boolean;
  high: number;
}
const NAMES_GAP = 12;
function namesOf(
  models: ReadonlyArray<Pick<TrendModel, 'lines'>>,
  wide: number,
  phone: boolean,
  widest: Look['widest']
): Names {
  const nameWide = (line: EffortLine) => penned(effortName(line), 400);
  const linesIn = (room: number, names: readonly number[]) => {
    let [count, at] = [1, 0];
    for (const name of names) {
      if (at && at + name > room) [count, at] = [count + 1, 0];
      at += name + NAMES_GAP;
    }
    return count;
  };
  let [beside, under] = [2, 2];
  for (const { lines } of models)
    for (const front of lines) {
      const names = othersThan(front, lines).map((line) => 18 + nameWide(line) + widest(line));
      if (!names.length) continue;
      const room = wide - frontWide(front, widest) - 16;
      beside = Math.max(
        beside,
        ...names.map((name) => (name > room ? Number.POSITIVE_INFINITY : 0)),
        linesIn(room, names)
      );
      under = Math.max(under, linesIn(wide, names));
    }
  const stacked = beside > 2;
  const [line, over] = phone ? [36, -4] : [24, 3];
  return { stacked, high: stacked ? 28 + over + under * line : over + beside * line };
}
const MANY = EFFORTS.slice(EFFORTS.indexOf('low'));
/** Twice as large as the others, with its effort. */
const frontWide = (front: EffortLine, widest: Look['widest']) =>
  widest(front) * 2 + 19 + penned(effortName(front), 400);

function TrendCard({ model, look }: { model: TrendModel; look: Look }) {
  const { id, name, maker, lines } = model;
  const { figures, wide, high, from, to, names, widest, say, change } = look;
  const under = useId();
  /** The day one points at, of the line in front. */
  const [day, setDay] = useState<CurveDay | null>(null);
  const pointing = useDayPointing(() => setDay(null));
  const [picked, setPicked] = useState(model.front);
  const front = lines.find(({ effort }) => effort === picked) ?? lines[0];
  if (!front) return null;
  const [was] = front.days;
  const drawn = isDrawn(model);
  const others = othersThan(front, lines);
  const first = Math.max(1, ...lines.map(({ days }) => days[0]?.ago ?? 0));
  const x = (ago: number) => cut(1 + (1 - ago / first) * (wide - 6));
  const y = (value: number) => cut(high - 5 - ((value - from) / (to - from)) * (high - 11));
  const way = (run: readonly CurveDay[]) => curved(run.map(({ ago, value }) => [x(ago), y(value)] as const));
  const shown = day?.value ?? front.value;
  const point = (event: PointerEvent<HTMLElement>) => {
    const at = event.clientX - event.currentTarget.getBoundingClientRect().left;
    const ago = first * (1 - (at - 1) / (wide - 6));
    setDay([...front.days].sort((a, b) => Math.abs(a.ago - ago) - Math.abs(b.ago - ago))[0] ?? null);
  };
  const effort = effortName(front);
  // A day is told against the first one, the figure of all days against none of them.
  const moved = day && was && say(day.value) !== say(was.value) ? change(day.value, was.value) : '';
  return (
    // biome-ignore lint/a11y/useSemanticElements: a drawing with its days under the arrow keys
    <section
      className="pubstats-frame"
      data-bare={drawn ? undefined : ''}
      style={inked(inkOf(front))}
      tabIndex={drawn ? 0 : -1}
      role="group"
      aria-label={`${[name, effort, say(shown)].filter(Boolean).join(' ')}, ${day ? dated(figures, day.ago) : spanName(figures)}`}
      onPointerLeave={(event) => {
        if (!byFinger(event)) setDay(null);
      }}
      onBlur={(event) => {
        if (!event.currentTarget.contains(event.relatedTarget)) setDay(null);
      }}
      onKeyDown={(event) => {
        if (event.key !== 'ArrowLeft' && event.key !== 'ArrowRight') return;
        event.preventDefault();
        const at = day ? front.days.indexOf(day) : front.days.length;
        setDay(front.days[at + (event.key === 'ArrowLeft' ? -1 : 1)] ?? day);
      }}
    >
      <h3>
        <ModelMark maker={maker} model={id} size={20} />
        <span>
          <Word>{name}</Word>
        </span>
        <small>
          <Word>{t('Statistics: No. {{rank}}', { rank: front.rank })}</Word>
        </small>
      </h3>
      <div className="pubstats-told" style={drawn ? { height: names.high } : undefined}>
        <p style={others.length && !names.stacked ? { minWidth: frontWide(front, widest) } : undefined}>
          <strong>
            <Word>{say(shown)}</Word>
          </strong>
          {effort && (
            <small>
              {drawn && <i className="pubstats-swatch" />}
              <Word>{effort}</Word>
            </small>
          )}
        </p>
        {others.length > 0 && (
          <ul>
            {others.map((line) => {
              const value = day ? figureOn(line.days, day.ago) : line.value;
              return (
                <li key={line.effort ?? ''} style={inked(inkOf(line))}>
                  <button
                    type="button"
                    onClick={({ currentTarget }) => {
                      // The name goes to the front, and the focus with it.
                      currentTarget.closest('section')?.focus({ preventScroll: true });
                      setPicked(line.effort);
                      setDay(null);
                    }}
                  >
                    {drawn && <i className="pubstats-swatch" />}
                    <Word>{effortName(line)}</Word>
                    <b style={{ minWidth: widest(line) }}>
                      <Word>{value === undefined ? NO_FIGURE : say(value)}</Word>
                    </b>
                  </button>
                </li>
              );
            })}
          </ul>
        )}
      </div>
      {drawn && (
        <div className="pubstats-trend-chart" style={{ height: high }} {...pointing(point)}>
          <svg width={wide} height={high} aria-hidden="true">
            <defs>
              <linearGradient id={under} x1="0" y1="0" x2="0" y2="1">
                <stop offset="0" stopColor="var(--ink)" stopOpacity=".18" />
                <stop offset="1" stopColor="var(--ink)" stopOpacity="0" />
              </linearGradient>
            </defs>
            {runsOf(front.days).map((run) => {
              const [begin, close] = [run[0], run.at(-1)];
              return (
                begin &&
                close &&
                begin !== close && (
                  <path key={begin.ago} fill={`url(#${under})`} d={`${way(run)}V${high}H${x(begin.ago)}Z`} />
                )
              );
            })}
            {day && <path className="pubstats-at" d={`M${x(day.ago)} 0V${high}`} />}
            {/* The one in front over the others. */}
            {[...others, front].map((line) => {
              const runs = runsOf(line.days);
              const over = runs.slice(1).map((run, at) => way([...(runs[at]?.slice(-1) ?? []), ...run.slice(0, 1)]));
              const here = day ? line.days.find(({ ago }) => ago === day.ago) : line.days.at(-1);
              return (
                <g key={line.effort ?? ''} data-front={line === front ? '' : undefined} style={inked(inkOf(line))}>
                  <path className="pubstats-line" d={runs.map(way).join('')} />
                  {/* Over days without a figure. */}
                  {over.length > 0 && <path className="pubstats-line" strokeDasharray="1 6" d={over.join('')} />}
                  {runs.flatMap(([only, next]) =>
                    only && !next ? [<circle key={only.ago} cx={x(only.ago)} cy={y(only.value)} r="3" />] : []
                  )}
                  {here && <circle cx={x(here.ago)} cy={y(here.value)} r={line === front ? 4.5 : 3.5} />}
                </g>
              );
            })}
          </svg>
        </div>
      )}
      <p className="pubstats-trend-days">
        {day ? (
          <span style={{ '--x': `${x(day.ago)}px` } as CSSProperties}>
            {dated(figures, day.ago)} {moved}
          </span>
        ) : (
          (drawn ? [dated(figures, first), dated(figures, 0)] : [spanName(figures)]).map((words) => (
            <span key={words}>
              <Word>{words}</Word>
            </span>
          ))
        )}
      </p>
    </section>
  );
}

export function TrendCards({
  label,
  figures,
  models,
  scale,
  say,
  change,
}: {
  label: string;
  /** No more than `MOST_MODELS`. */
  models: readonly TrendModel[];
  scale: TrendScale;
} & Pick<Look, 'figures' | 'say' | 'change'>) {
  const { width: room, height, phone } = useStatsLayout();
  const across = phone ? 1 : 2;
  const wide = Math.floor((room - GAP * (across - 1)) / across) - (phone ? 24 : 32);
  const widest = ({ value, days }: EffortLine) =>
    Math.max(
      ...[...new Set([scale.broad, value, ...days.map((one) => one.value)].map(say))].map((text) => penned(text, 600))
    );
  const all = { lines: MANY.map((effort) => ({ effort, value: scale.broad, rank: 1, days: [] })) };
  const names = namesOf(scale.isMany ? [...models, all] : models, wide, phone, widest);
  const free = Math.floor((height - 32 - GAP * (LINES - 1)) / LINES) - AROUND - names.high;
  const high = phone ? 128 : Math.max(128, Math.min(free, 220));
  const values = models.flatMap(({ lines }) => lines.flatMap(({ days }) => days.map(({ value }) => value)));
  const span = spreadOf(values.length ? values : [0], scale);
  const look: Look = { figures, wide, high, say, change, names, widest, ...span };
  return (
    // biome-ignore lint/a11y/useSemanticElements: the cards of one figure
    <div
      className="pubstats-cards"
      role="group"
      aria-label={label}
      data-stacked={names.stacked ? '' : undefined}
      style={{ '--n': across } as CSSProperties}
    >
      {models.map((model, index) => (
        // biome-ignore lint/suspicious/noArrayIndexKey: a card is its place in the ranking
        <Fragment key={index}>
          <TrendCard key={`${label} ${model.id}`} model={model} look={look} />
        </Fragment>
      ))}
    </div>
  );
}
