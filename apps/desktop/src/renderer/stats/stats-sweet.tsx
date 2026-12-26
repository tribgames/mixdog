import { type CSSProperties, type KeyboardEvent, useState } from 'react';

import { t } from '../i18n';
import { formatTurnDuration } from '../text-format';
import { cut } from './stats-charts';
import { type EffortRow, effortsOf, statsInk, statsModelName, type SweetRow, sweetsOf } from './stats-figures';
import { nothing, type StatsView, thousands, whole } from './stats-pages';
import { hinted, inked, ModelMark, modelEffort, useStatsLayout, Word } from './stats-parts';

type EffortFact = Exclude<keyof EffortRow, 'effort'>;

const facts = (): ReadonlyArray<{ key: EffortFact; name: string; tip: string; say(value: number): string }> => [
  { key: 'kept', name: t('Code kept'), tip: t('Lines still in git after 7 days'), say: whole },
  {
    key: 'limit',
    name: t('Statistics: Limit'),
    tip: t('Per 100 kept lines'),
    say: (value) => `${value < 1 ? value.toFixed(2) : Number(value.toPrecision(3))}%`,
  },
  {
    key: 'ms',
    name: t('Statistics: Time'),
    tip: t('Per 100 kept lines'),
    say: (value) => formatTurnDuration(value) || formatTurnDuration(1000),
  },
  { key: 'tokens', name: t('Tokens'), tip: t('Per 100 kept lines'), say: thousands },
];

/** What another effort brings, in points, and what it costs, in per cent. */
function apart(key: EffortFact, from: EffortRow, to: EffortRow): string {
  const [was, now] = [from[key], to[key]];
  if (!was || now === undefined) return '';
  const by = key === 'kept' ? now - was : (now / was - 1) * 100;
  const far = key === 'kept' ? `${Math.abs(by).toFixed(1)}%p` : `${Math.round(Math.abs(by))}%`;
  return `${by < 0 ? '−' : '+'}${far}`;
}

const range = ({ efforts }: SweetRow) => {
  const kept = efforts.map((one) => one.kept);
  return { low: Math.min(...kept), top: Math.max(...kept) };
};

/** A model's efforts as the points of a line, each at the place it has in every row; the one that is worth it is full. */
function SweetLine({
  row,
  marks,
  high,
  point,
}: {
  row: SweetRow;
  marks: readonly string[];
  high: number;
  point: number;
}) {
  const spot = row.efforts.find(({ effort }) => effort === row.sweet);
  const [picked, setPicked] = useState<string | null>(null);
  const best = row.efforts.reduce((top, one) => (one.kept > top.kept ? one : top));
  const now = row.efforts.find(({ effort }) => effort === picked) ?? spot ?? best;
  const { low, top } = range(row);
  const y = (kept: number) => cut(high / 2 + ((low + top) / 2 - kept) * point);
  const step = (event: KeyboardEvent<HTMLElement>) => {
    const way = { ArrowRight: 1, ArrowUp: 1, ArrowLeft: -1, ArrowDown: -1 }[event.key];
    if (!way) return;
    event.preventDefault();
    const next = row.efforts[row.efforts.indexOf(now) + way];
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
          {row.sweet === null ? (
            <small>
              <Word>{t('About equal')}</Word>
            </small>
          ) : (
            <span>
              <Word>{modelEffort(now.effort)}</Word>
            </span>
          )}
        </span>
      </div>
      <div
        className="pubstats-rungs"
        role="radiogroup"
        aria-label={statsModelName(row.model)}
        style={{ height: high }}
        onKeyDown={step}
      >
        <svg
          width="100%"
          height={high}
          viewBox={`0 0 ${marks.length * 100} ${high}`}
          preserveAspectRatio="none"
          aria-hidden="true"
        >
          <path
            vectorEffect="non-scaling-stroke"
            d={`M${row.efforts.map(({ effort, kept }) => `${marks.indexOf(effort) * 100 + 50} ${y(kept)}`).join('L')}`}
          />
        </svg>
        {row.efforts.map((one) => (
          // biome-ignore lint/a11y/useSemanticElements: a point one can press
          <button
            key={one.effort}
            type="button"
            role="radio"
            aria-checked={one === now}
            aria-label={`${modelEffort(one.effort)} ${whole(one.kept)}`}
            tabIndex={one === now ? 0 : -1}
            data-effort={one.effort}
            data-spot={one === spot ? '' : undefined}
            style={{ gridColumn: marks.indexOf(one.effort) + 1, '--y': `${y(one.kept)}px` } as CSSProperties}
            onClick={() => setPicked(one.effort)}
          >
            <i />
          </button>
        ))}
      </div>
      <div className="pubstats-four">
        {facts().map(({ key, say }) => {
          const value = now[key];
          return (
            <p key={key}>
              <b>{value === undefined ? '—' : <Word>{say(value)}</Word>}</b>
              {spot && now !== spot && <small>{apart(key, spot, now)}</small>}
            </p>
          );
        })}
      </div>
    </section>
  );
}

/** 스윗스팟: which effort of a model is worth it. */
export function SweetPage({ view }: { view: StatsView }) {
  const { figures, filter } = view;
  const { tight } = useStatsLayout();
  const rows = sweetsOf(figures, filter);
  if (!rows.length) return nothing(view);
  const marks = effortsOf(figures);
  const high = tight ? 68 : 84;
  // A point of kept code is as high in every row, whichever models are chosen.
  const most = Math.max(...sweetsOf(figures).map((row) => range(row).top - range(row).low));
  const point = most ? (high - 28) / most : 0;
  return (
    <div className="pubstats-page">
      <div className="pubstats-sweet" style={{ '--n': marks.length } as CSSProperties}>
        <div className="pubstats-list-head">
          <p className="pubstats-marks" aria-hidden="true">
            {marks.map((effort) => (
              <span key={effort}>{modelEffort(effort)}</span>
            ))}
          </p>
          <p className="pubstats-four-names">
            {facts().map(({ key, name, tip }) => (
              // biome-ignore lint/a11y/noNoninteractiveTabindex: it says more once it is reached
              <span key={key} className="pubstats-hint" tabIndex={0} {...hinted(tip)}>
                {name}
              </span>
            ))}
          </p>
        </div>
        {rows.map((row) => (
          <SweetLine key={row.model} row={row} marks={marks} high={high} point={point} />
        ))}
      </div>
    </div>
  );
}
