// Several models over the days: a card for each, with a line for each of its efforts over the days it was used. All stand on one
// scale, so the same height is the same figure.
import { type CSSProperties, type PointerEvent, useId, useState } from 'react';

import { t } from '../i18n';
import { cut } from './stats-charts';
import { curved, dated, penned, runsOf } from './stats-curves';
import { type CurveDay, type EffortLine, figureOn, type StatsFigures } from './stats-figures';
import { inked, ModelMark, modelEffort, useStatsLayout, Word } from './stats-parts';

/** As many models as there are colours for (stats.css). */
export const MOST_MODELS = 10;

interface TrendModel {
  id: string;
  name: string;
  maker: string;
  ink: string;
  /** Its place among all models on the last day; none without a figure of that day, or where it stands alone. */
  rank?: number;
  /** The best first, one at the least. */
  lines: readonly EffortLine[];
}

/** What the height of the charts stands for: `least` at the least, so that chance is no leap, and nothing over `most`. */
export interface TrendScale {
  least: number;
  most?: number;
}

/** From a little under the lowest figure to a little over the highest: lines that lie close come apart. */
function spreadOf(values: readonly number[], { least, most = Number.POSITIVE_INFINITY }: TrendScale) {
  const [low, high] = [Math.min(...values), Math.max(...values)];
  const room = Math.max(high - low, least) * 1.12;
  const from = Math.max(0, Math.min((low + high - room) / 2, most - room));
  return { from, to: Math.min(most, from + room) };
}

/** What a card has around its chart (stats.css). */
const AROUND = 118;
const GAP = 12;
/** From a line's end to its name, and what is around the name (stats.css). */
const LEADER = 16;
const NAME_EDGE = 6;
/** How much of its ink each line after the first has: the farther behind, the less. */
const TONES = [100, 62, 44, 32];
const NO_FIGURE = '—';

interface Look {
  figures: StatsFigures;
  /** Of a chart with the names at the lines' ends. */
  wide: number;
  high: number;
  /** Of these names. */
  names: number;
  /** From one name to the next. */
  step: number;
  from: number;
  to: number;
  say(value: number): string;
  change(now: number, was: number): string;
}

const lastOf = ({ days }: EffortLine) => days.at(-1);
const effortName = ({ effort }: EffortLine) => (effort ? modelEffort(effort) : t('All'));

/** Where the names stand: beside the lines' ends as far as they leave each other room. `ys`: the ends, from the top. */
function placed(ys: readonly number[], high: number, wanted: number): number[] {
  const edge = 8;
  const step = Math.min(wanted, (high - 2 * edge) / Math.max(1, ys.length - 1));
  const down: number[] = [];
  for (const y of ys) down.push(Math.max(y, (down.at(-1) ?? edge - step) + step));
  return down.map((y, at) => cut(Math.min(y, high - edge - (ys.length - 1 - at) * step)));
}

