// Several models over the days: a line for each, all alike, and under them the list that names them, tells their figures
// and takes a line out or puts it back.
import { Check } from 'lucide-react';
import { type CSSProperties, type PointerEvent, useState } from 'react';

import { t } from '../i18n';
import { ChartWords, curved, dated, daysTold, penned, runsOf, spanOf, stepOf } from './stats-curves';
import { cut } from './stats-charts';
import { type CurveDay, figureOn, type StatsFigures } from './stats-figures';
import { inked, useStatsLayout, Word } from './stats-parts';

/** As many lines as there are colours for (stats.css). */
export const MOST_LINES = 10;

interface TrendLine {
  id: string;
  name: string;
  /** The oldest first, one at the least. */
  days: readonly CurveDay[];
}

/** How the figures of a chart are told. */
export interface TrendScale {
  /** The steps its lines across may have, and the least its height stands for: chance is no leap. */
  sizes: readonly number[];
  least: number;
  /** No figure is higher. */
  most?: number;
  tick(value: number): string;
}

/** From a little under the lowest figure to a little over the highest: lines that lie close come apart. */
export function spreadOf(values: readonly number[], { least, most = Number.POSITIVE_INFINITY }: TrendScale) {
  const [low, high] = [Math.min(...values), Math.max(...values)];
  const room = Math.max(high - low, least) * 1.12;
  const from = Math.max(0, Math.min((low + high - room) / 2, most - room));
  return { from, to: Math.min(most, from + room) };
}

/** Places for words under one another, wanted from the top down: as near to those as `gap` leaves them, where some would run
 *  into each other around the middle of them all. */
export function spaced(wanted: readonly number[], gap: number, least: number, most: number): number[] {
  const groups: Array<{ sum: number; count: number }> = [];
  for (const [index, place] of wanted.entries()) {
    let group = { sum: place - index * gap, count: 1 };
    for (let above = groups.at(-1); above && above.sum / above.count > group.sum / group.count; above = groups.at(-1)) {
      groups.pop();
      group = { sum: above.sum + group.sum, count: above.count + group.count };
    }
    groups.push(group);
  }
  const last = most - (wanted.length - 1) * gap;
  return groups
    .flatMap(({ sum, count }) => Array<number>(count).fill(Math.max(least, Math.min(last, sum / count))))
    .map((place, index) => cut(place + index * gap));
}

/** From the end of a line to its name, and from one name to the next. */
const NAME_GAP = 18;
const NAME_LINE = 17;
/** So near a line one points at it. */
const NEAR = 14;

/** What the list takes under the chart: its head with the gap over it, and a row (stats.css). */
const LIST_HEAD = 44;
const LIST_ROW = 48;

