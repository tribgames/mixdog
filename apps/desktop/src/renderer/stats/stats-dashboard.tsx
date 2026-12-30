import { type CSSProperties, Fragment, type PointerEvent, type ReactNode, useContext, useState } from 'react';

import { t } from '../i18n';
import { ProviderIcon } from '../provider-display';
import { byFinger } from '../touch-gestures';
import { connectorName, extensionName } from './stats-addon-names';
import { cut } from './stats-charts';
import {
  type AddonKind,
  makerMark,
  planLines,
  plansOf,
  risingOf,
  sharesOf,
  type SpeedFact,
  speedsOf,
  type StatsFigures,
  statsModelName,
  subscriptionOf,
  valuesOf,
} from './stats-figures';
import { people, points, sharePercent, times } from './stats-format';
import { AddonMark, speedFacts, type StatsView } from './stats-pages';
import { Big, hinted, inked, LoadingContext, ModelMark, modelEffort, told, useStatsLayout, Word } from './stats-parts';
import { worthRow } from './stats-value';

type Target = 'picks' | 'share' | 'plans' | 'value' | 'extensions' | 'connectors';

/** A field of the dashboard: pressed anywhere it opens its page, for the keys through its head. Without figures it keeps
 *  its place, and has no page yet. */
function Tile({
  name,
  title,
  tip,
  known = true,
  missing,
  onPress,
  children,
}: {
  name: string;
  title: string;
  /** What its figure means. */
  tip: string;
  known?: boolean;
  missing?: ReactNode;
  onPress(): void;
  children: ReactNode;
}) {
  const loading = useContext(LoadingContext);
  return (
    // biome-ignore lint/a11y/useKeyWithClickEvents: the button in its head answers to the keys
    // biome-ignore lint/a11y/noStaticElementInteractions: the button in its head is what it is
    <section
      className={`pubstats-tilefield is-${name}`}
      data-empty={known ? undefined : ''}
      data-loading={loading ? '' : undefined}
      onClick={known ? onPress : undefined}
    >
      <h3>
        {known ? (
          <button type="button" className="pubstats-to" {...hinted(tip)}>
            {title}
          </button>
        ) : (
          <span {...told(tip)}>{title}</span>
        )}
      </h3>
      {known
        ? children
        : (missing ?? (
            <p className="pubstats-wait">
              <Word>{t('Collecting data')}</Word>
            </p>
          ))}
    </section>
  );
}

/** The agents whose model matters most. */
const LEADING = new Set(['lead', 'worker', 'reviewer']);

/** The first of the recommended models of the three leading agents, once these have the names the app gives them. */
function PicksTile({ view: { figures, agents, routes, isOwn }, onPress }: { view: StatsView; onPress(): void }) {
  const loading = useContext(LoadingContext);
  const best = agents.flatMap((agent) => {
    const [row] = LEADING.has(agent.id) ? sharesOf(figures, undefined, agent.id) : [];
    return row ? [{ agent, row }] : [];
  });
  return (
    <LoadingContext.Provider value={loading || (isOwn && !routes.agents.length)}>
      <Tile
        name="picks"
        title={t('Statistics: Recommended')}
        tip={t("By share of each agent's requests")}
        known={best.length > 0}
        onPress={onPress}
      >
        <ol>
          {best.map(({ agent, row }, index) => (
            // biome-ignore lint/suspicious/noArrayIndexKey: each has its place
            <li key={index}>
              <ModelMark maker={row.maker} model={row.model} size={44} />
              <span>
                <small>
                  <span>
                    <Word>{agent.name}</Word>
                  </span>
                  {row.effort && (
                    <span>
                      <Word>{modelEffort(row.effort)}</Word>
                    </span>
                  )}
                </small>
                <b>
                  <Word>{statsModelName(row.model)}</Word>
                </b>
              </span>
            </li>
          ))}
        </ol>
      </Tile>
    </LoadingContext.Provider>
  );
}

/** One figure and whose it is. */
function FactTile({
  label,
  tip,
  figure,
  none,
  model,
  effort,
  onPress,
}: {
  label: string;
  tip: string;
  figure?: string;
  /** Why there is none, where it is known that there is none. */
  none?: string;
  model?: string;
  effort?: string;
  onPress(): void;
}) {
  return (
    <Tile
      name="fact"
      title={label}
      tip={tip}
      known={figure !== undefined}
      missing={
        <p>
          <Word>{none ?? t('Collecting data')}</Word>
        </p>
      }
      onPress={onPress}
    >
      <Big key={figure}>{figure ?? ''}</Big>
      {model && (
        <b key={`${model} ${effort}`}>
          <Word>{statsModelName(model)}</Word>{' '}
          {effort && (
            <small>
              <Word>{modelEffort(effort)}</Word>
            </small>
          )}
        </b>
      )}
    </Tile>
  );
}

