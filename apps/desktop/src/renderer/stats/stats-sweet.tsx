import { type CSSProperties, Fragment, type KeyboardEvent, useState } from 'react';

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
import { byPercent, duration, limitPercent, onOneLine, points, tokens, whole } from './stats-format';
import { nothing, type StatsView } from './stats-pages';
import { inked, ModelMark, modelEffort, told, useStatsLayout, Word } from './stats-parts';

/** What an effort is told by. */
const facts = (): ReadonlyArray<{ key: EffortFact; name: string; tip: string; say(value: number): string }> => [
  {
    key: 'kept',
    name: onOneLine(t('Code kept')),
    tip: t('Lines still there 24 hours after they were written'),
    say: whole,
  },
  { key: 'limit', name: t('Statistics: Limit'), tip: t('For 100 lines that are kept'), say: limitPercent },
  { key: 'ms', name: t('Statistics: Time'), tip: t('For 100 lines that are kept'), say: duration },
  { key: 'tokens', name: t('Tokens'), tip: t('For 100 lines that are kept'), say: tokens },
];

/** What another effort brings, in points, and what it costs, in per cent. */
function apart(key: EffortFact, from: EffortRow, to: EffortRow): string {
  const [was, now] = [from[key], to[key]];
  if (was === undefined || now === undefined) return '';
  return key === 'kept' ? points(now - was) : byPercent(now, was);
}

const range = ({ efforts }: SweetRow) => {
  const kept = efforts.map((one) => one.kept);
  return { low: Math.min(...kept), top: Math.max(...kept) };
};

/** Over and under the points of a line: a figure, and what is between it and its point. */
const LABELS = 84;
/** Its figure stands under a point the line comes down to, where it runs above it. */
const isLow = (efforts: readonly EffortRow[], at: number) => {
  const kept = efforts[at]?.kept ?? 0;
  const beside = [efforts[at - 1], efforts[at + 1]].flatMap((one) => one?.kept ?? []);
  return beside.every((one) => one >= kept) && beside.some((one) => one > kept);
};

/** A model's efforts as the points of a line, each at the place it has in every row; the recommended one has a ring, and one
 *  that is pressed. The figures are those of the one its name says: the recommended one, or without any the one that keeps
 *  the most, until another is pressed. One that is recommended and has no figures in these days stands there by its name
 *  alone. */
