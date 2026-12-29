import { ProviderIcon } from '../provider-display';
import { type PlanGroup, planName, subscriptionOf } from './stats-figures';
import { sharePercent } from './stats-format';
import { inked, useStatsLayout, Word } from './stats-parts';

export const cut = (value: number) => Math.round(value * 10) / 10;

/** The grounds under the lines, once for the whole window. */
export function ChartGrounds() {
  return (
    <svg className="pubstats-grounds" width="0" height="0" aria-hidden="true">
      <defs>
        <linearGradient id="pubstats-ground" x1="0" y1="0" x2="0" y2="1">
          <stop offset="0" stopColor="var(--mx-text)" stopOpacity=".16" />
          <stop offset="1" stopColor="var(--mx-text)" stopOpacity="0" />
        </linearGradient>
      </defs>
    </svg>
  );
}

/** A course as a line over its own soft ground; a day that was held back is passed over. */
export function Spark({ course, wide, high }: { course?: ReadonlyArray<number | null>; wide: number; high: number }) {
  const days = (course ?? []).flatMap((value, at) => (value === null ? [] : [{ value, at }]));
  if (!course || days.length < 2) return null;
  const values = days.map(({ value }) => value);
  const low = Math.min(...values);
  const top = Math.max(...values);
  const span = Math.max(top - low, top * 0.25, 0.01);
  const x = (at: number) => cut((at / (course.length - 1)) * (wide - 4) + 2);
  const y = (value: number) => cut(high - 5 - ((value - (top + low - span) / 2) / span) * (high - 9));
  const line = days.map(({ value, at }) => `${x(at)} ${y(value)}`).join('L');
  return (
    <svg width={wide} height={high} viewBox={`0 0 ${wide} ${high}`} aria-hidden="true">
      <path
        fill="url(#pubstats-ground)"
        d={`M${line}L${x(days.at(-1)?.at ?? 0)} ${high}L${x(days[0]?.at ?? 0)} ${high}Z`}
      />
      <path className="pubstats-spark-line" d={`M${line}`} />
    </svg>
  );
}

/** How many carry something, and within it how many used it. */
export function Rod({ on, used }: { on: number; used: number }) {
  return (
    <span className="pubstats-rod" aria-hidden="true">
      <i style={{ width: `${on}%` }} />
      <i className="is-used" style={{ width: `${used}%` }} />
    </span>
  );
}

/** How much of the ink a provider's plans have, the largest first; the block has as much as the first, and at the page's
 *  edge all have the same. */
const TONES = [0.5, 0.36, 0.26, 0.18];
const EDGE_TONE = 0.07;

/** `parts` as heights that fill `total`: in proportion, but none below `wanted`, or below what each has if all are
 *  alike; so they are where all are nothing. */
export function heights(given: readonly number[], total: number, wanted: number): number[] {
  const parts = given.some((part) => part > 0) ? given : given.map(() => 1);
  const least = Math.min(wanted, total / parts.length);
  const raised = new Set<number>();
  for (;;) {
    const room = total - raised.size * least;
    const all = parts.reduce((sum, part, index) => (raised.has(index) ? sum : sum + part), 0);
    const low = parts.flatMap((part, index) => (!raised.has(index) && (part / all) * room < least ? [index] : []));
    if (!low.length) return parts.map((part, index) => (raised.has(index) ? least : (part / all) * room));
    for (const index of low) raised.add(index);
  }
}

/** What a provider's block needs, and a plan's row: where it is tight, for a name on two lines. */
const LEAST_BLOCK = 28;
const LEAST_ROW = { full: 26, tight: 28 };
/** Below this the page scrolls sideways. */
const LEAST_WIDE = 286;
/** As thin as a plan's band may get where it leaves the block. */
const LEAST_BAND = 4;
/** Between two blocks, between the rows of one provider, and between those of two. */
const BLOCK_GAP = 5;
const ROW_GAP = 3;
const GROUP_GAP = 12;

/** `parts` as heights that fill `total`: in proportion where the smallest has `least` so, else as much more alike as it
 *  takes to give it that. */
function evened(given: readonly number[], total: number, least: number): number[] {
  const parts = given.some((part) => part > 0) ? given : given.map(() => 1);
  const all = parts.reduce((sum, part) => sum + part, 0);
  const smallest = Math.min(...parts) / all;
  const short = least - total * smallest;
  const same = short > 0 ? Math.min(total / parts.length, short / (1 - parts.length * smallest)) : 0;
  return parts.map((part) => same + ((total - same * parts.length) * part) / all);
}

/** All subscriptions as blocks, a provider each and as high as its share; its plans run out of it as rows to the page's
 *  edge. Few plans fill `room` by their shares; the more there are, the more alike their rows, and those it has no room
 *  for make the drawing higher. */