const RING = 128;
const RING_THICK = 14;
/** What a tile has room for: with more, the largest five and the rest as one. */
const MOST_PARTS = 6;

/** All subscriptions as a ring; its middle says the largest part, or the one pointed at. */
function PlansTile({ figures, onPress }: { figures: StatsFigures; onPress(): void }) {
  const [part, setPart] = useState<string | null>(null);
  const all = plansOf(figures).map(({ provider, share }) => ({ id: provider, share, ...subscriptionOf(provider) }));
  const rest = all.length > MOST_PARTS ? all.splice(MOST_PARTS - 1) : [];
  if (rest.length) {
    const share = cut(rest.reduce((sum, one) => sum + one.share, 0));
    all.push({ id: 'other', name: t('Other'), icon: '', ink: 'var(--stats-grey)', share });
  }
  const radius = (RING - RING_THICK) / 2;
  const round = 2 * Math.PI * radius;
  const gap = all.length > 1 ? 2 : 0;
  const shown = all.find(({ id }) => id === part) ?? all[0];
  let from = 0;
  const arcs = all.map((one) => {
    const start = from;
    const long = (one.share / 100) * round;
    from += long;
    return { ...one, start, long };
  });
  const over = (id: string) => ({
    'data-on': part === id ? '' : undefined,
    onPointerEnter: (event: PointerEvent) => !byFinger(event) && setPart(id),
    onPointerLeave: () => setPart(null),
  });
  return (
    <Tile
      name="plans"
      title={t('Plan share')}
      tip={t('Of all connected subscriptions')}
      known={all.length > 0}
      onPress={onPress}
    >
      <div data-one={part === null ? undefined : ''}>
        <div>
          <svg className="pubstats-ring" width={RING} height={RING} aria-hidden="true">
            {arcs.map(({ id, ink, start, long }) => (
              <circle
                key={id}
                {...over(id)}
                style={inked(ink)}
                r={radius}
                cx={RING / 2}
                cy={RING / 2}
                strokeWidth={RING_THICK}
                strokeDasharray={gap ? `${cut(Math.max(0, long - gap))} ${cut(round - long + gap)}` : undefined}
                strokeDashoffset={gap ? cut(-start - gap / 2) : undefined}
              />
            ))}
          </svg>
          {shown && (
            <p>
              <Big>{sharePercent(shown.share)}</Big>
              <small>
                <Word>{shown.name}</Word>
              </small>
            </p>
          )}
        </div>
        <ol>
          {arcs.map(({ id, name, ink, share }, index) => (
            // biome-ignore lint/suspicious/noArrayIndexKey: a row is its place in the ranking
            <li key={index} {...over(id)} style={inked(ink)}>
              <i className="pubstats-whole" />
              <span>
                <Word>{name}</Word>
              </span>
              <b>
                <Word>{sharePercent(share)}</Word>
              </b>
            </li>
          ))}
        </ol>
      </div>
    </Tile>
  );
}

/** With fewer than these the columns stand as if all were there. */
const LEAST_COLUMNS = 4;

/** The best plan of each provider as a slim column; pointing says what its full limit is worth. */
function ValueTile({ figures, onPress }: { figures: StatsFigures; onPress(): void }) {
  const [pointed, setPointed] = useState<string | null>(null);
  const all = valuesOf(figures)
    .slice(0, MOST_PARTS)
    .flatMap(({ provider, plans: [best] }) => (best ? [{ provider, best, row: worthRow(best, best.factor) }] : []));
  const most = all[0]?.best.factor || 1;
  const shown = all.find(({ provider }) => provider === pointed);
  const spelled = (says: (typeof all)[number]['row']['says']) =>
    says
      .slice(1)
      .map((said) =>
        typeof said === 'string' ? said : [said.before, said.figure, said.after].filter(Boolean).join(' ')
      )
      .join(' ');
  return (
    <Tile
      name="value"
      title={t('Plan value')}
      tip={t('Full limit at API prices and standard speed, against the plan price')}
      known={all.length > 0}
      onPress={onPress}
    >
      <ol data-one={shown ? '' : undefined} style={{ '--n': Math.max(LEAST_COLUMNS, all.length) } as CSSProperties}>
        {all.map(({ provider, best, row }, index) => (
          <li
            // biome-ignore lint/suspicious/noArrayIndexKey: a column is its place in the ranking
            key={index}
            data-on={provider === pointed ? '' : undefined}
            style={inked(subscriptionOf(provider).ink, { '--h': (best.factor / most).toFixed(4) })}
            onPointerEnter={(event) => !byFinger(event) && setPointed(provider)}
            onPointerLeave={() => setPointed(null)}
          >
            {/* A column of another height is another one, and the figure over it. */}
            <Fragment key={`${best.factor} ${most}`}>
              <b>
                <Word>{times(best.factor)}</Word>
              </b>
              <i className="pubstats-whole" />
            </Fragment>
            <span>
              {planLines(provider, best.tier).map((line) => (
                <span key={line}>
                  <Word>{line}</Word>
                </span>
              ))}
            </span>
            <span className="sr-only">{spelled(row.says)}</span>
          </li>
        ))}
      </ol>
      {shown && (
        <p>
          <b>{times(shown.best.factor)}</b> {spelled(shown.row.says)}
        </p>
      )}
    </Tile>
  );
}

