// Figures over the days as curves: the names at their ends, one of them in front, and a day's figures where one points.
import { type CSSProperties, Fragment, type PointerEvent, useLayoutEffect, useRef } from 'react';

import { t, uiFormatLocale } from '../i18n';
import { cut } from './stats-charts';
import { type CurveDay, dayOf, daysBehind, type StatsFigures, valueOn } from './stats-figures';
import { inked, useStatsLayout, Word } from './stats-parts';

/** The day `ago` days before the last one of the figures, in words. */
export const dated = (figures: StatsFigures, ago: number) =>
  ago || daysBehind(figures) ? dayOf(figures, ago, uiFormatLocale()) : t('Today');

/** A figure with the small words beside it, which stand before or after it, as the language has them. */
interface PerFigure {
  before: string;
  figure: string;
  after: string;
}
export interface PointedRow {
  id: string;
  name: string;
  note?: string;
  says: ReadonlyArray<string | PerFigure>;
}

/** What one points at: a line for each, the one in front stronger. */
export function PointCard({
  title,
  rows,
  front,
  place,
}: {
  title: string;
  rows: readonly PointedRow[];
  front?: string;
  place(card: HTMLElement): { left: number; top: number };
}) {
  const box = useRef<HTMLDivElement>(null);
  useLayoutEffect(() => {
    const card = box.current;
    if (!card) return;
    const { left, top } = place(card);
    card.style.left = `${cut(left)}px`;
    card.style.top = `${cut(top)}px`;
  });
  const wide = Math.max(
    ...rows.map(({ says }) => says.reduce((sum, said) => sum + (typeof said === 'string' ? 1 : 2), 1))
  );
  return (
    <div ref={box} className="pubstats-card" role="status">
      <b>{title}</b>
      <ul style={{ '--n': wide } as CSSProperties}>
        {rows.map(({ id, name, note, says }) => (
          <li key={id} data-front={id === front ? '' : undefined}>
            <span>
              {name} {note && <small>{note}</small>}
            </span>
            {says.map((said) =>
              typeof said === 'string' ? (
                <b key={said}>{said}</b>
              ) : (
                <Fragment key={`${said.before}${said.figure}${said.after}`}>
                  {said.before && <span className="is-before">{said.before}</span>}
                  <b>{said.figure}</b>
                  {said.after && <span className="is-after">{said.after}</span>}
                </Fragment>
              )
            )}
          </li>
        ))}
      </ul>
    </div>
  );
}

let pen: CanvasRenderingContext2D | null | undefined;
/** How wide a 12 px word is drawn. */
function penned(text: string, weight: number): number {
  if (pen === undefined) pen = document.createElement('canvas').getContext?.('2d') ?? null;
  if (!pen) return text.length * 7;
  pen.font = `${weight} 12px ${getComputedStyle(document.body).fontFamily}`;
  return Math.ceil(pen.measureText(text).width) + 2;
}

/** A curve through points from left to right that never leaves the range of its neighbours. */
export function curved(points: ReadonlyArray<readonly [number, number]>): string {
  const rise = points.slice(1).map(([x, y], index) => {
    const [fromX, fromY] = points[index] ?? [x, y];
    return (y - fromY) / (x - fromX);
  });
  const lean = points.map((_, index) => {
    const before = rise[index - 1] ?? rise[index] ?? 0;
    const after = rise[index] ?? before;
    return before * after <= 0 ? 0 : (2 * before * after) / (before + after);
  });
  return points
    .map(([x, y], index) => {
      const from = points[index - 1];
      if (!from) return `M${cut(x)} ${cut(y)}`;
      const third = (x - from[0]) / 3;
      const near = [cut(from[0] + third), cut(from[1] + (lean[index - 1] ?? 0) * third)];
      const far = [cut(x - third), cut(y - (lean[index] ?? 0) * third)];
      return `C${near.join(' ')} ${far.join(' ')} ${cut(x)} ${cut(y)}`;
    })
    .join('');
}

interface Curve {
  id: string;
  name: string;
  /** Small beside the name, where there is room. */
  note?: string;
  /** Its own; else the one the chart stands in. */
  ink?: string;
  days: readonly CurveDay[];
  /** Where it ends, and in words. */
  end: number;
  said: string;
  /** Where it went to another level. */
  changes?: ReadonlyArray<{ ago: number; from: number; to: number }>;
}

/** What a chart's figures run between, and how its lines across are told. */
interface CurveScale {
  /** Nothing, wherever a thing is so many times another: then a fall looks as large as it is. */
  base?: number;
  top: number;
  step: number;
  tick(value: number): string;
}
/** The first day any of the lines knows. */
export const spanOf = (lines: ReadonlyArray<readonly CurveDay[]>) =>
  Math.max(1, ...lines.map((days) => days[0]?.ago ?? 0));
