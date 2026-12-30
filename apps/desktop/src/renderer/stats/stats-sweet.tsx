import {
  type CSSProperties,
  Fragment,
  type KeyboardEvent,
  useEffect,
  useLayoutEffect,
  useReducer,
  useRef,
  useState,
} from 'react';

import { onTypeChange } from '../appearance/type-changes';
import { t } from '../i18n';
import { cut } from './stats-charts';
import {
  type EffortFact,
  type EffortRow,
  effortsOf,
  statsInk,
  statsModelName,
  type SweetRow,
  sweetsOf,
} from './stats-figures';
import { byPercent, duration, limitPercent, onOneLine, tokens, whole } from './stats-format';
import { nothing, type StatsView } from './stats-pages';
import { inked, ModelMark, modelEffort, penned, told, useStatsLayout, Word } from './stats-parts';

/** What an effort takes; `least`: the room of its longest usual figure, in px at the usual size of text. */
const costs = (): ReadonlyArray<{
  key: Exclude<EffortFact, 'kept'>;
  name: string;
  least: number;
  say(value: number): string;
}> => [
  { key: 'limit', name: t('Statistics: Limit'), least: 48, say: limitPercent },
  {
    key: 'ms',
    name: t('Statistics: Time'),
    least: Math.ceil((penned(duration(1_220_000), 400) * 14) / 12),
    say: duration,
  },
  { key: 'tokens', name: t('Tokens'), least: 44, say: tokens },
];

type Rung = Partial<EffortRow> & Pick<EffortRow, 'effort'>;
/** A model's efforts, lowest first; the recommended one is among them without figures in these days, too. */
const rungsOf = ({ efforts, sweet }: SweetRow, marks: readonly string[]): Rung[] =>
  marks.flatMap(
    (effort): Rung | Rung[] => efforts.find((one) => one.effort === effort) ?? (effort === sweet ? { effort } : [])
  );

const range = ({ efforts }: SweetRow) => {
  const kept = efforts.map((one) => one.kept);
  return { low: Math.min(...kept), top: Math.max(...kept) };
};

/** How much of the height of a line is between the most and the least kept code; the rest is for the figures at its points. */
const SWING = 0.4;
/** Its figure stands under a point the line comes down to, where it runs above it. */
const isLow = (efforts: readonly EffortRow[], at: number) => {
  const kept = efforts[at]?.kept ?? 0;
  const beside = [efforts[at - 1], efforts[at + 1]].flatMap((one) => one?.kept ?? []);
  return beside.every((one) => one >= kept) && beside.some((one) => one > kept);
};

/** A model's efforts as the points of a line, each at the place it has in every row and as high as the code it keeps, the
 *  recommended one with a ring; then what that one takes, or without any the one that keeps the most, until another is
 *  pressed: that one is told against the recommended one. */
function SweetLine({
  row,
  marks,
  most,
  place,
  onPick,
}: {
  row: SweetRow;
  marks: readonly string[];
  /** The widest range of kept code there is: a point of it is as high in every row. */
  most: number;
  place: number;
  onPick(): void;
}) {
  const [picked, setPicked] = useState<string | null>(null);
  const pick = (effort: string) => {
    setPicked(effort);
    onPick();
  };
  const rungs = rungsOf(row, marks);
  const spot = rungs.find(({ effort }) => effort === row.sweet);
  const now: Rung =
    rungs.find(({ effort }) => effort === picked) ??
    spot ??
    row.efforts.reduce((top, one) => (one.kept > top.kept ? one : top));
  const { low, top } = range(row);
  const x = ({ effort }: EffortRow) => `${cut(((marks.indexOf(effort) + 0.5) / marks.length) * 100)}%`;
  const y = (kept: number) => cut(50 + (most ? (((low + top) / 2 - kept) / most) * SWING * 100 : 0));
  const step = (event: KeyboardEvent<HTMLElement>) => {
    const way = { ArrowRight: 1, ArrowUp: 1, ArrowLeft: -1, ArrowDown: -1 }[event.key];
    if (!way) return;
    event.preventDefault();
    const next = rungs[rungs.indexOf(now) + way];
    if (!next) return;
    pick(next.effort);
    event.currentTarget.querySelector<HTMLElement>(`[data-effort="${next.effort}"]`)?.focus({ preventScroll: true });
  };
  return (
    <section style={inked(statsInk(row.maker), { gridRow: place })}>
      <div className="pubstats-who">
        <ModelMark maker={row.maker} model={row.model} />
        <span className="pubstats-name">
          <b>
            <Word>{statsModelName(row.model)}</Word>
          </b>
        </span>
      </div>
      <div className="pubstats-rungs" role="radiogroup" aria-label={statsModelName(row.model)} onKeyDown={step}>
        <svg aria-hidden="true">
          {row.efforts.slice(1).map((one, at) => {
            const before = row.efforts[at] ?? one;
            return (
              <line key={one.effort} x1={x(before)} y1={`${y(before.kept)}%`} x2={x(one)} y2={`${y(one.kept)}%`} />
            );
          })}
        </svg>
        {rungs.map((one) => {
          const name = modelEffort(one.effort);
          const kept = one.kept === undefined ? '—' : whole(one.kept);
          const at = row.efforts.findIndex(({ effort }) => effort === one.effort);
          return (
            // biome-ignore lint/a11y/useSemanticElements: a point one can press
            <button
              key={one.effort}
              type="button"
              role="radio"
              aria-checked={one === now}
              aria-label={one === spot ? `${name} ${kept}, ${t('Recommended')}` : `${name} ${kept}`}
              tabIndex={one === now ? 0 : -1}
              data-effort={one.effort}
              data-spot={one === spot ? '' : undefined}
              data-picked={one.effort === picked ? '' : undefined}
              style={
                {
                  gridColumn: marks.indexOf(one.effort) + 1,
                  // Without a figure it stands under the line, which goes on past it.
                  '--y': one.kept === undefined ? 1.1 : y(one.kept) / 100,
                } as CSSProperties
              }
              onClick={() => pick(one.effort)}
            >
              {one.kept !== undefined && <i />}
              <span>
                <Word>{name}</Word>
              </span>
              <small data-under={at >= 0 && isLow(row.efforts, at) ? '' : undefined}>
                <Word>{kept}</Word>
              </small>
            </button>
          );
        })}
      </div>
      <div className="pubstats-costs">
        {costs().map(({ key, name, say }) => {
          const [value, was] = [now[key], spot?.[key]];
          return (
            <p key={key}>
              <span className="sr-only">{name} </span>
              <b>{value === undefined ? '—' : <Word>{say(value)}</Word>}</b>
              {now !== spot && value !== undefined && was !== undefined && <small>{byPercent(value, was)}</small>}
            </p>
          );
        })}
      </div>
    </section>
  );
}

