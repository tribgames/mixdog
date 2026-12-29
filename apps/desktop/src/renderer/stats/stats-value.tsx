import { ChevronRight } from 'lucide-react';
import { type CSSProperties, Fragment, type ReactNode, useContext, useLayoutEffect, useRef, useState } from 'react';

import { t } from '../i18n';
import { ProviderIcon } from '../provider-display';
import { cut } from './stats-charts';
import { CurveChart, PointCard, type PointedRow, spanOf, stepOf } from './stats-curves';
import {
  figureOn,
  planCurve,
  planName,
  type PlanValue,
  type StatsFigures,
  subscriptionOf,
  valuesOf,
} from './stats-figures';
import { dollars, spanName, times } from './stats-format';
import type { StatsView } from './stats-pages';
import { Big, inked, NoFigures, ScrollerContext, useStatsLayout, Word } from './stats-parts';

const WEEKS_A_MONTH = 4.35;
/** An amount with the words its language puts before or after it. */
function per(words: (amount: string) => string, usd: number) {
  const [before = '', after = ''] = words('|').split('|');
  return { before: before.trim(), figure: dollars(usd), after: after.trim() };
}

/** A plan with its factor, and what its full limit is worth in a week and in a month; `factor`: that of a day. */
export function worthRow({ tier, usd, worth, factor: own }: PlanValue, factor = own): PointedRow {
  const month = own ? (worth * factor) / own : worth;
  return {
    id: tier,
    name: planName(tier),
    note: dollars(usd),
    says: [
      times(factor),
      per((amount) => t('{{amount}} a week', { amount }), Math.round(month / WEEKS_A_MONTH)),
      per((amount) => t('{{amount}} a month', { amount }), Math.round(month)),
    ],
  };
}

export interface OpenedValue {
  provider: string;
  tier?: string;
  /** Pressed with a finger, which points at nothing: the last day's figures show at once. */
  touched?: boolean;
}

/** Of the lists beneath the columns, each with room above and below it (stats.css). */
const LIST_LINE = 44;
const LIST_ROOM = 16;
/** A tile is no wider than on a line of so many, and its list has room for so many plans: another provider or plan more moves
 *  nothing. */
const LEAST_ACROSS = 4;
const LEAST_PLANS = 4;