function TrendCard({ model, look }: { model: TrendModel; look: Look }) {
  const { id, name, maker, ink, rank, lines } = model;
  const { figures, wide, high, names, step, from, to, say, change } = look;
  const under = useId();
  /** The day one points at, of the line in front. */
  const [day, setDay] = useState<CurveDay | null>(null);
  const [picked, setPicked] = useState<string>();
  const front = lines.find(({ effort }) => effort !== undefined && effort === picked) ?? lines[0];
  const [was, last] = [front?.days[0], front && lastOf(front)];
  if (!front || !was || !last) return null;
  const many = lines.length > 1;
  const chart = many ? wide - names - LEADER : wide;
  const [first, end] = [
    Math.max(...lines.map(({ days }) => days[0]?.ago ?? 0)),
    Math.min(...lines.map((line) => lastOf(line)?.ago ?? 0)),
  ];
  const span = Math.max(1, first - end);
  const x = (ago: number) => cut(1 + (1 - (ago - end) / span) * (chart - 6));
  const y = (value: number) => cut(high - 5 - ((value - from) / (to - from)) * (high - 11));
  const way = (run: readonly CurveDay[]) => curved(run.map(({ ago, value }) => [x(ago), y(value)] as const));
  const spot = day ?? last;
  const point = (event: PointerEvent<HTMLElement>) => {
    const at = event.clientX - event.currentTarget.getBoundingClientRect().left;
    const ago = end + span * (1 - (at - 1) / (chart - 6));
    setDay(front.days.reduce((best, one) => (Math.abs(one.ago - ago) < Math.abs(best.ago - ago) ? one : best)));
  };
  const toneOf = (line: EffortLine): CSSProperties | undefined => {
    const tone = line === front ? 100 : TONES[Math.min(Math.max(1, lines.indexOf(line)), TONES.length - 1)];
    return tone === 100 ? undefined : inked(`color-mix(in srgb, ${ink} ${tone}%, var(--mx-popup-bg))`);
  };
  const ends = lines
    .flatMap((line) => {
      const till = lastOf(line);
      return till ? [{ line, x: x(till.ago), y: y(till.value) }] : [];
    })
    .sort((a, b) => a.y - b.y);
  const places = placed(
    ends.map((one) => one.y),
    high,
    step
  );
  const effort = front.effort || many ? effortName(front) : '';
  const moved = say(spot.value) === say(was.value) ? '' : change(spot.value, was.value);
  return (
    // biome-ignore lint/a11y/useSemanticElements: a drawing with its days under the arrow keys
    <section
      className="pubstats-frame"
      style={inked(ink)}
      // biome-ignore lint/a11y/noNoninteractiveTabindex: the arrows go through its days
      tabIndex={0}
      role="group"
      aria-label={`${[name, effort, say(spot.value)].filter(Boolean).join(' ')}, ${dated(figures, spot.ago)}`}
      onPointerLeave={(event) => {
        if (event.pointerType !== 'touch') setDay(null);
      }}
      onBlur={(event) => {
        if (!event.currentTarget.contains(event.relatedTarget)) setDay(null);
      }}
      onKeyDown={(event) => {
        if (event.key !== 'ArrowLeft' && event.key !== 'ArrowRight') return;
        event.preventDefault();
        setDay(front.days[front.days.indexOf(spot) + (event.key === 'ArrowLeft' ? -1 : 1)] ?? spot);
      }}
    >
      <h3>
        <ModelMark maker={maker} model={id} size={20} />
        <span>
          <Word>{name}</Word>
        </span>
        {rank !== undefined && (
          <small>
            <Word>{t('Statistics: No. {{rank}}', { rank })}</Word>
          </small>
        )}
      </h3>
      <p>
        <strong>
          <Word>{say(spot.value)}</Word>
        </strong>
        {(effort || moved) && (
          <small>
            <Word>{[effort, moved].filter(Boolean).join(' ')}</Word>
          </small>
        )}
      </p>
      <div className="pubstats-trend-chart" style={{ height: high }}>
        <div style={{ width: chart }} onPointerMove={point} onPointerDown={point}>
          <svg width={chart} height={high} aria-hidden="true">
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
            {many &&
              ends.map((one, at) => (
                <path
                  key={one.line.effort ?? ''}
                  className="pubstats-leader"
                  style={toneOf(one.line)}
                  d={`M${one.x + 7} ${one.y}H${chart}L${chart + LEADER - NAME_EDGE - 2} ${places[at]}`}
                />
              ))}
            {/* The one in front over the others. */}
            {[...lines]
              .sort((a, b) => Number(a === front) - Number(b === front))
              .map((line) => {
                const runs = runsOf(line.days);
                const over = runs.slice(1).map((run, at) => way([...(runs[at]?.slice(-1) ?? []), ...run.slice(0, 1)]));
                const here = line.days.find(({ ago }) => ago === (day ?? lastOf(line))?.ago);
                return (
                  <g key={line.effort ?? ''} data-front={line === front ? '' : undefined} style={toneOf(line)}>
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
        {many && (
          <ul style={{ width: names + 2 * NAME_EDGE }}>
            {ends.map(({ line }, at) => {
              const value = day ? figureOn(line.days, day.ago) : lastOf(line)?.value;
              return (
                <li key={line.effort ?? ''} style={{ top: places[at], height: Math.min(step, 24) }}>
                  <button
                    type="button"
                    aria-pressed={line === front}
                    onClick={() => {
                      setPicked(line.effort);
                      setDay(null);
                    }}
                  >
                    <Word>{effortName(line)}</Word>
                    <span>
                      <Word>{value === undefined ? NO_FIGURE : say(value)}</Word>
                    </span>
                  </button>
                </li>
              );
            })}
          </ul>
        )}
      </div>
      <p className="pubstats-trend-days" style={{ width: chart }}>
        {day ? (
          <span style={{ '--x': `${x(day.ago)}px` } as CSSProperties}>{dated(figures, day.ago)}</span>
        ) : (
          (first === end ? [end] : [first, end]).map((ago) => (
            <span key={ago}>
              <Word>{dated(figures, ago)}</Word>
            </span>
          ))
        )}
      </p>
    </section>
  );
}

/** How wide the longest name of a line is with its longest figure. */
function namesWide(models: readonly TrendModel[], say: Look['say']): number {
  const lines = models.flatMap((model) => (model.lines.length > 1 ? model.lines : []));
  const widest = (texts: readonly string[]) => Math.max(0, ...[...new Set(texts)].map((text) => penned(text, 600)));
  return widest(lines.map(effortName)) + 8 + widest(lines.flatMap(({ days }) => days.map(({ value }) => say(value))));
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
  const across = phone || models.length === 1 ? 1 : 2;
  const rows = Math.ceil(models.length / across);
  const wide = Math.floor((room - GAP * (across - 1)) / across) - (phone ? 24 : 32);
  const free = Math.floor((height - 32 - GAP * (rows - 1)) / rows) - AROUND;
  const high = phone ? 128 : Math.max(128, Math.min(free, 220));
  const values = models.flatMap(({ lines }) => lines.flatMap(({ days }) => days.map(({ value }) => value)));
  const look: Look = {
    ...{ figures, wide, high, say, change },
    ...{ names: namesWide(models, say), step: phone ? 24 : 19 },
    ...spreadOf(values, scale),
  };
  return (
    // biome-ignore lint/a11y/useSemanticElements: the cards of one figure
    <div className="pubstats-cards" role="group" aria-label={label} style={{ '--n': across } as CSSProperties}>
      {models.map((model) => (
        <TrendCard key={`${label} ${model.id}`} model={model} look={look} />
      ))}
    </div>
  );
}
