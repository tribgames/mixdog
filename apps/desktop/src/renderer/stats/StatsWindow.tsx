import {
  Activity,
  ChartLine,
  ChevronRight,
  Coins,
  Gauge,
  Layers,
  LayoutDashboard,
  LayoutPanelLeft,
  type LucideIcon,
  Package,
  Plug,
  Target,
  ThumbsUp,
  TrendingUp,
} from 'lucide-react';
import { type ReactNode, useLayoutEffect, useMemo, useRef, useState } from 'react';

import { t } from '../i18n';
import { useMobileBack } from '../mobile-back';
import { usePhoneSurfaceMarked } from '../mobile-surface';
import type { SettingsSection } from '../slash-commands';
import { Dialog } from '../ui/dialog';
import { Segmented } from '../ui/segments';
import { Select } from '../ui/select';
import { ChartGrounds } from './stats-charts';
import { DashboardPage } from './stats-dashboard';
import {
  hasDays,
  languageName,
  makerNames,
  NO_FIGURES,
  sharesOf,
  type SpeedSort,
  STATS_PERIODS,
  type StatsFigures,
  type StatsPeriod,
  statsAgents,
  sweetsOf,
  type TrendFact,
  trendFacts,
} from './stats-figures';
import {
  collecting,
  ConnectorsPage,
  ExtensionsPage,
  MixPage,
  PicksPage,
  PlansPage,
  SharePage,
  SpeedPage,
  speedFacts,
  SpeedTrendPage,
  type StatsView,
} from './stats-pages';
import { Empty, LayoutContext, LoadingContext, type StatsLayout, StatsScroller, told } from './stats-parts';
import { placeholderFigures } from './stats-placeholder';
import { type StatsApi, useStatsRoutes } from './stats-routes';
import { SweetPage } from './stats-sweet';
import { type OpenedValue, ValuePage, ValueTrendPage } from './stats-value';
import { useSharedFigures } from './use-shared-figures';
import './stats.css';

type PageId =
  | 'dashboard'
  | 'picks'
  | 'share'
  | 'speed'
  | 'speedTrend'
  | 'sweet'
  | 'plans'
  | 'mix'
  | 'value'
  | 'valueTrend'
  | 'extensions'
  | 'connectors';
type Choice = 'period' | 'agent' | 'models' | 'lang';

interface MenuPage {
  id: PageId;
  label: string;
  title: string;
  /** What the title means, where the page's figures are named by nothing else. */
  hint?: string;
  icon: LucideIcon;
  choices: readonly Choice[];
  /** Whether there is anything on it yet. */
  has(figures: StatsFigures): boolean;
  /** One day says nothing of it: seven stand in. */
  noDay?: boolean;
  /** Curves over the days: each opens on the longest period, and keeps one of its own. */
  curves?: boolean;
}

const some = (lists: ReadonlyMap<string, readonly unknown[]>) => [...lists.values()].some(({ length }) => length > 0);
const VALUE = t('Full limit at API prices, against the plan price');