function AddonsTile({
  kind,
  figures,
  title,
  onPress,
}: {
  kind: AddonKind;
  figures: StatsFigures;
  title: string;
  onPress(): void;
}) {
  const { slim } = useStatsLayout();
  const nameOf = kind === 'extensions' ? extensionName : connectorName;
  const all = figures[kind].slice(0, 3);
  return (
    <Tile name="addons" title={title} tip={t('People who used it')} known={all.length > 0} onPress={onPress}>
      <ol>
        {all.map(({ id, used }, index) => (
          // biome-ignore lint/suspicious/noArrayIndexKey: a row is its place in the ranking
          <li key={index}>
            <AddonMark key={id} kind={kind} id={id} size={slim ? 24 : 28} />
            <span>
              <b>
                <Word>{nameOf(id)}</Word>
              </b>
              <small>
                <Word>{people(used)}</Word>
              </small>
            </span>
          </li>
        ))}
      </ol>
    </Tile>
  );
}

export function DashboardPage({
  view,
  onPage,
  onDiscipline,
}: {
  view: StatsView;
  onPage(page: Target): void;
  /** Opens the performance of the models, sorted by `key`. */
  onDiscipline(key: SpeedFact): void;
}) {
  const { figures } = view;
  const facts = speedFacts();
  /** The best by `key` of those with a figure for code kept: one that ran a few tiny tasks alone would lead in time and limit. */
  const first = (key: SpeedFact, label: string) => {
    const row = speedsOf(figures, 'all', { key, turned: false }).find(({ kept }) => kept !== undefined);
    const value = row?.[key];
    return (
      <FactTile
        label={label}
        tip={facts[key].tip}
        figure={value === undefined ? undefined : facts[key].say(value)}
        model={row?.model}
        effort={row?.effort}
        onPress={() => onDiscipline(key)}
      />
    );
  };
  const rising = risingOf(figures);
  const models = sharesOf(figures).slice(0, 5);
  const most = models[0]?.share || 1;
  return (
    <div className="pubstats-page is-full">
      <div className="pubstats-board">
        <PicksTile view={view} onPress={() => onPage('picks')} />
        <div className="pubstats-strip is-facts">
          {first('kept', t('Best kept code'))}
          {first('taskLimit', t('Lowest limit per task'))}
          {first('taskMs', t('Fastest'))}
          <FactTile
            label={t('Statistics: Rising')}
            tip={t('Last day against the first')}
            figure={rising ? points(rising.rise) : undefined}
            none={rising === null ? t('No change') : undefined}
            model={rising?.model}
            onPress={() => onPage('share')}
          />
        </div>
        <Tile
          name="share"
          title={t('Model share')}
          tip={t('Of all requests')}
          known={models.length > 0}
          onPress={() => onPage('share')}
        >
          <ol>
            {models.map(({ model, maker, share }, index) => {
              const icon = makerMark(maker);
              return (
                // biome-ignore lint/suspicious/noArrayIndexKey: a row is its place in the ranking
                <li key={index} style={{ '--h': (share / most).toFixed(4) } as CSSProperties}>
                  <span>{icon && <ProviderIcon provider={icon} width={16} height={16} />}</span>
                  <span>
                    <Word>{statsModelName(model)}</Word>
                  </span>
                  <i className="pubstats-whole" />
                  <b>
                    <Word>{sharePercent(share)}</Word>
                  </b>
                </li>
              );
            })}
          </ol>
        </Tile>
        <div className="pubstats-strip">
          <AddonsTile
            kind="extensions"
            figures={figures}
            title={t('Extensions')}
            onPress={() => onPage('extensions')}
          />
          <AddonsTile
            kind="connectors"
            figures={figures}
            title={t('Connectors')}
            onPress={() => onPage('connectors')}
          />
        </div>
        <PlansTile figures={figures} onPress={() => onPage('plans')} />
        <ValueTile figures={figures} onPress={() => onPage('value')} />
      </div>
    </div>
  );
}