/** The first of `sizes` that parts `top` into no more than `most`. */
export const stepOf = (sizes: readonly number[], top: number, most: number) =>
  sizes.find((size) => top / size <= most) ?? sizes.at(-1) ?? top;

/** The least a scale of percents spans: a point more or less is no leap. */
const LEAST_POINTS = 10;
/** From a little under the lowest of these percents to a little over the highest, four to seven lines across: a difference
 *  of a few points would not show from nothing. */
export function percentScale(values: readonly number[]) {
  const [low, high] = [Math.min(...values), Math.max(...values)];
  const room = Math.max(high - low, LEAST_POINTS) * 1.2;
  const from = Math.max(0, Math.min((low + high - room) / 2, 100 - room));
  const to = Math.min(100, from + room);
  const on = (unit: number) => ({ base: Math.floor(from / unit) * unit, top: Math.ceil(to / unit) * unit });
  const [fives, tens] = [on(5), on(10)];
  if (fives.top - fives.base <= 30) return { ...fives, step: 5 };
  return tens.top - tens.base <= 60 ? { ...tens, step: 10 } : { ...on(20), step: 20 };
}

/** The room a date takes under a chart, and the first one, which begins where the chart does. */
const DAY_WORD = 62;
const FIRST_WORD = 84;

/** The days told under a chart, `ago` each: every one where they have room, else even steps from the last one and the
 *  first. */
export function daysTold(span: number, wide: number): number[] {
  const room = (days: number) => (days * wide) / span;
  const step = room(1) >= DAY_WORD ? 1 : ([3, 10, 15].find((days) => room(days) >= 90) ?? span);
  const told: number[] = [];
  for (let ago = 0; ago < span; ago += step) told.push(ago);
  const isNear = () => room(span - (told.at(-1) ?? 0)) < FIRST_WORD;
  if (step > 1 && told.length > 1 && isNear()) told.pop();
  if (!isNear()) told.push(span);
  return told;
}