const MENU: ReadonlyArray<{ label: string; pages: readonly MenuPage[] }> = [
  {
    label: '',
    pages: [
      {
        id: 'dashboard',
        label: t('Dashboard'),
        title: t('Dashboard'),
        icon: LayoutDashboard,
        choices: ['period'],
        has: () => true,
      },
      {
        id: 'picks',
        label: t('Recommended models'),
        title: t('Recommended models'),
        hint: t("By share of each agent's requests"),
        icon: ThumbsUp,
        choices: ['period', 'models'],
        has: ({ picks }) => some(picks),
      },
    ],
  },
  {
    label: t('Models'),
    pages: [
      {
        id: 'share',
        label: t('Share'),
        title: t('Model share'),
        icon: TrendingUp,
        choices: ['period', 'models'],
        has: (figures) => sharesOf(figures).length > 0,
      },
      {
        id: 'speed',
        label: t('Performance'),
        title: t('Model performance'),
        icon: Gauge,
        choices: ['period', 'agent', 'models', 'lang'],
        has: ({ speed }) => some(speed),
      },
      {
        id: 'speedTrend',
        label: t('Performance over time'),
        title: t('Performance over time'),
        icon: Activity,
        choices: ['period'],
        has: (figures) => trendFacts(figures).length > 0,
        curves: true,
      },
      {
        id: 'sweet',
        label: t('Sweet spot'),
        title: t('Sweet spot'),
        hint: t('Within 2 points of the best kept code, the least limit per kept line'),
        icon: Target,
        choices: ['period', 'models'],
        has: (figures) => sweetsOf(figures).length > 0,
        noDay: true,
      },
    ],
  },
  {
    label: t('Subscriptions'),
    pages: [
      {
        id: 'plans',
        label: t('Statistics: Plan share'),
        title: t('Plan share'),
        hint: t('Of all subscriptions in use'),
        icon: LayoutPanelLeft,
        choices: ['period'],
        has: ({ plans }) => plans.length > 0,
      },
      {
        id: 'mix',
        label: t('Combinations'),
        title: t('Plan combinations'),
        icon: Layers,
        choices: ['period'],
        has: ({ mix }) => mix.length > 0,
      },
      {
        id: 'value',
        label: t('Statistics: Value'),
        title: t('Plan value'),
        hint: VALUE,
        icon: Coins,
        choices: ['period'],
        has: ({ value }) => value.length > 0,
        noDay: true,
      },
      {
        id: 'valueTrend',
        label: t('Statistics: Value over time'),
        title: t('Value over time'),
        hint: VALUE,
        icon: ChartLine,
        choices: ['period'],
        has: ({ value }) => value.some(({ course }) => hasDays(course)),
        curves: true,
      },
    ],
  },
  {
    label: t('Add-ons'),
    pages: [
      {
        id: 'extensions',
        label: t('Extensions'),
        title: t('Extensions'),
        icon: Package,
        choices: ['period'],
        has: ({ extensions }) => extensions.length > 0,
      },
      {
        id: 'connectors',
        label: t('Connectors'),
        title: t('Connectors'),
        icon: Plug,
        choices: ['period'],
        has: ({ connectors }) => connectors.length > 0,
      },
    ],
  },
];
const PAGES = Object.fromEntries(MENU.flatMap(({ pages }) => pages).map((page) => [page.id, page])) as Record<
  PageId,
  MenuPage
>;

function StatsMenu({
  page,
  phone = false,
  offered,
  onPage,
}: {
  page?: PageId;
  phone?: boolean;
  offered(page: MenuPage): boolean;
  onPage(page: PageId): void;
}) {
  const groups = MENU.map(({ label, pages }) => ({ label, pages: pages.filter(offered) })).filter(
    ({ pages }) => pages.length
  );
  return (
    <nav className={phone ? 'pubstats-menu is-phone' : 'pubstats-menu'} aria-label={t('Statistics')}>
      {groups.map(({ label, pages }) => (
        <section key={label}>
          {label && <h3>{label}</h3>}
          {pages.map(({ id, label: name, icon: Icon }) => (
            <button key={id} type="button" aria-current={id === page ? 'page' : undefined} onClick={() => onPage(id)}>
              <Icon size={phone ? 20 : 16} strokeWidth={1.5} aria-hidden="true" />
              <span>{name}</span>
              {phone && <ChevronRight size={16} strokeWidth={1.5} aria-hidden="true" />}
            </button>
          ))}
        </section>
      ))}
      <p>{t('Figures of the people taking part')}</p>
    </nav>
  );
}

/** Windows of about 800, 990 and 1040 px. */
type RoomSize = 'tight' | 'slim' | 'full';

