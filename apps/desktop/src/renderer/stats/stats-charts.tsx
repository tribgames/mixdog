import { t } from '../i18n';
import { ProviderIcon } from '../provider-display';
import { type PlanGroup, planName, subscriptionOf } from './stats-figures';
import { percent } from './stats-format';
import { Big, inked, useStatsLayout, Word } from './stats-parts';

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

/** How much of the ink a plan's band has, and the mark at its end; the largest plan comes first. */
const BAND_TONES = [0.42, 0.31, 0.23, 0.16];
const MARK_TONES = [1, 0.8, 0.6, 0.45];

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

/** What a provider's line needs, and a plan's. */
const LEAST_PART = 28;
const LEAST_LINE = 22;
/** As thin as a plan's band may get. */
const LEAST_BAND = 4;

/** From this height on a provider's share stands large beneath its name. */
const TALL_PART = 60;

/** All subscriptions as one bar cut by provider, the plans run out of it to their names. It fills `high`, whoever there
 *  is, and grows beyond where the lines need more. */
export function PlanFlow({ groups, high: room }: { groups: readonly PlanGroup[]; high: number }) {
  const { phone, small, tight, width } = useStatsLayout();
  const wide = width - (phone ? 24 : 32);
  const [left, end] = small ? [102, wide - 112] : phone ? [124, 206] : tight ? [130, 238] : [152, 404];
  const thick = 14;
  const gap = 4;
  const space = 8;
  const start = left + thick;
  const mid = start + 8;
  const half = (mid + end) / 2;
  const count = groups.reduce((all, { plans }) => all + plans.length, 0);
  const between = groups.length - 1;
  const high = Math.max(room, count * LEAST_LINE + space * between);
  const talls = heights(
    groups.map(({ share }) => share),
    high - gap * between,
    LEAST_PART
  );
  const slots = heights(
    groups.flatMap(({ plans }) => plans.map(({ share }) => share)),
    high - space * between,
    LEAST_LINE
  );
  let top = 0;
  let line = 0;
  let next = 0;
  const parts = groups.map((group, at) => {
    const from = top;
    const tall = talls[at] ?? 0;
    const bands = heights(
      group.plans.map(({ share }) => share),
      tall,
      LEAST_BAND
    );
    let y = top;
    const ways = group.plans.map((plan, index) => {
      const row = line;
      const slot = slots[next++] ?? LEAST_LINE;
      const y0 = y + (index ? 0.75 : 0);
      y += bands[index] ?? 0;
      line += slot;
      const y1 = Math.max(y0 + 1, y - (index < group.plans.length - 1 ? 0.75 : 0));
      const [r0, r1] = [row + 2, row + slot - 2];
      const way = `M${start} ${cut(y0)}H${mid}C${half} ${cut(y0)} ${half} ${cut(r0)} ${end} ${cut(r0)}V${cut(r1)}C${half} ${cut(r1)} ${half} ${cut(y1)} ${mid} ${cut(y1)}H${start}Z`;
      const tone = Math.min(index, BAND_TONES.length - 1);
      return { ...plan, way, row, slot, band: BAND_TONES[tone], mark: MARK_TONES[tone] };
    });
    top += tall + gap;
    line += space;
    return { ...group, ...subscriptionOf(group.provider), from, tall, ways };
  });
  return (
    <div className="pubstats-frame pubstats-flow">
      <div style={{ height: cut(high) }}>
        <svg width={wide} height={cut(high)} aria-hidden="true">
          {parts.map(({ provider, ink, from, tall, ways }) => (
            <g key={provider} style={inked(ink)}>
              <rect x={left} y={cut(from)} width={thick} height={cut(tall)} rx="3" />
              {ways.map(({ tier, way, row, slot, band, mark }) => (
                <g key={tier}>
                  <path d={way} fillOpacity={band} />
                  <rect x={end} y={cut(row + 2)} width="3" height={cut(slot - 4)} rx="1.5" fillOpacity={mark} />
                </g>
              ))}
            </g>
          ))}
        </svg>
        <ul style={{ width: left - (tight ? 7 : 12) }}>
          {parts.map(({ provider, name, icon, share, from, tall }) => {
            const low = tall < TALL_PART;
            return (
              <li key={provider} data-low={low ? '' : undefined} style={{ top: cut(from + tall / 2) }}>
                <span>
                  {icon && !(tight && low) && <ProviderIcon provider={icon} width={16} height={16} />}
                  {!icon && !tight && <i aria-hidden="true" />}
                  <span>
                    <Word>{name}</Word>
                  </span>
                </span>
                {low ? (
                  <b>
                    <Word>{percent(share)}</Word>
                  </b>
                ) : (
                  <Big>{percent(share)}</Big>
                )}
              </li>
            );
          })}
        </ul>
        <ol>
          {parts.flatMap(({ provider, ways }) =>
            ways.map(({ tier, share, row, slot }) => (
              <li
                key={`${provider} ${tier}`}
                style={{ top: cut(row), height: cut(slot), left: end + (phone ? 10 : 12) }}
              >
                <span>
                  <Word>{planName(tier) || t('Unknown plan')}</Word>
                </span>
                <b>
                  <Word>{percent(share)}</Word>
                </b>
              </li>
            ))
          )}
        </ol>
      </div>
    </div>
  );
}