export function PlanFlow({ groups, high: room }: { groups: readonly PlanGroup[]; high: number }) {
  const { phone, tight, width } = useStatsLayout();
  const wide = Math.max(width, LEAST_WIDE);
  const narrow = wide < 360;
  const left = narrow ? 122 : tight ? 134 : 186;
  // The rest has the longest name beside its share: on one line, or where it is tight on two.
  const end = Math.min(phone ? 206 : 420, wide - (narrow ? 140 : tight ? 162 : 210));
  const least = tight ? LEAST_ROW.tight : LEAST_ROW.full;
  const start = left + 1;
  const mid = left + (tight ? 10 : 14);
  const half = (mid + end) / 2;
  const count = groups.reduce((all, { plans }) => all + plans.length, 0);
  const planned = groups.filter(({ plans }) => plans.length).length;
  const gaps = (count - planned) * ROW_GAP + Math.max(0, planned - 1) * GROUP_GAP;
  const high = Math.max(room, count * least + gaps);
  const talls = heights(
    groups.map(({ share }) => share),
    high - BLOCK_GAP * (groups.length - 1),
    LEAST_BLOCK
  );
  const slots = evened(
    groups.flatMap(({ plans }) => plans.map(({ share }) => share)),
    high - gaps,
    least
  );
  let top = 0;
  let line = 0;
  let next = 0;
  const parts = groups.map((group, at) => {
    const tall = talls[at] ?? 0;
    const from = Math.round(top);
    const to = Math.round(top + tall);
    const bands = heights(
      group.plans.map(({ share }) => share),
      to - from,
      LEAST_BAND
    );
    let y = from;
    const rows = group.plans.map((plan, index) => {
      const y0 = y + (index ? 0.75 : 0);
      y += bands[index] ?? 0;
      const y1 = Math.max(y0 + 1, y - (index < group.plans.length - 1 ? 0.75 : 0));
      const r0 = Math.round(line);
      line += slots[next++] ?? least;
      const r1 = Math.round(line);
      line += ROW_GAP;
      const way = `M${start} ${cut(y0)}H${mid}C${half} ${cut(y0)} ${half} ${r0} ${end} ${r0}H${wide - 5}a5 5 0 0 1 5 5V${r1 - 5}a5 5 0 0 1 -5 5H${end}C${half} ${r1} ${half} ${cut(y1)} ${mid} ${cut(y1)}H${start}Z`;
      return { ...plan, way, r0, r1, tone: TONES[index] ?? TONES.at(-1), fade: `pubstats-plan-${at}-${index}` };
    });
    top += tall + BLOCK_GAP;
    if (rows.length) line += GROUP_GAP - ROW_GAP;
    return { ...group, ...subscriptionOf(group.provider), from, to, rows };
  });
  return (
    <div className="pubstats-flow" data-narrow={narrow ? '' : undefined} style={{ width: wide, height: high }}>
      <svg width={wide} height={high} aria-hidden="true">
        {parts.map(({ provider, ink, from, to, rows }) => (
          <g key={provider} style={inked(ink)}>
            <path
              fill="var(--ink)"
              fillOpacity={TONES[0]}
              d={`M6 ${from}H${left}V${to}H6a6 6 0 0 1 -6 -6V${from + 6}a6 6 0 0 1 6 -6Z`}
            />
            {rows.map(({ tier, way, tone, fade }) => (
              <g key={tier}>
                <linearGradient id={fade} gradientUnits="userSpaceOnUse" x1={end} x2={wide} y1="0" y2="0">
                  <stop offset="0" stopColor="var(--ink)" stopOpacity={tone} />
                  <stop offset="1" stopColor="var(--ink)" stopOpacity={EDGE_TONE} />
                </linearGradient>
                <path fill={`url(#${fade})`} d={way} />
              </g>
            ))}
          </g>
        ))}
      </svg>
      <ul style={{ width: left }}>
        {parts.map(({ provider, name, icon, share, from, to }) => {
          const low = to - from < (tight ? 60 : 76);
          return (
            <li key={provider} data-low={low ? '' : undefined} style={{ top: from, height: to - from }}>
              <span>
                {icon && !narrow && !(tight && low) && <ProviderIcon provider={icon} width={18} height={18} />}
                <span>
                  <Word>{name}</Word>
                </span>
              </span>
              <b>
                <Word>{sharePercent(share)}</Word>
              </b>
            </li>
          );
        })}
      </ul>
      <ol>
        {parts.flatMap(({ provider, rows }) =>
          rows.map(({ tier, share, r0, r1 }) => (
            <li key={`${provider} ${tier}`} style={{ top: r0, height: r1 - r0, left: end }}>
              <span>
                <Word>{planName(tier)}</Word>
              </span>
              <b>
                <Word>{sharePercent(share)}</Word>
              </b>
            </li>
          ))
        )}
      </ol>
    </div>
  );
}