/** The room under the title, and the page in it. */
function StatsRoom({ phone, onSize, children }: { phone: boolean; onSize(size: RoomSize): void; children: ReactNode }) {
  const room = useRef<HTMLDivElement>(null);
  const [size, setSize] = useState({ width: 0, height: 0 });
  useLayoutEffect(() => {
    const box = room.current;
    if (!box) return undefined;
    const read = () => {
      const { clientWidth: width, clientHeight: height } = box;
      setSize((now) => (now.width === width && now.height === height ? now : { width, height }));
    };
    read();
    if (typeof ResizeObserver === 'undefined') return undefined;
    const resized = new ResizeObserver(read);
    resized.observe(box);
    return () => resized.disconnect();
  }, []);
  // Windows of about 800 and 990 px: the menu beside the page takes 240 of them.
  const tight = phone || (size.width > 0 && size.width < 660);
  const slim = !tight && size.width < 780;
  useLayoutEffect(() => onSize(tight ? 'tight' : slim ? 'slim' : 'full'), [onSize, tight, slim]);
  const layout = useMemo<StatsLayout>(
    () => ({ phone, tight, slim, width: Math.max(0, size.width - (phone ? 32 : 88)), height: size.height }),
    [phone, tight, slim, size]
  );
  return (
    <div
      ref={room}
      className="pubstats-room"
      data-phone={phone ? '' : undefined}
      data-tight={tight ? '' : undefined}
      data-slim={slim ? '' : undefined}
    >
      {size.width > 0 && <LayoutContext.Provider value={layout}>{children}</LayoutContext.Provider>}
    </div>
  );
}

