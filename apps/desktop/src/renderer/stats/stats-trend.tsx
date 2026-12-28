// Several models over the days: a small chart for each, its own line in its colour over those of the others in grey. A name
// that is pressed keeps its colour in all of them.
import { type CSSProperties, type PointerEvent, useState } from 'react';

import { cut } from './stats-charts';
import { curved, dated, runsOf, spanOf } from './stats-curves';
import type { CurveDay, StatsFigures } from './stats-figures';
import { inked, useStatsLayout, Word } from './stats-parts';

/** As many models as there are colours for (stats.css). */
export const MOST_LINES = 10;

interface TrendLine {
  id: string;
  name: string;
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

/** Of a cell, what stands over its chart, and of the frame, the line under the cells (stats.css). */
const HEAD = 48;
const FOOT = 32;
const GAP = { across: 16, down: 20 };

export function TrendCells({
  label,
  figures,
  lines,
  scale,
  say,
  change,
  opened,
}: {
  label: string;
  figures: StatsFigures;
  /** No more than `MOST_LINES`. */
  lines: readonly TrendLine[];
  scale: TrendScale;
  say(value: number): string;
  change(now: number, was: number): string;
  /** The one that is pressed at first. */
  opened: string | null;
}) {
  const { width: room, height, phone, tight, slim } = useStatsLayout();
  const [pressed, setPressed] = useState<ReadonlySet<string>>(new Set(opened === null ? [] : [opened]));
  /** The day one points at. */
  const [day, setDay] = useState<number | null>(null);

  // They stand in a frame, none alone in the last row where that can be.
  const rows = Math.ceil(lines.length / (tight ? 2 : slim ? 4 : 5));
  const across = Math.ceil(lines.length / rows);
  const wide = Math.floor((room - (phone ? 24 : 32) - GAP.across * (across - 1)) / across);
  const free = Math.floor((height - 60 - FOOT - GAP.down * (rows - 1)) / rows) - HEAD;
  const high = tight ? Math.max(96, cut(wide / 2)) : Math.max(96, Math.min(free, Math.max(240, wide * 0.7)));

  const span = spanOf(lines.map(({ days }) => days));
  const { from, to } = spreadOf(
    lines.flatMap(({ days }) => days.map(({ value }) => value)),
    scale
  );
  const x = (ago: number) => cut(1 + (1 - ago / span) * (wide - 7));
  const y = (value: number) => cut(high - 5 - ((value - from) / (to - from)) * (high - 11));
  const way = (run: readonly CurveDay[]) => curved(run.map(({ ago, value }) => [x(ago), y(value)] as const));
  const drawn = lines.map(({ id, days }, index) => {
    const runs = runsOf(days);
    return {
      id,
      ink: inked(`var(--stats-line-${index + 1})`),
      line: runs.map(way).join(''),
      /** Over days without a figure. */
      over: runs
        .slice(1)
        .map((run, at) => way([...(runs[at]?.slice(-1) ?? []), ...run.slice(0, 1)]))
        .join(''),
      alone: runs.flatMap(([only, next]) => (only && !next ? [only] : [])),
    };
  });

  const within = (ago: number) => Math.max(0, Math.min(span, ago));
  const point = (event: PointerEvent<HTMLDivElement>) => {
    const spot = event.clientX - event.currentTarget.getBoundingClientRect().left;
    setDay(within(Math.round(span * (1 - (spot - 1) / (wide - 7)))));
  };
  const press = (id: string) => {
    const next = new Set(pressed);
    if (!next.delete(id)) next.add(id);
    setPressed(next);
  };
  return (
    <section className="pubstats-frame">
      {/* biome-ignore lint/a11y/useSemanticElements: drawings with their days under the arrow keys */}
      <div
        className="pubstats-cells"
        style={{ '--n': across } as CSSProperties}
        // biome-ignore lint/a11y/noNoninteractiveTabindex: the arrows go through the days
        tabIndex={0}
        role="group"
        aria-label={label}
        onPointerLeave={(event) => {
          if (event.pointerType !== 'touch') setDay(null);
        }}
        onBlur={(event) => {
          if (!event.currentTarget.contains(event.relatedTarget)) setDay(null);
        }}
        onKeyDown={(event) => {
          if (event.key !== 'ArrowLeft' && event.key !== 'ArrowRight') return;
          event.preventDefault();
          setDay(within((day ?? -1) + (event.key === 'ArrowLeft' ? 1 : -1)));
        }}
      >
        {lines.map(({ id, name, days }) => {
          const spot = day === null ? days.at(-1) : days.find(({ ago }) => ago === day);
          const was = days[0];
          const rest = drawn.filter((other) => other.id !== id);
          const own = drawn.filter((other) => other.id === id);
          return (
            <div key={id}>
              <button type="button" aria-pressed={pressed.has(id)} onClick={() => press(id)}>
                <span>
                  <Word>{name}</Word>
                </span>
                <span>
                  <strong>
                    <Word>{spot ? say(spot.value) : '–'}</Word>
                  </strong>
                  {spot && was && spot !== was && (
                    <small>
                      <Word>{change(spot.value, was.value)}</Word>
                    </small>
                  )}
                </span>
              </button>
              <div style={{ height: high }} onPointerMove={point} onPointerDown={point}>
                <svg width={wide} height={high} aria-hidden="true">
                  {[
                    ...rest.filter((other) => !pressed.has(other.id)),
                    ...rest.filter((other) => pressed.has(other.id)),
                  ].map((other) => (
                    <path
                      key={other.id}
                      style={other.ink}
                      data-on={pressed.has(other.id) ? '' : undefined}
                      d={other.line}
                    />
                  ))}
                  {day !== null && <path className="pubstats-at" d={`M${x(day)} 0V${high}`} />}
                  {own.map(({ ink, line, over, alone }) => (
                    <g key={id} style={ink}>
                      <path d={line} />
                      {over && <path strokeDasharray="1 6" d={over} />}
                      {alone.map(({ ago, value }) => (
                        <circle key={ago} cx={x(ago)} cy={y(value)} r="3" />
                      ))}
                      {spot && <circle cx={x(spot.ago)} cy={y(spot.value)} r="4.5" />}
                    </g>
                  ))}
                </svg>
              </div>
            </div>
          );
        })}
      </div>
      <p className="pubstats-cells-days">
        <Word>{day === null ? `${dated(figures, span)} – ${dated(figures, 0)}` : dated(figures, day)}</Word>
      </p>
    </section>
  );
}