function SweetLine({
  row,
  marks,
  stacked,
  high,
  point,
}: {
  row: SweetRow;
  marks: readonly string[];
  stacked: boolean;
  high: number;
  point: number;
}) {
  const [picked, setPicked] = useState<string | null>(null);
  const pointOf = (wanted: string | null | undefined) => row.efforts.find(({ effort }) => effort === wanted);
  const spot = pointOf(row.sweet);
  const best = row.efforts.reduce((top, one) => (one.kept > top.kept ? one : top));
  const named = pointOf(picked)?.effort ?? row.sweet ?? best.effort;
  const now = pointOf(named);
  /** Where the keys begin. */
  const reached = now ?? best;
  const { low, top } = range(row);
  const x = ({ effort }: EffortRow) => `${cut(((marks.indexOf(effort) + 0.5) / marks.length) * 100)}%`;
  const y = ({ kept }: EffortRow) => cut(high / 2 + ((low + top) / 2 - kept) * point);
  const step = (event: KeyboardEvent<HTMLElement>) => {
    const way = { ArrowRight: 1, ArrowUp: 1, ArrowLeft: -1, ArrowDown: -1 }[event.key];
    if (!way) return;
    event.preventDefault();
    const next = row.efforts[row.efforts.indexOf(reached) + way];
    if (!next) return;
    setPicked(next.effort);
    event.currentTarget.querySelector<HTMLElement>(`[data-effort="${next.effort}"]`)?.focus({ preventScroll: true });
  };
  return (
    <section style={inked(statsInk(row.maker))}>
      <div className="pubstats-who">
        <ModelMark maker={row.maker} model={row.model} />
        <span className="pubstats-name">
          <b>
            <Word>{statsModelName(row.model)}</Word>
          </b>
          <span>
            <Word>{modelEffort(named)}</Word>
          </span>
        </span>
        {row.sweet && !spot && (
          <small className="pubstats-verdict">
            <Word>{named === row.sweet ? t('Recommended') : `${t('Recommended')} ${modelEffort(row.sweet)}`}</Word>
          </small>
        )}
      </div>
      <div
        className="pubstats-rungs"
        role="radiogroup"
        aria-label={statsModelName(row.model)}
        style={{ height: high }}
        onKeyDown={step}
      >
        <svg width="100%" height={high} aria-hidden="true">
          {row.efforts.slice(1).map((one, at) => {
            const before = row.efforts[at] ?? one;
            return <line key={one.effort} x1={x(before)} y1={y(before)} x2={x(one)} y2={y(one)} />;
          })}
        </svg>
        {row.efforts.map((one, at) => (
          // biome-ignore lint/a11y/useSemanticElements: a point one can press
          <button
            key={one.effort}
            type="button"
            role="radio"
            aria-checked={one === now}
            aria-label={`${modelEffort(one.effort)} ${whole(one.kept)}`}
            tabIndex={one === reached ? 0 : -1}
            data-effort={one.effort}
            data-spot={one === spot ? '' : undefined}
            data-picked={one.effort === picked ? '' : undefined}
            style={{ gridColumn: marks.indexOf(one.effort) + 1, '--y': `${y(one)}px` } as CSSProperties}
            onClick={() => setPicked(one.effort)}
          >
            <i />
            <span data-under={isLow(row.efforts, at) ? '' : undefined}>{whole(one.kept)}</span>
          </button>
        ))}
      </div>
      <div className="pubstats-four">
        {facts().map(({ key, name, tip, say }) => {
          const value = now?.[key];
          return (
            <p key={key}>
              {stacked && <small {...told(tip)}>{name}</small>}
              <b>{value === undefined ? '—' : <Word>{say(value)}</Word>}</b>
              {spot && now && now !== spot && <small>{apart(key, spot, now)}</small>}
            </p>
          );
        })}
      </div>
    </section>
  );
}

/** What of the page is no efforts where all stand beside each other (stats.css), and the least that the name of one needs. */
const BESIDE = 470;
const LEAST_MARK = 40;

/** 추천 강도: which effort of a model the server recommends. */
export function SweetPage({ view }: { view: StatsView }) {
  const { figures, filter } = view;
  const { tight, width } = useStatsLayout();
  const rows = sweetsOf(figures, filter);
  if (!rows.length) return nothing(sweetsOf(figures).length > 0);
  const marks = effortsOf(figures);
  const stacked = tight || width - BESIDE < marks.length * LEAST_MARK;
  const high = stacked ? 128 : 140;
  // A point of kept code is as high in every row, whichever models are chosen.
  const most = Math.max(...sweetsOf(figures).map((row) => range(row).top - range(row).low));
  const point = most ? (high - LABELS) / most : 0;
  return (
    <div className="pubstats-page">
      <div
        className="pubstats-sweet"
        data-stacked={stacked ? '' : undefined}
        style={{ '--n': marks.length } as CSSProperties}
      >
        <div className="pubstats-list-head">
          <p className="pubstats-marks" aria-hidden="true">
            {marks.map((effort) => (
              <span key={effort}>{modelEffort(effort)}</span>
            ))}
          </p>
          {!stacked && (
            <p className="pubstats-four-names">
              {facts().map(({ key, name, tip }) => (
                // biome-ignore lint/a11y/noNoninteractiveTabindex: it says more once it is reached
                <span key={key} tabIndex={0} {...told(tip)}>
                  {name}
                </span>
              ))}
            </p>
          )}
        </div>
        {rows.map((row, index) => (
          // biome-ignore lint/suspicious/noArrayIndexKey: a row is its place in the ranking
          <Fragment key={index}>
            <SweetLine key={row.model} row={row} marks={marks} stacked={stacked} high={high} point={point} />
          </Fragment>
        ))}
      </div>
    </div>
  );
}
