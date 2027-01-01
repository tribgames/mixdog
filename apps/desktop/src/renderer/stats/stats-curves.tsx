// Figures over the days as curves: the names over them, one of them in front, and a day's figures where one points.
import {
  type CSSProperties,
  Fragment,
  type MouseEvent,
  type PointerEvent,
  useEffect,
  useLayoutEffect,
  useRef,
} from 'react';

import { t, uiFormatLocale } from '../i18n';
import { TOUCH_SLOP_PX } from '../remote-touch-gestures';
import { byFinger } from '../touch-gestures';
import { cut } from './stats-charts';
import { type CurveDay, dayOf, daysBehind, type StatsFigures, valueOn } from './stats-figures';
import { inked, penned, useStatsLayout, Word } from './stats-parts';

/** The day `ago` days before the last one of the figures, in words. */
export const dated = (figures: Pick<StatsFigures, 'to'>, ago: number) =>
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
  note: string;
  says: ReadonlyArray<string | PerFigure>;
}

/** How one points at a day of a chart: a mouse by standing there, a finger by a tap or by going along the chart. A drag up
 *  or down, a second finger and any press beside the chart point at no day. */
export function useDayPointing(end: () => void) {
  const chart = useRef<HTMLDivElement>(null);
  /** The one finger that may point here, from where it came down; `along`: it went past the slop, sideways. */
  const finger = useRef<{ x: number; y: number; along: boolean } | null>(null);
  /** The press that ends now went along the chart. */
  const slid = useRef(false);
  const leave = () => {
    finger.current = null;
    end();
  };
  const latest = useRef(leave);
  latest.current = leave;
  useEffect(() => {
    const press = (event: globalThis.PointerEvent) => {
      if (!event.isPrimary || !chart.current?.contains(event.target as Node)) latest.current();
    };
    document.addEventListener('pointerdown', press, true);
    return () => document.removeEventListener('pointerdown', press, true);
  }, []);
  return (point: (event: PointerEvent<HTMLElement>) => void) => ({
    ref: chart,
    onPointerDown: (event: PointerEvent<HTMLElement>) => {
      slid.current = false;
      if (!byFinger(event)) point(event);
      else if (event.isPrimary) finger.current = { x: event.clientX, y: event.clientY, along: false };
    },
    onPointerMove: (event: PointerEvent<HTMLElement>) => {
      const from = finger.current;
      if (byFinger(event) && !from?.along) {
        if (!from) return;
        const [dx, dy] = [Math.abs(event.clientX - from.x), Math.abs(event.clientY - from.y)];
        if (Math.hypot(dx, dy) <= TOUCH_SLOP_PX) return;
        if (dx <= dy) {
          leave();
          return;
        }
        from.along = true;
        slid.current = true;
      }
      point(event);
    },
    onPointerUp: (event: PointerEvent<HTMLElement>) => {
      if (byFinger(event) && !finger.current) return;
      finger.current = null;
      point(event);
    },
    onPointerCancel: leave,
    // No press on what the chart stands in.
    onClick: (event: MouseEvent<HTMLElement>) => {
      if (slid.current) event.stopPropagation();
    },
  });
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
              {name} <small>{note}</small>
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

/** A curve through points from left to right that never leaves the range of its neighbours, level at both ends: two points
 *  make a curve, too. */
export function curved(points: ReadonlyArray<readonly [number, number]>): string {
  const rise = points.slice(1).map(([x, y], index) => {
    const [fromX, fromY] = points[index] ?? [x, y];
    return (y - fromY) / (x - fromX);
  });
  const lean = points.map((_, index) => {
    const [before = 0, after = 0] = [rise[index - 1], rise[index]];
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
  note: string;
  /** Its own; else the one the chart stands in. */
  ink?: string;
  days: readonly CurveDay[];
  /** Its figure, in words, */
  said: string;
  /** and one that takes the most room: with another figure the names after it stay where they are. */
  widest: string;
  /** Where it went to another level, the first change first. */
  changes: ReadonlyArray<{ ago: number; from: number; to: number }>;
}

/** What there is from one of a chart's lines across to the next, from nothing up, and how they are told. */
interface CurveScale {
  step: number;
  tick(value: number): string;
}
/** The first day any of the lines knows. */
export const spanOf = (lines: ReadonlyArray<readonly CurveDay[]>) =>
  Math.max(1, ...lines.map((days) => days[0]?.ago ?? 0));
/** So many parts has every axis: with other figures its lines stay where they are, and say something else. */
const PARTS = 4;
const SIZES = [1, 2, 3, 4, 5, 8, 10, 15, 20, 25, 30, 40, 50, 75, 100, 150, 200, 300, 400, 500, 750, 1000];
/** How much a part is where the highest figure is `most`. */
export function stepOf(most: number): number {
  const least = (most * 1.04) / PARTS;
  return SIZES.find((size) => size >= least) ?? least;
}

/** The days in a row that a line knows. */
export function runsOf(days: readonly CurveDay[]): CurveDay[][] {
  const runs: CurveDay[][] = [];
  for (const day of days) {
    const run = runs.at(-1);
    if (run && run.at(-1)?.ago === day.ago + 1) run.push(day);
    else runs.push([day]);
  }
  return runs;
}

/** A line by where `at` puts its days: through those in a row, over the ones between them without a figure, and the days
 *  that stand alone. */
export function waysOf(days: readonly CurveDay[], at: (day: CurveDay) => readonly [number, number]) {
  const way = (run: readonly CurveDay[]) => curved(run.map(at));
  const runs = runsOf(days);
  return {
    known: runs.map(way).join(''),
    over: runs
      .slice(1)
      .map((run, index) => way([...(runs[index]?.slice(-1) ?? []), ...run.slice(0, 1)]))
      .join(''),
    alone: runs.flatMap(([day, next]) => (day && !next ? [day] : [])),
  };
}

/** The room a date takes under a chart, and the first one, which begins where the chart does. */
const DAY_WORD = 62;
const FIRST_WORD = 84;

/** The days told under a chart, `ago` each: every one where they have room, else even steps from the last one and the
 *  first. */
function daysTold(span: number, wide: number): number[] {
  const room = (days: number) => (days * wide) / span;
  const step = room(1) >= DAY_WORD ? 1 : ([3, 10, 15].find((days) => room(days) >= 90) ?? span);
  const told: number[] = [];
  for (let ago = 0; ago < span; ago += step) told.push(ago);
  const isNear = () => room(span - (told.at(-1) ?? 0)) < FIRST_WORD;
  if (step > 1 && told.length > 1 && isNear()) told.pop();
  if (!isNear()) told.push(span);
  return told;
}

/** The figures of a chart's lines across, and the days under it. */
function ChartWords({
  steps,
  tick,
  y,
  days,
  span,
  x,
  told,
}: {
  steps: readonly number[];
  tick(value: number): string;
  y(value: number): number;
  /** `ago` each. */
  days: readonly number[];
  span: number;
  x(ago: number): number;
  told(ago: number): string;
}) {
  return (
    <>
      {steps.map((value, index) => (
        // biome-ignore lint/suspicious/noArrayIndexKey: a line has its place, whatever it says
        <small key={index} className="pubstats-chart-y" style={{ top: y(value) }}>
          <Word>{tick(value)}</Word>
        </small>
      ))}
      {days.map((ago) => (
        <small
          key={ago}
          className="pubstats-chart-x"
          data-first={ago === span ? '' : undefined}
          data-edge={ago ? undefined : ''}
          style={{ left: x(ago) }}
        >
          <Word>{told(ago)}</Word>
        </small>
      ))}
    </>
  );
}

interface Note {
  ago: number;
  /** Of its day, */
  x: number;
  /** and of its words: from the left, how wide, and on which line. */
  left: number;
  wide: number;
  line: number;
  date: string;
  text: string;
}
/** From a line of notes to the next, and between two on one. */
const NOTE_LINE = 18;
const NOTE_GAP = 10;

/** The notes over a chart from its first day to its last, each about above its day: on the first line that has room for it
 *  and leaves the way free from every note down to its day. */
function notesPlaced(notes: ReadonlyArray<Omit<Note, 'left' | 'line'>>, from: number, to: number): Note[] {
  const placed: Note[] = [];
  for (const note of notes) {
    const { x, wide } = note;
    for (let line = 0; ; line++) {
      const free = placed.map((one) =>
        one.line === line ? one.left + one.wide + NOTE_GAP : one.line < line ? one.x + 5 : from
      );
      const left = Math.max(Math.min(x - wide / 2, to - wide), from, ...free);
      const isLast = placed.every((one) => one.line < line);
      const isFree =
        left <= x && left + wide <= to && placed.every((one) => one.line <= line || one.left + one.wide + 4 < x);
      if (!isFree && !isLast) continue;
      placed.push({ ...note, line, left: isFree ? left : Math.max(from, Math.min(left, to - wide)) });
      break;
    }
  }
  return placed;
}

/** An axis, a curve for each line, and over them the names with their figures, in the order they are given. */
export function CurveChart({
  id,
  label,
  figures,
  span,
  curves,
  scale: { step, tick },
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
  curves: readonly Curve[];
  scale: CurveScale;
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
  const right = width - 12;
  const foot = high - 24;
  const x = (ago: number) => cut(left + (1 - ago / span) * (right - left));
  const told = (ago: number) => dated(figures, ago);
  const notesOf = ({ changes }: Curve) =>
    notesPlaced(
      changes.map(({ ago, from, to }) => {
        const [date, text] = [told(ago), `${tick(from)} → ${tick(to)}`];
        return { ago, x: x(ago), wide: penned(date, 500) + penned(text, 600) + 6, date, text };
      }),
      left,
      width
    );
  // The notes are those of the one in front; the curves leave room for any of them, for a line at the least, and stand still
  // when another is.
  const notes = front ? notesOf(front) : [];
  const noted = Math.max(1, ...curves.flatMap((curve) => notesOf(curve).map(({ line }) => line + 1))) * NOTE_LINE;
  const top = step * PARTS;
  const y = (value: number) => cut(foot - (value / top) * (foot - 8 - noted));
  const on = ({ days }: Curve, ago: number) => {
    const value = valueOn(days, ago);
    return value === null ? null : y(value);
  };
  const at = ({ ago, value }: CurveDay) => [x(ago), y(value)] as const;
  const steps = Array.from({ length: PARTS + 1 }, (_, index) => index * step);
  const ticks = daysTold(span, right - left);

  const first = Math.max(...curves.map(({ days }) => days[0]?.ago ?? 0));
  const within = (ago: number) => Math.max(0, Math.min(first, ago));
  const pointing = useDayPointing(() => onDay(null));
  const point = (event: PointerEvent<HTMLElement>) => {
    const spot = event.clientX - event.currentTarget.getBoundingClientRect().left;
    onDay(within(Math.round(span * (1 - (spot - left) / (right - left)))));
  };
  if (!front) return null;
  const lead = (curve: Curve) => (curve === front ? '' : undefined);
  const own = ({ ink }: Curve) => (ink ? inked(ink) : undefined);
  const rows = day === null ? [] : pointed(day);
  const cross = day === null ? 0 : x(day);
  const names = (
    <ol className="pubstats-curve-names">
      {curves.map((curve) => (
        <li key={curve.id} data-front={lead(curve)} style={own(curve)}>
          <button type="button" aria-pressed={curve === front} onClick={() => onFront(curve.id)}>
            <i />
            <span data-word={curve.name}>
              <Word>{curve.name}</Word>
            </span>
            <small>
              <Word>{curve.note}</Word>
            </small>
            <b data-word={curve.said} style={{ minWidth: Math.ceil((penned(curve.widest, 600) * 14) / 12) }}>
              <Word>{curve.said}</Word>
            </b>
          </button>
        </li>
      ))}
    </ol>
  );
  if (!curves.some(({ days }) => days.length > 1)) return names;
  const ways = curves.map((curve) => ({ curve, ...waysOf(curve.days, at) }));
  return (
    <>
      {names}
      {/* biome-ignore lint/a11y/useSemanticElements: a drawing with its days under the arrow keys */}
      <div
        className="pubstats-chart"
        style={{ height: high }}
        // biome-ignore lint/a11y/noNoninteractiveTabindex: the arrows go through its days
        tabIndex={0}
        role="group"
        aria-label={`${label}: ${curves.map(({ name, said }) => `${name} ${said}`).join(', ')}`}
        {...pointing(point)}
        onPointerLeave={(event) => {
          if (!byFinger(event)) onDay(null);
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
          <path
            fill={`url(#pubstats-under-${id})`}
            d={runsOf(front.days)
              .map((run) => `${curved(run.map(at))}V${foot}H${x(run[0]?.ago ?? 0)}Z`)
              .join('')}
          />
          {[...ways]
            .sort((a, b) => Number(a.curve === front) - Number(b.curve === front))
            .map(({ curve, known, over }) => (
              <g key={curve.id} className="pubstats-way" data-front={lead(curve)} style={own(curve)}>
                <path d={known} />
                {over && <path strokeDasharray="2 5" d={over} />}
              </g>
            ))}
          {notes.flatMap(({ ago, x: at, line }) => {
            const there = on(front, ago);
            const from = (line + 1) * NOTE_LINE;
            return there === null
              ? []
              : [
                  <g key={ago} style={own(front)}>
                    {there - 6 > from && <path className="pubstats-fall" d={`M${at} ${from}V${there - 6}`} />}
                    <circle cx={at} cy={there} r="4" />
                  </g>,
                ];
          })}
          {/* A single day makes no line. */}
          {ways.flatMap(({ curve, alone }) =>
            alone.map(({ ago, value }) => (
              <circle key={`${curve.id} ${ago}`} style={own(curve)} cx={x(ago)} cy={y(value)} r="3.5" />
            ))
          )}
        </svg>
        <ChartWords steps={steps} tick={tick} y={y} days={ticks} span={span} x={x} told={told} />
        {notes.map(({ ago, left: at, wide, line, date, text }) => (
          <p key={ago} style={{ left: cut(at), top: line * NOTE_LINE, width: wide }}>
            {date} <b>{text}</b>
          </p>
        ))}
        {day !== null && rows.length > 0 && (
          <>
            <div className="pubstats-cross" style={{ left: cross, height: foot }} aria-hidden="true">
              {rows.map((row) => {
                const curve = curves.find((one) => one.id === row.id);
                return curve && <i key={row.id} style={{ ...own(curve), top: on(curve, day) ?? undefined }} />;
              })}
            </div>
            <PointCard
              title={told(day)}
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
    </>
  );
}