export function TrendChart({
  label,
  figures,
  lines,
  scale,
  say,
  opened,
}: {
  label: string;
  figures: StatsFigures;
  /** No more than `MOST_LINES`. */
  lines: readonly TrendLine[];
  scale: TrendScale;
  say(value: number): string;
  /** The one that stands out until another is pointed at. */
  opened: string | null;
}) {
  const { width: room, height, phone, tight, slim } = useStatsLayout();
  const [off, setOff] = useState<ReadonlySet<string>>(new Set());
  const [one, setOne] = useState(opened);
  /** The day one points at. */
  const [day, setDay] = useState<number | null>(null);
  const shown = lines.filter(({ id }) => !off.has(id));
  const all = shown.length === lines.length;
  const inkOf = (id: string) => inked(`var(--stats-line-${lines.findIndex((line) => line.id === id) + 1})`);

  // It stands in a frame.
  const width = room - (phone ? 24 : 32);
  const across = slim ? 4 : 5;
  const high = tight ? 312 : Math.max(280, height - 60 - LIST_HEAD - Math.ceil(lines.length / across) * LIST_ROW);
  const left = 40;
  const right = width - NAME_GAP - Math.max(...lines.map(({ name }) => penned(name, 500)));
  const foot = high - 24;
  // The days stay as lines go and come; the figures spread over what is there.
  const span = spanOf(lines.map(({ days }) => days));
  const values = (shown.length ? shown : lines).flatMap(({ days }) => days.map(({ value }) => value));
  const { from, to } = spreadOf(values, scale);
  const step = stepOf(scale.sizes, to - from, 6);
  const first = Math.ceil(from / step);
  const steps = Array.from({ length: Math.floor(to / step) - first + 1 }, (_, index) => (first + index) * step);
  const x = (ago: number) => cut(left + (1 - ago / span) * (right - left));
  const y = (value: number) => cut(foot - ((value - from) / (to - from)) * (foot - 8));
  const way = (run: readonly CurveDay[]) => curved(run.map(({ ago, value }) => [x(ago), y(value)] as const));
  const within = (ago: number) => Math.max(0, Math.min(span, ago));
  const point = (event: PointerEvent<HTMLDivElement>) => {
    const box = event.currentTarget.getBoundingClientRect();
    const [spot, over] = [event.clientX - box.left, event.clientY - box.top];
    const at = within(Math.round(span * (1 - (spot - left) / (right - left))));
    setDay(at);
    const [near] = shown
      .flatMap(({ id, days }) => {
        const value = figureOn(days, at);
        return value === undefined ? [] : [{ id, off: Math.abs(y(value) - over) }];
      })
      .sort((a, b) => a.off - b.off);
    setOne(near && near.off <= NEAR ? near.id : null);
  };
  const turn = (id: string) => {
    const next = new Set(off);
    if (!next.delete(id)) next.add(id);
    setOff(next);
  };
  const standsOut = shown.some(({ id }) => id === one);
  const dimmed = (id: string) => (standsOut && id !== one ? '' : undefined);
  // Each line is named where it ends, or on a level with that.
  const ends = shown
    .flatMap(({ id, name, days }) => {
      const till = days.at(-1);
      return till ? [{ id, name, x: x(till.ago), y: y(till.value) }] : [];
    })
    .sort((a, b) => a.y - b.y);
  const places = spaced(
    ends.map((end) => end.y),
    NAME_LINE,
    8,
    foot
  );
  const names = ends.map((end, index) => ({ ...end, at: places[index] ?? end.y }));
  return (
    <section className="pubstats-frame pubstats-lines">
      {/* biome-ignore lint/a11y/useSemanticElements: a drawing with its days under the arrow keys */}
      <div
        className="pubstats-chart"
        style={{ height: high }}
        // biome-ignore lint/a11y/noNoninteractiveTabindex: the arrows go through its days
        tabIndex={0}
        role="group"
        aria-label={label}
        onPointerMove={point}
        onPointerDown={point}
        onPointerLeave={(event) => {
          if (event.pointerType === 'touch') return;
          setDay(null);
          setOne(null);
        }}
        onBlur={() => {
          setDay(null);
          setOne(null);
        }}
        onKeyDown={(event) => {
          if (event.key !== 'ArrowLeft' && event.key !== 'ArrowRight') return;
          event.preventDefault();
          setDay(within((day ?? -1) + (event.key === 'ArrowLeft' ? 1 : -1)));
        }}
      >
        <svg width={width} height={high} aria-hidden="true">
          {steps.map((value) => (
            <path key={value} className="pubstats-across" d={`M${left} ${y(value)}H${right}`} />
          ))}
          {day !== null && <path className="pubstats-at" d={`M${x(day)} 4V${foot}`} />}
          {shown.map(({ id, days }) => {
            const runs = runsOf(days);
            const over = runs
              .slice(1)
              .map((run, index) => way([...(runs[index]?.slice(-1) ?? []), ...run.slice(0, 1)]));
            const spot = day === null ? days.at(-1) : days.find(({ ago }) => ago === day);
            return (
              <g
                key={id}
                className="pubstats-line"
                data-on={id === one ? '' : undefined}
                data-dim={dimmed(id)}
                style={inkOf(id)}
              >
                <path d={runs.map(way).join('')} />
                {/* Over days without a figure. */}
                {over.length > 0 && <path strokeDasharray="1 6" d={over.join('')} />}
                {runs.flatMap(([only, next]) =>
                  only && !next && only !== spot ? (
                    <circle key={only.ago} cx={x(only.ago)} cy={y(only.value)} r="3.5" />
                  ) : (
                    []
                  )
                )}
                {spot && <circle cx={x(spot.ago)} cy={y(spot.value)} r="4.5" />}
              </g>
            );
          })}
          {names.map(({ id, x: end, y: level, at }) => (
            <path
              key={id}
              className="pubstats-lead"
              data-dim={dimmed(id)}
              style={inkOf(id)}
              d={`M${cut(end + 7)} ${level}H${Math.max(right + 7, end + 7)}L${right + NAME_GAP - 4} ${at}`}
            />
          ))}
        </svg>
        {names.map(({ id, name, at }) => (
          <small
            key={id}
            className="pubstats-chart-name"
            data-dim={dimmed(id)}
            style={{ ...inkOf(id), left: right + NAME_GAP, top: at }}
          >
            <Word>{name}</Word>
          </small>
        ))}
        <ChartWords
          steps={steps}
          tick={scale.tick}
          y={y}
          days={daysTold(span, right - left)}
          span={span}
          x={x}
          told={(ago) => dated(figures, ago)}
        />
        {!shown.length && <p className="pubstats-none">{t('Choose model')}</p>}
      </div>
      <div className="pubstats-side" style={{ '--n': across } as CSSProperties}>
        <div>
          <span>
            <Word>{day === null ? t('Last 7 days') : dated(figures, day)}</Word>
          </span>
          <button type="button" onClick={() => setOff(new Set(all ? lines.map(({ id }) => id) : []))}>
            <Word>{all ? t('Deselect all') : t('Select all')}</Word>
          </button>
        </div>
        <ul>
          {lines.map(({ id, name, days }) => {
            const value = day === null ? days.at(-1)?.value : figureOn(days, day);
            return (
              <li key={id}>
                <button
                  type="button"
                  aria-pressed={!off.has(id)}
                  data-on={standsOut && id === one ? '' : undefined}
                  style={inkOf(id)}
                  onClick={() => turn(id)}
                  onPointerEnter={({ pointerType }) => pointerType !== 'touch' && setOne(id)}
                  onPointerLeave={() => setOne(null)}
                >
                  <i>{!off.has(id) && <Check size={10} strokeWidth={3} aria-hidden="true" />}</i>
                  <span>
                    <Word>{name}</Word>
                  </span>
                  <b>
                    <Word>{value === undefined ? '–' : say(value)}</Word>
                  </b>
                </button>
              </li>
            );
          })}
        </ul>
      </div>
    </section>
  );
}