/** An axis, a curve for each line, and names with their figures at the ends or, without a `side` for them, beneath. */
export function CurveChart({
  id,
  label,
  figures,
  span,
  dayNote,
  curves,
  scale: { base = 0, top, step, tick },
  side,
  high,
  front: wanted,
  onFront,
  day,
  onDay,
  pointed,
}: {
  /** One of its own on the page. */
  id: string;
  label: string;
  figures: StatsFigures;
  /** From how many days before the last one: the first that is known. */
  span: number;
  /** What is said of the day one points at, beside its name. */
  dayNote?: string;
  curves: readonly Curve[];
  scale: CurveScale;
  /** The room for the names, in px. */
  side: number;
  high: number;
  front?: string;
  onFront(id: string): void;
  /** The day one points at. */
  day: number | null;
  onDay(day: number | null): void;
  /** The curves there on a day, and what they say. */
  pointed(day: number): readonly PointedRow[];
}) {
  const { width: room, phone } = useStatsLayout();
  // It stands in a frame.
  const width = room - (phone ? 24 : 32);
  const front = curves.find((curve) => curve.id === wanted) ?? curves[0];
  const left = 38;
  const right = width - (side || 12);
  const foot = high - 24;
  const slim = right - left < 340;
  const x = (ago: number) => cut(left + (1 - ago / span) * (right - left));
  const y = (value: number) => cut(foot - ((value - base) / (top - base)) * (foot - 8));
  const told = (ago: number) => dated(figures, ago);
  const on = ({ days }: Curve, ago: number) => {
    const value = valueOn(days, ago);
    return value === null ? null : y(value);
  };
  const way = ({ days }: Curve) => curved(days.map(({ ago, value }) => [x(ago), y(value)] as const));
  const steps = Array.from({ length: Math.floor((top - base) / step + 0.001) + 1 }, (_, index) => base + index * step);
  const ticks = daysTold(span, right - left);

  // The names at the ends keep a line's distance.
  const ends = curves
    .map((curve) => {
      const till = curve.days.at(-1);
      const end = y(till ? till.value : curve.end);
      return { curve, x: x(till?.ago ?? 0), y: end, at: end };
    })
    .sort((a, b) => a.y - b.y);
  ends.forEach((end, index) => {
    const above = ends[index - 1];
    if (above) end.at = Math.max(end.at, above.at + 22);
  });
  for (let index = ends.length - 1, low = foot; index >= 0; index--) {
    const end = ends[index];
    if (!end) continue;
    end.at = Math.min(end.at, low);
    low = end.at - 22;
  }

  const changes = [...curves]
    .sort((a, b) => Number(b === front) - Number(a === front))
    .flatMap((curve) =>
      (curve.changes ?? []).map((change) => ({
        ...change,
        curve,
        text: `${tick(change.from)} → ${tick(change.to)}`,
        x: x(change.ago),
        y: on(curve, change.ago) ?? y(change.to),
      }))
    );
  // Those of a day are told together, equal ones once, where neither a line nor another day's words run.
  const placed: Array<{ x: number; y: number; broad: number; tall: number }> = [];
  const moves = [...new Set(changes.map(({ ago }) => ago))].flatMap((ago) => {
    const all = changes.filter((change) => change.ago === ago);
    const [lead] = all;
    if (!lead) return [];
    const lines = [...new Set([...all].sort((a, b) => b.to - a.to).map(({ text }) => text))];
    const date = told(ago);
    const stacked = slim || lines.length > 1;
    const wide = Math.max(...lines.map((text) => penned(text, 600)));
    const broad = stacked ? Math.max(wide, penned(date, 500)) : penned(date, 500) + wide + 6;
    const tall = stacked ? 16 + lines.length * 16 : 16;
    const heights = all.map((change) => change.y);
    const [over, under] = [Math.min(...heights) - tall - 5, Math.max(...heights) + 5];
    const [after, before] = [lead.x + 8, lead.x - broad - 8];
    const nextTo = placed.flatMap((other) =>
      [other.y + other.tall + 2, other.y - tall - 2].flatMap((free) => [
        [after, free],
        [before, free],
      ])
    );
    const spots = [
      ...(lead.to < lead.from
        ? [
            [after, over],
            [before, under],
            [after, over - 14],
            [before, under + 14],
            [after, under + 14],
            [before, under + 28],
          ]
        : [
            [after, under],
            [before, over],
            [after, under + 14],
            [before, over - 14],
            [after, over - 14],
            [after, under + 28],
          ]),
      ...nextTo,
    ].map(([wantedX = 0, wantedY = 0], order) => {
      const spotX = Math.max(left, Math.min(wantedX, right + 4 - broad));
      const spotY = Math.max(2, Math.min(wantedY, foot - tall - 2));
      let cost = order + Math.abs(wantedX - spotX) * 50;
      for (const other of curves) {
        for (let part = 0; part <= 8; part++) {
          const there = span * (1 - (spotX + (broad * part) / 8 - left) / (right - left));
          const line = on(other, Math.max(0, Math.min(span, there)));
          if (line !== null && line > spotY - 2 && line < spotY + tall + 2) cost += 12;
        }
      }
      for (const other of placed) {
        const beside = spotX >= other.x + other.broad + 6 || spotX + broad + 6 <= other.x;
        if (!beside && spotY < other.y + other.tall && spotY + tall > other.y) cost += 1000;
      }
      return { x: spotX, y: spotY, broad, tall, cost };
    });
    const spot = spots.reduce((best, one) => (one.cost < best.cost ? one : best));
    placed.push(spot);
    const leads = new Set(all.filter(({ curve }) => curve === front).map(({ text }) => text));
    return [{ ago, date, spot, stacked, lines: lines.map((text) => ({ text, isFront: leads.has(text) })) }];
  });

  const first = Math.max(...curves.map(({ days }) => days[0]?.ago ?? 0));
  const within = (ago: number) => Math.max(0, Math.min(first, ago));
  const point = (event: PointerEvent<HTMLDivElement>) => {
    const spot = event.clientX - event.currentTarget.getBoundingClientRect().left;
    const over = spot > right + 8 || (event.target as Element).closest('button');
    onDay(over ? null : within(Math.round(span * (1 - (spot - left) / (right - left)))));
  };
  if (!front) return null;
  const lead = (curve: Curve) => (curve === front ? '' : undefined);
  const own = ({ ink }: Curve) => (ink ? inked(ink) : undefined);
  const rows = day === null ? [] : pointed(day);
  const cross = day === null ? 0 : x(day);
  const name = (curve: Curve) => (
    <button type="button" aria-pressed={curve === front} onClick={() => onFront(curve.id)}>
      <span>
        {!side && <i />}
        <span>
          <Word>{curve.name}</Word>
        </span>
        {curve.note && side > 140 && (
          <small>
            <Word>{curve.note}</Word>
          </small>
        )}
      </span>
      <b>
        <Word>{curve.said}</Word>
      </b>
    </button>
  );
  return (
    <>
      {/* biome-ignore lint/a11y/useSemanticElements: a drawing with its days under the arrow keys */}
      <div
        className="pubstats-chart"
        style={{ height: high, '--side': `${width - right}px` } as CSSProperties}
        // biome-ignore lint/a11y/noNoninteractiveTabindex: the arrows go through its days
        tabIndex={0}
        role="group"
        aria-label={`${label}: ${curves.map(({ name, said }) => `${name} ${said}`).join(', ')}`}
        onPointerMove={point}
        onPointerDown={point}
        onPointerLeave={(event) => {
          if (event.pointerType !== 'touch') onDay(null);
        }}
        onBlur={(event) => {
          if (!event.currentTarget.contains(event.relatedTarget)) onDay(null);
        }}
        onKeyDown={(event) => {
          if (event.target !== event.currentTarget || (event.key !== 'ArrowLeft' && event.key !== 'ArrowRight')) return;
          event.preventDefault();
          onDay(within((day ?? -1) + (event.key === 'ArrowLeft' ? 1 : -1)));
        }}
      >
        <svg width={width} height={high} aria-hidden="true">
          <defs>
            <linearGradient id={`pubstats-under-${id}`} x1="0" y1="0" x2="0" y2="1" style={own(front)}>
              <stop offset="0" stopColor="var(--ink)" stopOpacity=".2" />
              <stop offset="1" stopColor="var(--ink)" stopOpacity="0" />
            </linearGradient>
          </defs>
          {steps.map((value) => (
            <path key={value} className="pubstats-grid" d={`M${left} ${y(value)}H${right}`} />
          ))}
          {front.days[0] && (
            <path fill={`url(#pubstats-under-${id})`} d={`${way(front)}V${foot}H${x(front.days[0].ago)}Z`} />
          )}
          {[...curves]
            .sort((a, b) => Number(a === front) - Number(b === front))
            .map((curve) => (
              <path
                key={curve.id}
                className="pubstats-way"
                data-front={lead(curve)}
                style={own(curve)}
                d={way(curve)}
              />
            ))}
          {side > 0 &&
            ends.map(({ curve, x: till, y: from, at }) => (
              <path
                key={curve.id}
                className="pubstats-end-tie"
                d={`M${till + 1} ${from}H${right + 1}C${right + 7} ${from} ${right + 5} ${cut(at)} ${right + 11} ${cut(at)}`}
              />
            ))}
          {changes.map((change) => (
            <circle
              key={`${change.curve.id} ${change.ago}`}
              data-front={lead(change.curve)}
              style={own(change.curve)}
              cx={change.x}
              cy={change.y}
              r="3.5"
            />
          ))}
          {/* A single day makes no line. */}
          {ends
            .filter(({ curve }) => curve.days.length === 1)
            .map(({ curve, x: till, y: from }) => (
              <circle key={curve.id} data-front={lead(curve)} style={own(curve)} cx={till} cy={from} r="3.5" />
            ))}
        </svg>
        {steps.map((value) => (
          <small key={value} className="pubstats-chart-y" style={{ top: y(value) }}>
            <Word>{tick(value)}</Word>
          </small>
        ))}
        {ticks.map((ago) => (
          <small
            key={ago}
            className="pubstats-chart-x"
            data-first={ago === span ? '' : undefined}
            data-edge={!ago && !side ? '' : undefined}
            style={{ left: x(ago) }}
          >
            <Word>{told(ago)}</Word>
          </small>
        ))}
        {moves.map(({ ago, date, spot, stacked, lines }) => (
          <p
            key={ago}
            data-stacked={stacked ? '' : undefined}
            style={{ left: cut(spot.x), top: cut(spot.y), width: spot.broad }}
          >
            <span>{date}</span>
            {lines.map(({ text, isFront }) => (
              <Fragment key={text}>
                {' '}
                <b data-front={isFront ? '' : undefined}>{text}</b>
              </Fragment>
            ))}
          </p>
        ))}
        {side > 0 && (
          <ol style={{ left: right + 16, width: side - 16 }}>
            {ends.map(({ curve, at }) => (
              <li key={curve.id} data-front={lead(curve)} style={{ top: cut(at) }}>
                {name(curve)}
              </li>
            ))}
          </ol>
        )}
        {day !== null && rows.length > 0 && (
          <>
            <div className="pubstats-cross" style={{ left: cross, height: foot }} aria-hidden="true">
              {rows.map((row) => {
                const curve = curves.find((one) => one.id === row.id);
                return (
                  curve && (
                    <i
                      key={row.id}
                      data-front={lead(curve)}
                      style={{ ...own(curve), top: on(curve, day) ?? undefined }}
                    />
                  )
                );
              })}
            </div>
            <PointCard
              title={dayNote ? `${told(day)} · ${dayNote}` : told(day)}
              rows={rows}
              front={front.id}
              place={({ offsetWidth: wide }) => ({
                left: Math.max(0, Math.min(width - wide, day > span / 2 ? cross + 12 : cross - 12 - wide)),
                top: 0,
              })}
            />
          </>
        )}
      </div>
      {!side && (
        <ol className="pubstats-curve-names">
          {ends.map(({ curve }) => (
            <li key={curve.id} data-front={lead(curve)} style={own(curve)}>
              {name(curve)}
            </li>
          ))}
        </ol>
      )}
    </>
  );
}