/** 효율: a tile for each provider, what its best plan gives as a column, its plans beneath. */
export function ValuePage({ figures, onOpen }: { figures: StatsFigures; onOpen(opened: OpenedValue): void }) {
  const { phone, tight, width, height } = useStatsLayout();
  const scroller = useContext(ScrollerContext);
  const page = useRef<HTMLDivElement>(null);
  const [door, setDoor] = useState<HTMLElement | null>(null);
  const all = valuesOf(figures);
  if (!all.length) return <NoFigures />;
  const mostAcross = phone ? 2 : tight ? 3 : 5;
  const stacked = tight || all.length > mostAcross;
  const across = stacked ? mostAcross : Math.max(all.length, LEAST_ACROSS);
  const most = all[0]?.plans[0]?.factor || 1;
  const lines = Math.max(LEAST_PLANS, ...all.map(({ plans }) => plans.length));
  const gap = phone ? 8 : 12;
  const wide = cut((width - gap * (across - 1)) / across - 0.05);
  // On lines below one another each has the height of the highest column.
  const tall = phone ? 160 : tight ? 200 : Math.max(120, height - 32 - 286);
  const doorOf = (target: EventTarget) => (target as Element).closest<HTMLElement>('[data-open]');
  const opener = (provider: string, tier: string | undefined, children: ReactNode, className?: string) => (
    <button
      type="button"
      className={className}
      data-open={provider}
      data-tier={tier}
      onClick={({ nativeEvent }) =>
        onOpen({ provider, tier, touched: (nativeEvent as globalThis.PointerEvent).pointerType === 'touch' })
      }
    >
      {children}
    </button>
  );
  const pointed = door && all.find(({ provider }) => provider === door.dataset.open);
  const place = (card: HTMLElement) => {
    const field = page.current?.getBoundingClientRect();
    const section = door?.closest('section')?.getBoundingClientRect();
    if (!field || !section || !door) return { left: 0, top: 0 };
    const after = section.right - field.left + 8;
    const before = section.left - field.left - 8 - card.offsetWidth;
    const left = after + card.offsetWidth > field.width ? before : after;
    const from = (door.querySelector('.pubstats-column') ?? door).getBoundingClientRect().top;
    const foot = scroller?.box.current?.getBoundingClientRect().bottom ?? field.bottom;
    return {
      left: Math.max(0, Math.min(field.width - card.offsetWidth, left)),
      top: Math.min(from, foot - card.offsetHeight - 12) - field.top,
    };
  };
  return (
    <div className={stacked ? 'pubstats-page' : 'pubstats-page is-full'}>
      {/* biome-ignore lint/a11y/noStaticElementInteractions: only follows what one points at among its buttons */}
      <div
        ref={page}
        className="pubstats-worth"
        data-stacked={stacked ? '' : undefined}
        style={{ '--n': across, '--w': `${wide}px` } as CSSProperties}
        onPointerOver={({ target, pointerType }) => {
          if (pointerType !== 'touch') setDoor(doorOf(target));
        }}
        onPointerLeave={() => setDoor(null)}
        onFocus={({ target }) => {
          if (document.documentElement.dataset.mxInput === 'keyboard') setDoor(doorOf(target));
        }}
        onBlur={() => setDoor(null)}
      >
        {all.map(({ provider, plans }, index) => {
          const { name, icon, ink } = subscriptionOf(provider);
          const [best] = plans;
          return (
            best && (
              <section
                // biome-ignore lint/suspicious/noArrayIndexKey: a tile is its place in the ranking
                key={index}
                style={inked(ink, { '--tall': `${tall}px`, '--list': `${lines * LIST_LINE + LIST_ROOM}px` })}
              >
                {/* Over a column of another height its figure is another one. */}
                <Fragment key={`${provider} ${best.factor} ${most}`}>
                  {opener(
                    provider,
                    undefined,
                    <>
                      <span className="pubstats-worth-name">
                        {icon && <ProviderIcon provider={icon} width={16} height={16} />}
                        <span>
                          <Word>{name}</Word>
                        </span>
                        <ChevronRight size={14} strokeWidth={1.5} aria-hidden="true" />
                      </span>
                      <span className="pubstats-worth-top">
                        <Big>{times(best.factor)}</Big>
                        <i
                          className="pubstats-column pubstats-whole"
                          style={{ '--h': (best.factor / most).toFixed(4) } as CSSProperties}
                        />
                      </span>
                    </>,
                    'pubstats-worth-open'
                  )}
                  <ul>
                    {plans.map((plan, place) => (
                      // biome-ignore lint/suspicious/noArrayIndexKey: a plan is its place in the ranking
                      <li key={place} data-best={plan === best ? '' : undefined}>
                        {opener(
                          provider,
                          plan.tier,
                          <>
                            <span>
                              <Word>{planName(plan.tier)}</Word>
                            </span>
                            <small>
                              <Word>{dollars(plan.usd)}</Word>
                            </small>
                            {/* That of the best stands over the column. */}
                            {plan !== best && (
                              <b>
                                <Word>{times(plan.factor)}</Word>
                              </b>
                            )}
                          </>
                        )}
                      </li>
                    ))}
                  </ul>
                </Fragment>
              </section>
            )
          );
        })}
        {pointed && (
          <PointCard
            title={spanName(figures)}
            rows={pointed.plans.map((plan) => worthRow(plan))}
            front={door?.dataset.tier ?? pointed.plans[0]?.tier}
            place={place}
          />
        )}
      </div>
    </div>
  );
}

interface Probe {
  provider: string;
  day: number;
}

/** Of the plans of a provider the one in front has its colour, `ink`, and the others these, one after the other. */
const otherInks = (ink: string) => [
  'var(--mx-text-muted)',
  `color-mix(in oklab, ${ink} 58%, var(--mx-popup-bg))`,
  'color-mix(in oklab, var(--mx-text-muted) 52%, var(--mx-popup-bg))',
  `color-mix(in oklab, ${ink} 34%, var(--mx-popup-bg))`,
];

