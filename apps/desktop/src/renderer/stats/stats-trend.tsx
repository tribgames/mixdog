// Several models over the days: a card for each with its own line over the days it was used. All stand on one scale, so the
// same height is the same figure.
import { type CSSProperties, type PointerEvent, useId, useState } from 'react';

import { cut } from './stats-charts';
import { curved, dated, runsOf } from './stats-curves';
import type { CurveDay, StatsFigures } from './stats-figures';
import { inked, ModelMark, useStatsLayout, Word } from './stats-parts';

/** As many models as there are colours for (stats.css). */
export const MOST_LINES = 10;

interface TrendLine {
  id: string;
  name: string;
  maker: string;
  ink: string;
  /** The oldest first, one at the least. */
  days: readonly CurveDay[];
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

interface Look {
  figures: StatsFigures;
  /** Of a chart. */
  wide: number;
  high: number;
  from: number;
  to: number;
  say(value: number): string;
  change(now: number, was: number): string;
}

function TrendCard({ line, look }: { line: TrendLine; look: Look }) {
  const { name, maker, days, ink } = line;
  const { figures, wide, high, from, to, say, change } = look;
  const under = useId();
  /** The day one points at. */
  const [day, setDay] = useState<CurveDay | null>(null);
  const [was, last] = [days[0], days.at(-1)];
  if (!was || !last) return null;
  const span = Math.max(1, was.ago - last.ago);
  const x = (ago: number) => cut(1 + (1 - (ago - last.ago) / span) * (wide - 6));
  const y = (value: number) => cut(high - 5 - ((value - from) / (to - from)) * (high - 11));
  const way = (run: readonly CurveDay[]) => curved(run.map(({ ago, value }) => [x(ago), y(value)] as const));
  const runs = runsOf(days);
  const over = runs.slice(1).map((run, at) => way([...(runs[at]?.slice(-1) ?? []), ...run.slice(0, 1)]));
  const spot = day ?? last;
  const point = (event: PointerEvent<HTMLElement>) => {
    const at = event.clientX - event.currentTarget.getBoundingClientRect().left;
    const ago = last.ago + span * (1 - (at - 1) / (wide - 6));
    setDay(days.reduce((best, one) => (Math.abs(one.ago - ago) < Math.abs(best.ago - ago) ? one : best)));
  };
  return (
    // biome-ignore lint/a11y/useSemanticElements: a drawing with its days under the arrow keys
    <section
      className="pubstats-frame"
      style={inked(ink)}
      // biome-ignore lint/a11y/noNoninteractiveTabindex: the arrows go through its days
      tabIndex={0}
      role="group"
      aria-label={`${name} ${say(spot.value)}, ${dated(figures, spot.ago)}`}
      onPointerLeave={(event) => {
        if (event.pointerType !== 'touch') setDay(null);
      }}
      onBlur={() => setDay(null)}
      onKeyDown={(event) => {
        if (event.key !== 'ArrowLeft' && event.key !== 'ArrowRight') return;
        event.preventDefault();
        setDay(days[days.indexOf(spot) + (event.key === 'ArrowLeft' ? -1 : 1)] ?? spot);
      }}
    >
      <h3>
        <ModelMark maker={maker} model={line.id} size={20} />
        <span>
          <Word>{name}</Word>
        </span>
      </h3>
      <p>
        <strong>
          <Word>{say(spot.value)}</Word>
        </strong>
        {say(spot.value) !== say(was.value) && (
          <small>
            <Word>{change(spot.value, was.value)}</Word>
          </small>
        )}
      </p>
      <div style={{ height: high }} onPointerMove={point} onPointerDown={point}>
        <svg width={wide} height={high} aria-hidden="true">
          <defs>
            <linearGradient id={under} x1="0" y1="0" x2="0" y2="1">
              <stop offset="0" stopColor="var(--ink)" stopOpacity=".18" />
              <stop offset="1" stopColor="var(--ink)" stopOpacity="0" />
            </linearGradient>
          </defs>
          {runs.map((run) => {
            const [begin, end] = [run[0], run.at(-1)];
            return (
              begin &&
              end &&
              begin !== end && (
                <path key={begin.ago} fill={`url(#${under})`} d={`${way(run)}V${high}H${x(begin.ago)}Z`} />
              )
            );
          })}
          {day && <path className="pubstats-at" d={`M${x(day.ago)} 0V${high}`} />}
          <path className="pubstats-line" d={runs.map(way).join('')} />
          {/* Over days without a figure. */}
          {over.length > 0 && <path className="pubstats-line" strokeDasharray="1 6" d={over.join('')} />}
          {runs.flatMap(([only, next]) =>
            only && !next ? [<circle key={only.ago} cx={x(only.ago)} cy={y(only.value)} r="3" />] : []
          )}
          <circle cx={x(spot.ago)} cy={y(spot.value)} r="4.5" />
        </svg>
      </div>
      <p className="pubstats-trend-days">
        {day ? (
          <span style={{ '--x': `${x(day.ago)}px` } as CSSProperties}>{dated(figures, day.ago)}</span>
        ) : (
          (was === last ? [last] : [was, last]).map(({ ago }) => (
            <span key={ago}>
              <Word>{dated(figures, ago)}</Word>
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
  lines,
  scale,
  say,
  change,
}: {
  label: string;
  /** No more than `MOST_LINES`. */
  lines: readonly TrendLine[];
  scale: TrendScale;
} & Pick<Look, 'figures' | 'say' | 'change'>) {
  const { width: room, height, phone, tight } = useStatsLayout();
  // None alone in the last row where that can be.
  const rows = phone ? lines.length : Math.ceil(lines.length / (tight ? 2 : 3));
  const across = Math.ceil(lines.length / rows);
  const wide = Math.floor((room - GAP * (across - 1)) / across) - (phone ? 24 : 32);
  const free = Math.floor((height - 32 - GAP * (rows - 1)) / rows) - AROUND;
  const high = phone ? 96 : Math.max(96, Math.min(free, 220));
  const values = lines.flatMap(({ days }) => days.map(({ value }) => value));
  const look: Look = { figures, wide, high, ...spreadOf(values, scale), say, change };
  return (
    // biome-ignore lint/a11y/useSemanticElements: the cards of one figure
    <div className="pubstats-cards" role="group" aria-label={label} style={{ '--n': across } as CSSProperties}>
      {lines.map((line) => (
        <TrendCard key={line.id} line={line} look={look} />
      ))}
    </div>
  );
}