/** The statistics everybody who takes part shares: a menu, and a page to each entry. */
export default function StatsWindow({
  api = window.mixdogDesktop,
  onOpenSettings,
  onClose,
}: {
  api?: StatsApi;
  onOpenSettings?(section: SettingsSection): void;
  onClose(): void;
}) {
  const phone = usePhoneSurfaceMarked();
  const [page, setPage] = useState<PageId>('dashboard');
  const [listing, setListing] = useState(false);
  const [period, setPeriod] = useState<StatsPeriod>(7);
  const [agent, setAgent] = useState('all');
  const [models, setModels] = useState('all');
  const [sort, setSort] = useState<SpeedSort>({ key: 'kept', turned: false });
  const [spans, setSpans] = useState<Partial<Record<PageId, StatsPeriod>>>({});
  const [spoken, setSpoken] = useState('all');
  const [fact, setFact] = useState<TrendFact>('kept');
  const [opened, setOpened] = useState<OpenedValue | null>(null);
  const [model, setModel] = useState<string | null>(null);
  const routes = useStatsRoutes(api);

  const { title, hint, choices: offered, curves, noDay = curves } = PAGES[page];
  const days = curves ? (spans[page] ?? 30) : noDay && period === 1 ? 7 : period;
  const figures = useSharedFigures(api, page === 'dashboard' && days === 1 ? [1, 7] : [days]);
  const answer = figures.of(days);
  // Another period takes the place of the one in sight once it is there.
  const held = useRef<{ figures: StatsFigures; days: StatsPeriod } | null>(null);
  if (typeof answer === 'object') held.current = { figures: answer, days };
  else if (answer) held.current = null;
  const ready = models !== 'ready' || routes.ready;
  const loading = !ready || (answer === undefined && !held.current);
  const shown = loading ? { figures: placeholderFigures(), days } : held.current;

  const agents = useMemo(() => statsAgents(routes.agents, shown?.figures), [routes.agents, shown?.figures]);
  // Kept code alone is told by language, of all agents together.
  const languages = (typeof answer === 'object' ? answer : held.current?.figures)?.languages ?? [];
  const lang = page === 'speed' && languages.some((one) => one.lang === spoken) ? spoken : 'all';
  const choices = offered.filter((one) =>
    one === 'lang' ? loading || languages.length > 0 : one !== 'agent' || lang === 'all'
  );
  const facts = shown?.figures && page === 'speedTrend' ? trendFacts(shown.figures) : [];
  const trend = facts.includes(fact) ? fact : (facts[0] ?? fact);

  // A page is there once any period that was read has something for it; until one was, all of them are.
  const answers = STATS_PERIODS.map((one) => figures.of(one)).filter((one) => one !== undefined && one !== 'offline');
  const isOffered = ({ id, has }: MenuPage) =>
    id === 'dashboard' || id === page || !answers.length || answers.some((one) => typeof one === 'object' && has(one));

  const leaveFor = (section: SettingsSection) => {
    onClose();
    onOpenSettings?.(section);
  };
  // The window's own way back closes it: on a page this one comes before it.
  useMobileBack(phone && !listing, () => setListing(true));
  const goTo = (next: PageId) => {
    setPage(next);
    setListing(false);
    setOpened(null);
    setModel(null);
  };

  const makers = useMemo(() => {
    const found = new Set(typeof answer === 'object' ? sharesOf(answer).map(({ maker }) => maker) : []);
    return makerNames().filter(({ id }) => !found.size || found.has(id) || id === models);
  }, [answer, models]);
  const filter =
    loading || models === 'all' || !choices.includes('models')
      ? undefined
      : models === 'ready'
        ? ({ model }: { model: string }) => routes.runs(model)
        : ({ maker }: { maker: string }) => maker === models;

  const body = () => {
    if (answer === 'offline') {
      return <Empty text={t('Not connected')} action={t('Try again')} onAction={figures.again} />;
    }
    const known = answer === 'few' ? null : shown?.figures;
    if (!known && page !== 'dashboard') return collecting();
    if (choices.includes('models') && models === 'ready' && ready && !routes.connected) {
      return (
        <Empty
          text={t('No provider connected')}
          action={t('Connect a provider')}
          onAction={() => leaveFor('providers')}
        />
      );
    }
    const view: StatsView = {
      figures: known ?? NO_FIGURES,
      agents,
      filter,
      agent,
      sort,
      onSort: setSort,
      routes,
      onConnectProvider: () => leaveFor('providers'),
    };
    switch (page) {
      case 'dashboard': {
        const worth = shown?.days === 1 ? figures.of(7) : known;
        return (
          <DashboardPage
            view={view}
            worth={typeof worth === 'object' ? worth : null}
            onPage={goTo}
            onDiscipline={(key) => {
              setAgent('lead');
              setModels('all');
              setSort({ key, turned: false });
              goTo('speed');
            }}
          />
        );
      }
      case 'picks':
        return <PicksPage view={view} />;
      case 'share':
        return <SharePage view={view} />;
      case 'speed':
        return (
          <SpeedPage
            view={view}
            lang={lang}
            onOpen={(pressed) => {
              goTo('speedTrend');
              setModel(pressed);
            }}
          />
        );
      case 'speedTrend':
        return <SpeedTrendPage figures={view.figures} fact={trend} opened={model} />;
      case 'sweet':
        return <SweetPage view={view} />;
      case 'plans':
        return <PlansPage view={view} />;
      case 'mix':
        return <MixPage view={view} />;
      case 'value':
        return (
          <ValuePage
            figures={view.figures}
            onOpen={(door) => {
              goTo('valueTrend');
              setOpened(door);
            }}
          />
        );
      case 'valueTrend':
        return <ValueTrendPage figures={view.figures} opened={opened} />;
      case 'extensions':
        return <ExtensionsPage figures={view.figures} api={api} onInstall={() => leaveFor('plugins')} />;
      case 'connectors':
        return <ConnectorsPage figures={view.figures} onLeave={onClose} />;
    }
  };

  const [room, setRoom] = useState<RoomSize>('full');
  const count = choices.length + (facts.length > 1 ? 1 : 0);
  // The choices take a line of their own where the title leaves them no room.
  const ownLine = count > (phone || room === 'tight' ? 1 : room === 'full' ? 4 : 3);
  // The shared choice has no word of its own for what an option means.
  const toolbar = useRef<HTMLDivElement>(null);
  useLayoutEffect(() => {
    for (const option of toolbar.current?.querySelectorAll<HTMLElement>('.mx-segments [data-value]') ?? []) {
      option.dataset.tooltip = speedFacts()[option.dataset.value as TrendFact].tip;
    }
  });
  // On that line two share it, and more have what their words need; four stand in pairs on a phone.
  const shared = ownLine && (facts.length > 1 ? phone : count < 3 || (phone && count > 3));
  const width = shared ? undefined : ownLine && count > 2 ? 72 : phone ? 88 : count > 3 ? 132 : 148;
  const tools = (
    <div
      ref={toolbar}
      className="pubstats-tools"
      data-line={ownLine ? '' : undefined}
      data-many={count > 3 ? '' : undefined}
    >
      {facts.length > 1 && (
        <Segmented
          label={t('View')}
          value={trend}
          fill={phone}
          options={facts.map((key) => ({ value: key, label: speedFacts()[key].name }))}
          onChange={(key) => setFact(key as TrendFact)}
        />
      )}
      {choices.includes('period') && (
        <Select
          label={t('Period')}
          width={width === 132 ? 96 : width}
          value={String(days)}
          options={STATS_PERIODS.filter((one) => one > 1 || !noDay).map((one) => ({
            value: String(one),
            label: one === 1 ? t('1 day') : t('{{count}} days', { count: one }),
          }))}
          onChange={(value) => {
            const chosen = Number(value) as StatsPeriod;
            if (curves) setSpans((now) => ({ ...now, [page]: chosen }));
            else setPeriod(chosen);
          }}
        />
      )}
      {choices.includes('agent') && (
        <Select
          label={t('Agent')}
          width={width}
          value={agent}
          options={[
            { value: 'all', label: t('All agents') },
            ...agents.map(({ id, name }) => ({ value: id, label: name })),
          ]}
          onChange={setAgent}
        />
      )}
      {choices.includes('models') && (
        <Select
          label={t('Model')}
          width={width}
          value={models}
          options={[
            { value: 'all', label: t('All models') },
            { value: 'ready', label: t('Usable models') },
            ...makers.map(({ id, name }) => ({ value: id, label: name })),
          ]}
          onChange={setModels}
        />
      )}
      {choices.includes('lang') && (
        <Select
          label={t('Language')}
          width={width}
          value={lang}
          options={[
            { value: 'all', label: t('All languages') },
            ...languages.map(({ lang: id }) => ({ value: id, label: id === 'other' ? t('Other') : languageName(id) })),
          ]}
          onChange={setSpoken}
        />
      )}
    </div>
  );

  return (
    <Dialog
      size="large"
      flush
      title={listing ? t('Statistics') : title}
      badge={
        !listing &&
        hint && (
          <button
            type="button"
            className="pubstats-hint pubstats-title"
            aria-label={`${title}, ${hint}`}
            {...told(hint)}
          >
            {title}
          </button>
        )
      }
      rail={<StatsMenu page={page} offered={isOffered} onPage={goTo} />}
      tools={!listing && !ownLine && tools}
      closeLabel={phone && !listing ? t('Back') : undefined}
      onClose={() => (phone && !listing ? setListing(true) : onClose())}
    >
      {listing ? (
        <StatsMenu phone offered={isOffered} onPage={goTo} />
      ) : (
        <div className="pubstats-window">
          {ownLine && tools}
          <StatsRoom phone={phone} onSize={setRoom}>
            <LoadingContext.Provider value={loading}>
              <StatsScroller key={`${page} ${days} ${agent} ${models} ${lang} ${loading}`}>
                <div
                  className="pubstats-body"
                  data-loading={loading ? '' : undefined}
                  inert={loading}
                  aria-busy={loading || answer === undefined}
                >
                  <ChartGrounds />
                  {body()}
                </div>
              </StatsScroller>
            </LoadingContext.Provider>
          </StatsRoom>
        </div>
      )}
    </Dialog>
  );
}