/** 효율 추이: a chart per provider. */
export function ValueTrendPage({
  view: { figures },
  opened,
}: {
  view: StatsView;
  /** Pressed among the columns: the page stands at that provider, with the plan in front. */
  opened: OpenedValue | null;
}) {
  const page = useRef<HTMLDivElement>(null);
  const scroller = useContext(ScrollerContext);
  const { phone } = useStatsLayout();
  const [fronts, setFronts] = useState<ReadonlyMap<string, string>>(
    () => new Map(opened?.tier ? [[opened.provider, opened.tier]] : [])
  );
  const [probe, setProbe] = useState<Probe | null>(() =>
    opened?.touched ? { provider: opened.provider, day: 0 } : null
  );
  // biome-ignore lint/correctness/useExhaustiveDependencies: where one comes from counts once, as the page opens
  useLayoutEffect(() => {
    const box = scroller?.box.current;
    const field = opened && page.current?.querySelector<HTMLElement>(`[data-provider="${opened.provider}"]`);
    if (!box || !field) return;
    box.scrollTop += field.getBoundingClientRect().top - box.getBoundingClientRect().top;
    field.querySelector<HTMLElement>('[data-front] button')?.focus({ preventScroll: true });
  }, []);
  const all = valuesOf(figures).map(({ provider, plans }) => ({
    provider,
    best: plans[0]?.tier,
    // By their prices: over the chart each keeps its place, whichever is the best.
    plans: plans
      .map((plan) => ({ ...plan, ...planCurve(plan) }))
      .sort((a, b) => a.usd - b.usd || (a.tier < b.tier ? -1 : 1)),
  }));
  if (!all.length) return <NoFigures />;
  const span = spanOf(all.flatMap(({ plans }) => plans.map(({ days }) => days)));
  return (
    <div ref={page} className="pubstats-page pubstats-trend">
      {all.map(({ provider, best, plans }, index) => {
        const { name, icon, ink } = subscriptionOf(provider);
        const drawn = plans.flatMap(({ factor, days }) => [factor, ...days.map(({ value }) => value)]);
        const front = plans.find(({ tier }) => tier === (fronts.get(provider) ?? best)) ?? plans[0];
        const inks = otherInks(ink);
        const inkOf = new Map(
          plans.filter((plan) => plan !== front).map(({ tier }, at) => [tier, inks[at] ?? inks.at(-1)])
        );
        return (
          // biome-ignore lint/suspicious/noArrayIndexKey: a frame is its place in the ranking
          <section key={index} className="pubstats-frame" data-provider={provider} style={inked(ink)}>
            <Fragment key={provider}>
              <h3>
                {icon && <ProviderIcon provider={icon} width={16} height={16} />}
                <Word>{name}</Word>
              </h3>
              <CurveChart
                id={provider}
                label={name}
                figures={figures}
                span={span}
                curves={plans.map((plan) => ({
                  id: plan.tier,
                  name: planName(plan.tier),
                  note: dollars(plan.usd),
                  ink: inkOf.get(plan.tier),
                  days: plan.days,
                  said: times(plan.factor),
                  widest: times(188),
                  changes: plan.changes.map(({ ago, factor }, index) => ({
                    ago,
                    from: plan.changes[index - 1]?.factor ?? plan.was ?? factor,
                    to: factor,
                  })),
                }))}
                scale={{ step: stepOf(Math.max(...drawn)), tick: times }}
                high={phone ? 240 : 270}
                front={front?.tier}
                onFront={(tier) => setFronts((now) => new Map(now).set(provider, tier))}
                day={probe?.provider === provider ? probe.day : null}
                onDay={(day) => {
                  if (day === null) setProbe((now) => (now?.provider === provider ? null : now));
                  else setProbe((now) => (now?.provider === provider && now.day === day ? now : { provider, day }));
                }}
                pointed={(day) =>
                  plans
                    .flatMap((plan) => {
                      const factor = figureOn(plan.days, day);
                      return factor === undefined ? [] : [{ plan, factor }];
                    })
                    .sort((a, b) => b.factor - a.factor || a.plan.usd - b.plan.usd)
                    .map(({ plan, factor }) => worthRow(plan, factor))
                }
              />
            </Fragment>
          </section>
        );
      })}
    </div>
  );
}
