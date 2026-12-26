import { ChevronRight } from 'lucide-react';
import { type CSSProperties, type MouseEvent, type ReactNode, useContext, useState } from 'react';

import { t } from '../i18n';
import { ProviderIcon } from '../provider-display';
import { connectorName, extensionName } from './stats-addons';
import { cut } from './stats-charts';
import {
  MAKERS,
  picksOf,
  plansOf,
  sharesOf,
  type SpeedFact,
  speedsOf,
  STATS_AGENTS,
  type StatsFigures,
  statsModelName,
  subscriptionOf,
  valuesOf,
} from './stats-figures';
import { AddonMark, speedFacts, type StatsView } from './stats-pages';
import {
  Act,
  Big,
  hinted,
  inked,
  LoadingContext,
  ModelMark,
  modelEffort,
  percent,
  useStatsLayout,
  Word,
} from './stats-parts';
import { planLines, times, worthRow } from './stats-value';

type Target = 'picks' | 'share' | 'plans' | 'value' | 'extensions' | 'connectors';

/** A field of the dashboard: pressed anywhere it opens its page, for the keys through its head. Without figures it keeps
 *  its place, and has no page yet. */
function Tile({
  name,
  title,
  tip,
  known = true,
  missing = <p className="pubstats-wait">{t('Collecting data')}</p>,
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
  const press = (event: MouseEvent) => {
    const button = (event.target as Element).closest('button');
    if (!button || button.matches('.pubstats-to')) onPress();
  };
  return (
    // biome-ignore lint/a11y/useKeyWithClickEvents: the button in its head answers to the keys
    // biome-ignore lint/a11y/noStaticElementInteractions: the button in its head is what it is
    <section
      className={`pubstats-tilefield is-${name}`}
      data-empty={known ? undefined : ''}
      onClick={known ? press : undefined}
    >
      <h3>
        {known ? (
          <button type="button" className="pubstats-to" {...hinted(tip)}>
            {title}
            <ChevronRight size={14} strokeWidth={1.5} aria-hidden="true" />
          </button>
        ) : (
          <span {...hinted(tip)}>{title}</span>
        )}
      </h3>
      {known ? children : missing}
    </section>
  );
}

/** The agents whose model matters most. */
const LEADING = STATS_AGENTS.filter(({ id }) => id === 'lead' || id === 'worker' || id === 'reviewer');

/** The best model of the three leading agents, of those a connected provider runs, and one press for all of them. */
function PicksTile({ view, onPress }: { view: StatsView; onPress(): void }) {
  const { figures, routes } = view;
  const loading = useContext(LoadingContext);
  const best = LEADING.flatMap((agent) => {
    const [own] = picksOf(figures, agent.id, (row) => routes.routeOf(agent.id, row) !== null, 1);
    const [row] = own ? [own] : picksOf(figures, agent.id, undefined, 1);
    return row ? [{ agent, row, usable: Boolean(own) }] : [];
  });
  const usable = best.filter((one) => one.usable);
  return (
    <LoadingContext.Provider value={loading || !routes.ready}>
      <Tile
        name="picks"
        title={t('Statistics: Recommended')}
        tip={t("By share of each agent's requests")}
        known={best.length > 0}
        onPress={onPress}
      >
        <ol>
          {best.map(({ agent, row }) => (
            <li key={agent.id}>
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
        {usable.length ? (
          <Act
            main
            used={usable.every(({ agent, row }) => routes.inUse(agent.id, row))}
            label={t('Apply')}
            name={t('Recommended models')}
            busy={routes.saving === 'best'}
            disabled={Boolean(routes.saving)}
            onPress={() =>
              void routes.apply(
                'best',
                usable.map(({ agent, row }) => ({ agent: agent.id, row }))
              )
            }
          />
        ) : (
          <Act
            main
            used={false}
            label={t('Connect a provider')}
            name={t('Recommended models')}
            onPress={view.onConnectProvider}
          />
        )}
      </Tile>
    </LoadingContext.Provider>
  );
}

/** One figure and whose it is; what is not known yet has a line and no name. */
function FactTile({
  label,
  tip,
  figure,
  model,
  onPress,
}: {
  label: string;
  tip: string;
  figure?: string;
  model?: string;
  onPress(): void;
}) {
  return (
    <Tile
      name="fact"
      title={label}
      tip={tip}
      known={figure !== undefined}
      missing={<strong data-none="">—</strong>}
      onPress={onPress}
    >
      <Big>{figure ?? ''}</Big>
      {model && (
        <b>
          <Word>{statsModelName(model)}</Word>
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
    onPointerEnter: () => setPart(id),
    onPointerLeave: () => setPart(null),
  });
  return (
    <Tile
      name="plans"
      title={t('Plan share')}
      tip={t('Of all subscriptions in use')}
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
              <Big>{percent(shown.share)}</Big>
              <small>
                <Word>{shown.name}</Word>
              </small>
            </p>
          )}
        </div>
        <ol>
          {arcs.map(({ id, name, ink, share }) => (
            <li key={id} {...over(id)} style={inked(ink)}>
              <i className="pubstats-whole" />
              <span>
                <Word>{name}</Word>
              </span>
              <b>
                <Word>{percent(share)}</Word>
              </b>
            </li>
          ))}
        </ol>
      </div>
    </Tile>
  );
}

/** The best plan of each provider as a slim column; pointing says what its full limit is worth. */
function ValueTile({ figures, onPress }: { figures: StatsFigures | null; onPress(): void }) {
  const [pointed, setPointed] = useState<string | null>(null);
  const all = (figures ? valuesOf(figures) : [])
    .slice(0, MOST_PARTS)
    .flatMap(({ provider, plans: [best] }) => (best ? [{ provider, best, row: worthRow(best, best.factor) }] : []));
  const most = all[0]?.best.factor ?? 1;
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
      tip={t('Full limit at API prices, against the plan price')}
      known={all.length > 0}
      onPress={onPress}
    >
      <ol data-one={shown ? '' : undefined}>
        {all.map(({ provider, best, row }) => (
          <li
            key={provider}
            data-on={provider === pointed ? '' : undefined}
            style={inked(subscriptionOf(provider).ink, { '--h': (best.factor / most).toFixed(4) })}
            onPointerEnter={({ pointerType }) => pointerType !== 'touch' && setPointed(provider)}
            onPointerLeave={() => setPointed(null)}
          >
            <b>
              <Word>{times(best.factor)}</Word>
            </b>
            <i className="pubstats-whole" />
            <span>
              {planLines(provider, best.tier).map((line) => (
                <span key={line}>
                  <Word>{line}</Word>
                </span>
              ))}
            </span>
            <span className="pubstats-sr">{spelled(row.says)}</span>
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
  kind: 'extensions' | 'connectors';
  figures: StatsFigures;
  title: string;
  onPress(): void;
}) {
  const { slim } = useStatsLayout();
  const nameOf = kind === 'extensions' ? extensionName : connectorName;
  const all = figures[kind].slice(0, 3);
  return (
    <Tile name="addons" title={title} tip={t('People who have it on')} known={all.length > 0} onPress={onPress}>
      <ol>
        {all.map(({ id, on }) => (
          <li key={id}>
            <AddonMark kind={kind} id={id} size={slim ? 24 : 28} />
            <span>
              <b>
                <Word>{nameOf(id)}</Word>
              </b>
              <small>
                <Word>{`${on}%`}</Word>
              </small>
            </span>
          </li>
        ))}
      </ol>
    </Tile>
  );
}

const points = (gain: number) => ['+', gain.toFixed(1), '%p'].join('');

export function DashboardPage({
  view,
  worth,
  onPage,
  onDiscipline,
}: {
  view: StatsView;
  /** The figures with the plan values: one day has none, seven stand in for it. */
  worth: StatsFigures | null;
  onPage(page: Target): void;
  /** Opens the performance of the models used as Lead, sorted by it. */
  onDiscipline(key: SpeedFact): void;
}) {
  const { figures } = view;
  const facts = speedFacts();
  const first = (key: SpeedFact, label: string) => {
    const [row] = speedsOf(figures, 'lead', { key, turned: false });
    const value = row?.[key];
    return (
      <FactTile
        label={label}
        tip={facts[key].tip}
        figure={value === undefined ? undefined : facts[key].say(value)}
        model={row?.model}
        onPress={() => onDiscipline(key)}
      />
    );
  };
  const [risen] = [...(figures.share.lead ?? [])]
    .filter(({ gain = 0 }) => gain > 0)
    .sort((a, b) => (b.gain ?? 0) - (a.gain ?? 0));
  const models = sharesOf(figures).slice(0, 5);
  const most = models[0]?.share ?? 1;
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
            tip={t('Against the period before')}
            figure={risen ? points(risen.gain ?? 0) : undefined}
            model={risen?.model}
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
            {models.map(({ model, maker, share }) => {
              const icon = MAKERS[maker]?.icon;
              return (
                <li key={model} style={{ '--h': (share / most).toFixed(4) } as CSSProperties}>
                  <span>{icon && <ProviderIcon provider={icon} width={16} height={16} />}</span>
                  <span>
                    <Word>{statsModelName(model)}</Word>
                  </span>
                  <i className="pubstats-whole" />
                  <b>
                    <Word>{percent(share)}</Word>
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
        <ValueTile figures={worth} onPress={() => onPage('value')} />
      </div>
    </div>
  );
}
