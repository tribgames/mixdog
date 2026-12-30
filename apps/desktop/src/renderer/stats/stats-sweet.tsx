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

/** A model's efforts beside each other, each with the code it keeps, the recommended one filled; then what that one takes,
 *  or without any the one that keeps the most, until another is pressed: that one is told against the recommended one. */
function SweetLine({
  row,
  marks,
  place,
  onPick,
}: {
  row: SweetRow;
  marks: readonly string[];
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
        {rungs.map((one) => {
          const name = modelEffort(one.effort);
          const kept = one.kept === undefined ? '—' : whole(one.kept);
          return (
            // biome-ignore lint/a11y/useSemanticElements: an effort one can press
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
              style={{ gridColumn: marks.indexOf(one.effort) + 1 }}
              onClick={() => pick(one.effort)}
            >
              <span>
                <Word>{name}</Word>
              </span>
              <small>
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
const RUNG_GAP = 2;
/** The least that a name with its mark needs beside its efforts, and with them under it, in px at the usual size of text. */
const NAME = 152;
const NAME_ABOVE = 108;
/** So many px at the usual size of text, as the text is sized. */
const sized = (px: number) => `calc(${px}px * var(--mx-content-scale, 1))`;

/** 추천 강도: which effort of a model the server recommends. */
export function SweetPage({ view }: { view: StatsView }) {
  const { figures, filter } = view;
  const { phone, width } = useStatsLayout();
  const rows = sweetsOf(figures, filter);
  const marks = effortsOf(figures);
  const wide = marks.map((effort) => Math.max(40, Math.ceil((penned(modelEffort(effort), 600) * 13) / 12) + 8));
  const least = wide.reduce((sum, one) => sum + one + RUNG_GAP, -RUNG_GAP);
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
    box.toggleAttribute('data-stacked', room < GAP + (NAME + least) * size);
    box.toggleAttribute('data-lined', room < NAME_ABOVE * size);
    box.toggleAttribute('data-wrapped', across < least * size);
    box.toggleAttribute('data-piled', room < 0);
    box.style.minHeight = '';
  });
  if (!rows.length) return nothing(sweetsOf(figures).length > 0);
  const style = {
    '--rungs': wide.map((one) => `minmax(${sized(one)},1fr)`).join(' '),
    '--cols': `minmax(${sized(NAME)},1fr) minmax(${sized(least)},${sized(Math.max(least, marks.length * 60))})`,
  } as CSSProperties;
  return (
    <div className="pubstats-page">
      <div ref={page} className="pubstats-sweet" style={style}>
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
            <SweetLine key={row.model} row={row} marks={marks} place={index + 2} onPick={refit} />
          </Fragment>
        ))}
      </div>
    </div>
  );
}