/** Around the rows, between their parts and between the efforts (stats.css), in px. */
const EDGES = { phone: 24, desktop: 32 };
const GAP = 10;
/** The least that a name with its mark needs beside what an effort takes, in px at the usual size of text. */
const NAME = 108;

/** 추천 강도: which effort of a model the server recommends. */
export function SweetPage({ view }: { view: StatsView }) {
  const { figures, filter } = view;
  const { phone, width } = useStatsLayout();
  const rows = sweetsOf(figures, filter);
  const marks = effortsOf(figures);
  const most = Math.max(...sweetsOf(figures).map((row) => range(row).top - range(row).low));
  const across = width - EDGES[phone ? 'phone' : 'desktop'];
  const page = useRef<HTMLDivElement>(null);
  const [, refit] = useReducer((count: number) => count + 1, 0);
  useEffect(() => onTypeChange(refit), []);
  // The costs are as wide as the figures in them: only what is drawn tells what they leave of a row.
  useLayoutEffect(() => {
    const box = page.current;
    const drawn = box?.querySelector<HTMLElement>('.pubstats-costs');
    if (!box || !drawn) return;
    // They are measured beside one another; as high as it stands, the page is not scrolled by that.
    box.style.minHeight = `${box.offsetHeight}px`;
    box.removeAttribute('data-piled');
    const size = Number.parseFloat(window.getComputedStyle(box).fontSize) / 14;
    const room = across - GAP - drawn.offsetWidth;
    box.toggleAttribute('data-lined', room < NAME * size);
    box.toggleAttribute('data-piled', room < 0);
    box.style.minHeight = '';
  });
  if (!rows.length) return nothing(sweetsOf(figures).length > 0);
  return (
    <div className="pubstats-page">
      <div ref={page} className="pubstats-sweet" style={{ '--n': marks.length } as CSSProperties}>
        <div className="pubstats-list-head" style={{ gridRow: `1 / ${rows.length + 2}` }}>
          <p>
            {/* biome-ignore lint/a11y/noNoninteractiveTabindex: it says more once it is reached */}
            <span tabIndex={0} {...told(t('Lines still there 24 hours after they were written'))}>
              {onOneLine(t('Code kept'))}
            </span>
          </p>
          <p className="pubstats-costs">
            {costs().map((one) => (
              <span
                key={one.key}
                // biome-ignore lint/a11y/noNoninteractiveTabindex: it says more once it is reached
                tabIndex={0}
                style={{ '--own': `${Math.max(one.least, penned(one.name, 400))}px` } as CSSProperties}
                {...told(t('For 100 lines that are kept'))}
              >
                {one.name}
              </span>
            ))}
          </p>
        </div>
        {rows.map((row, index) => (
          // biome-ignore lint/suspicious/noArrayIndexKey: a row is its place in the ranking
          <Fragment key={index}>
            <SweetLine key={row.model} row={row} marks={marks} most={most} place={index + 2} onPick={refit} />
          </Fragment>
        ))}
      </div>
    </div>
  );
}
