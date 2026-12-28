import { ChevronRight } from 'lucide-react';
import { type CSSProperties, type ReactNode, useContext, useLayoutEffect, useRef, useState } from 'react';

import { t } from '../i18n';
import { ProviderIcon } from '../provider-display';
import { cut } from './stats-charts';
import { CurveChart, dated, PointCard, type PointedRow, spanOf, stepOf } from './stats-curves';
import {
  figureOn,
  latelyOf,
  planName,
  type PlanValue,
  type StatsFigures,
  subscriptionOf,
  valuesOf,
} from './stats-figures';
import { dollars, times } from './stats-format';
import { collecting } from './stats-pages';
import { Big, inked, ScrollerContext, useStatsLayout, Word } from './stats-parts';

const WEEKS_A_MONTH = 4.35;
/** An amount with the words its language puts before or after it. */
function per(words: (amount: string) => string, usd: number) {
  const [before = '', after = ''] = words('|').split('|');
  return { before: before.trim(), figure: dollars(usd), after: after.trim() };
}

/** A plan with its factor, and what its full limit is worth in a week and in a month. */
export function worthRow({ tier, usd }: PlanValue, factor: number): PointedRow {
  const month = Math.round(factor * usd);
  return {
    id: tier,
    name: planName(tier),
    note: dollars(usd),
    says: [
      times(factor),
      per((amount) => t('{{amount}} a week', { amount }), Number((month / WEEKS_A_MONTH).toPrecision(2))),
      per((amount) => t('{{amount}} a month', { amount }), month),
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
/** A tile is no wider than on a line of so many. */
const LEAST_ACROSS = 3;

/** 효율: a tile for each provider, what its best plan gives as a column, its plans beneath. */
export function ValuePage({ figures, onOpen }: { figures: StatsFigures; onOpen(opened: OpenedValue): void }) {
  const { phone, small, tight, width, height } = useStatsLayout();
  const scroller = useContext(ScrollerContext);
  const page = useRef<HTMLDivElement>(null);
  const [door, setDoor] = useState<HTMLElement | null>(null);
  const all = valuesOf(figures);
  if (!all.length) return collecting();
  const mostAcross = small ? 2 : tight ? 3 : 5;
  const stacked = tight || all.length > mostAcross;
  const across = stacked ? mostAcross : Math.max(all.length, LEAST_ACROSS);
  const most = all[0]?.plans[0]?.factor || 1;
  const gap = phone ? 8 : 12;
  const wide = cut((width - gap * (across - 1)) / across - 0.05);
  // On lines below one another the highest column is as high as a single line has it.
  const tall = tight ? 240 : Math.max(120, height - 32 - 286);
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
        style={{ '--n': Math.min(all.length, across), '--w': `${wide}px` } as CSSProperties}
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
          // Best first: the first of a line is its highest.
          const from = Math.floor(index / across) * across;
          const line = all.slice(from, from + across);
          const max = line[0]?.plans[0]?.factor || 1;
          const lines = Math.max(...line.map((one) => one.plans.length));
          const [best] = plans;
          return (
            best && (
              <section
                key={provider}
                style={inked(ink, {
                  '--tall': `${Math.round((tall * max) / most)}px`,
                  '--list': `${lines * LIST_LINE + LIST_ROOM}px`,
                })}
              >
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
                        style={{ '--h': (best.factor / max).toFixed(4) } as CSSProperties}
                      />
                    </span>
                  </>,
                  'pubstats-worth-open'
                )}
                <ul>
                  {plans.map((plan) => (
                    <li key={plan.tier} data-best={plan === best ? '' : undefined}>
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
              </section>
            )
          );
        })}
        {pointed && (
          <PointCard
            title={dated(figures, 0)}
            rows={pointed.plans.map((plan) => worthRow(plan, plan.factor))}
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

/** 효율 추이: a chart per provider. */
export function ValueTrendPage({
  figures,
  days,
  opened,
}: {
  figures: StatsFigures;
  /** How far back the curves begin. */
  days: number;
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
  const all = valuesOf(figures).map((one) => ({ ...one, plans: one.plans.map((plan) => latelyOf(plan, days)) }));
  if (!all.length) return collecting();
  const span = spanOf(all.flatMap(({ plans }) => plans.map(({ days }) => days)));
  return (
    <div ref={page} className="pubstats-page pubstats-trend">
      {all.map(({ provider, plans }) => {
        const { name, icon, ink } = subscriptionOf(provider);
        // The last day of a plan may lie before the days in sight.
        const drawn = plans.flatMap(({ factor, days: line }) => [factor, ...line.map(({ value }) => value)]);
        const top = Math.max(...drawn) * 1.12 || 1;
        return (
          <section key={provider} className="pubstats-frame" data-provider={provider} style={inked(ink)}>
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
                days: plan.days,
                end: plan.factor,
                said: times(plan.factor),
                changes: plan.changes.map(({ ago, factor }, index) => ({
                  ago,
                  from: plan.changes[index - 1]?.factor ?? plan.was,
                  to: factor,
                })),
              }))}
              scale={{ top, step: stepOf([1, 2, 5, 10, 20, 50, 100, 200], top, 5.6), tick: times }}
              high={phone ? 240 : 270}
              front={fronts.get(provider)}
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
          </section>
        );
      })}
    </div>
  );
}
