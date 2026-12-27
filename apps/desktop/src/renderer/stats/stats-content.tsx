// The statistics without a frame: their pages, what is chosen on them and what comes from where. The app's window
// (StatsWindow.tsx) and the page of the web (web/) each put them into a frame of their own.
import { type ReactNode, useLayoutEffect, useMemo, useRef, useState } from 'react';

import { t } from '../i18n';
import type { SettingsSection } from '../slash-commands';
import { Segmented } from '../ui/segments';
import { Select } from '../ui/select';
import { ChartGrounds } from './stats-charts';
import { DashboardPage } from './stats-dashboard';
import {
  languageName,
  makerNames,
  NO_FIGURES,
  sharesOf,
  type SpeedSort,
  STATS_PERIODS,
  type StatsFigures,
  type StatsPeriod,
  statsAgents,
  type TrendFact,
  trendFacts,
} from './stats-figures';
import { type Choice, hasAny, type MenuPage, type PageId, PAGES } from './stats-menu';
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
import { Empty, LayoutContext, LoadingContext, type StatsLayout, StatsScroller } from './stats-parts';
import { placeholderFigures } from './stats-placeholder';
import type { StatsApi, StatsRoutes } from './stats-routes';
import { SweetPage } from './stats-sweet';
import { type OpenedValue, ValuePage, ValueTrendPage } from './stats-value';
import type { useSharedFigures } from './use-shared-figures';
import './stats.css';

/** What only the app has: the providers and settings of the person at it. Without them nothing on the pages is about
 *  setting anything. */
export interface StatsPerson {
  api: StatsApi | undefined;
  routes: StatsRoutes;
  /** Closes the statistics, for a section of the settings where one is named. */
  onLeave(section?: SettingsSection): void;
}
const NOBODY: StatsRoutes = {
  agents: [],
  ready: true,
  connected: false,
  runs: () => false,
  canRun: () => false,
  placeOf: () => 'unknown',
  saving: false,
  isSaving: () => false,
  apply: async () => undefined,
};

/** Reads the figures of the wanted periods; from where, and when anew, is its own affair. */
export type UseFigures = typeof useSharedFigures;

/** Rooms of a window of about 800, 990 and 1040 px. */
export type RoomSize = 'tight' | 'slim' | 'full';
export interface RoomEdges {
  /** What of the room's width is not the page's, on a desktop: its edges, and the scrollbar's room. */
  beside: number;
  /** The same on a phone; 32 unless said. */
  besidePhone?: number;
  /** A phone's page narrower than this is a small one; none is unless said. */
  small?: number;
  /** As far as a page grows. */
  wide?: number;
  high?: number;
}

/** The room under the title, and the page in it. */
function StatsRoom({
  phone,
  edges: {
    beside,
    besidePhone = 32,
    small: least = 0,
    wide = Number.POSITIVE_INFINITY,
    high = Number.POSITIVE_INFINITY,
  },
  onSize,
  children,
}: {
  phone: boolean;
  edges: RoomEdges;
  onSize(size: RoomSize): void;
  children: ReactNode;
}) {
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
  const small = phone && size.width - besidePhone < least;
  useLayoutEffect(() => onSize(tight ? 'tight' : slim ? 'slim' : 'full'), [onSize, tight, slim]);
  const layout = useMemo<StatsLayout>(
    () => ({
      phone,
      small,
      tight,
      slim,
      width: Math.max(0, Math.min(wide, size.width - (phone ? besidePhone : beside))),
      height: Math.min(high, size.height),
    }),
    [phone, small, tight, slim, size, beside, besidePhone, wide, high]
  );
  return (
    <div
      ref={room}
      className="pubstats-room"
      data-phone={phone ? '' : undefined}
      data-small={small ? '' : undefined}
      data-tight={tight ? '' : undefined}
      data-slim={slim ? '' : undefined}
    >
      {size.width > 0 && <LayoutContext.Provider value={layout}>{children}</LayoutContext.Provider>}
    </div>
  );
}

/** The period all others are a part of. */
const LONGEST: StatsPeriod = 30;

/** The row the choices stand in. */
export function StatsTools({
  line = false,
  many = false,
  children,
}: {
  /** On a line of its own. */
  line?: boolean;
  many?: boolean;
  children: ReactNode;
}) {
  // The shared choice has no word of its own for what an option means.
  const row = useRef<HTMLDivElement>(null);
  useLayoutEffect(() => {
    for (const option of row.current?.querySelectorAll<HTMLElement>('.mx-segments [data-value]') ?? []) {
      const fact = speedFacts()[option.dataset.value as TrendFact];
      if (fact) option.dataset.tooltip = fact.tip;
    }
  });
  return (
    <div ref={row} className="pubstats-tools" data-line={line ? '' : undefined} data-many={many ? '' : undefined}>
      {children}
    </div>
  );
}

export function useStatsContent({
  first = 'dashboard',
  phone,
  useFigures,
  person,
  edges,
  onPage,
}: {
  first?: PageId;
  phone: boolean;
  useFigures: UseFigures;
  person?: StatsPerson;
  edges: RoomEdges;
  /** Another page is opened, from the menu or from a page. */
  onPage?(page: PageId): void;
}) {
  const [page, setPage] = useState<PageId>(first);
  const [period, setPeriod] = useState<StatsPeriod>(7);
  const [agent, setAgent] = useState('all');
  const [models, setModels] = useState('all');
  const [sort, setSort] = useState<SpeedSort | null>(null);
  const [spans, setSpans] = useState<Partial<Record<PageId, StatsPeriod>>>({});
  const [spoken, setSpoken] = useState('all');
  const [fact, setFact] = useState<TrendFact>('kept');
  const [opened, setOpened] = useState<OpenedValue | null>(null);
  const [model, setModel] = useState<string | null>(null);
  const routes = person?.routes ?? NOBODY;

  const { title, hint, choices: offered, curves, noDay = curves, has } = PAGES[page];
  const days = curves ? (spans[page] ?? LONGEST) : noDay && period === 1 ? 7 : period;
  // With nothing for the page in this period, the longest one tells whether there is any at all.
  const [isBare, setBare] = useState(false);
  const wanted: StatsPeriod[] = page === 'dashboard' && days === 1 ? [1, 7] : [days];
  if (isBare && days !== LONGEST) wanted.push(LONGEST);
  const figures = useFigures(person?.api, wanted);
  const found = figures.of(days);
  const bare = typeof found === 'object' && !has(found);
  if (bare !== isBare) setBare(bare);
  const longest = figures.of(LONGEST);
  const answer = bare && longest === undefined ? undefined : found;
  const isCollecting = bare && typeof longest === 'object' && !hasAny(longest);
  const isElsewhere = bare && (typeof longest === 'object' ? has(longest) : !hasAny(found));
  /** The page has nothing but a word in its middle. */
  const isEmpty = typeof answer === 'string' || (bare && answer !== undefined);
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
  // Kept code leads, with figures or before the first of them: another fact is never shown in its place.
  const facts: TrendFact[] =
    shown?.figures && page === 'speedTrend'
      ? ['kept', ...trendFacts(shown.figures).filter((one) => one !== 'kept')]
      : [];
  const trend = facts.includes(fact) ? fact : 'kept';
  const choices: ReadonlyArray<Choice | 'view'> = [
    ...(facts.length > 1 ? (['view'] as const) : []),
    ...offered.filter((one) => (one === 'lang' ? loading || languages.length > 0 : one !== 'agent' || lang === 'all')),
  ];

  // A page is there once any period that was read has something for it; until one was, all of them are.
  const read = STATS_PERIODS.map((one) => figures.of(one))
    .filter((one) => typeof one === 'object')
    // A period with nothing tells nothing of the pages before the longest one was read.
    .filter((one) => typeof longest === 'object' || hasAny(one));
  const isOffered = ({ id, has }: MenuPage) =>
    id === 'dashboard' || id === page || !read.length || read.some((one) => has(one));

  const goTo = (next: PageId) => {
    setPage(next);
    setOpened(null);
    setModel(null);
    onPage?.(next);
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
    if (answer && isCollecting) return collecting();
    if (answer && isElsewhere) return <Empty text={t('No data in this period')} />;
    const known = answer === 'few' ? null : shown?.figures;
    // Before anything that was chosen: it is not what leaves the page empty.
    if (page !== 'dashboard' && !(known && has(known))) return collecting();
    if (choices.includes('models') && models === 'ready' && ready && !routes.connected) {
      return (
        <Empty
          text={t('No provider connected')}
          action={t('Connect a provider')}
          onAction={() => person?.onLeave('providers')}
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
      onConnectProvider: () => person?.onLeave('providers'),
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
        return <ExtensionsPage figures={view.figures} api={person?.api} onInstall={() => person?.onLeave('plugins')} />;
      case 'connectors':
        return <ConnectorsPage figures={view.figures} onLeave={() => person?.onLeave()} />;
    }
  };

  /** A choice as a list, `width` px wide or as wide as its room; `open`: the periods side by side. */
  const choose = (which: Choice | 'view', { width, open = false }: { width?: number; open?: boolean } = {}) => {
    switch (which) {
      case 'view':
        return (
          <Segmented
            key={which}
            label={t('View')}
            value={trend}
            fill={phone}
            options={facts.map((key) => ({ value: key, label: speedFacts()[key].name }))}
            onChange={(key) => setFact(key)}
          />
        );
      case 'period': {
        const of = {
          label: t('Period'),
          value: String(days),
          options: STATS_PERIODS.filter((one) => one > 1 || !noDay).map((one) => ({
            value: String(one),
            label: one === 1 ? t('1 day') : t('{{count}} days', { count: one }),
          })),
          onChange: (value: string) => {
            const chosen = Number(value) as StatsPeriod;
            if (curves) setSpans((now) => ({ ...now, [page]: chosen }));
            else setPeriod(chosen);
          },
        };
        return open ? <Segmented key={which} {...of} /> : <Select key={which} width={width} {...of} />;
      }
      case 'agent':
        return (
          <Select
            key={which}
            label={t('Agent')}
            width={width}
            value={agent}
            options={[
              { value: 'all', label: t('All agents') },
              ...agents.map(({ id, name }) => ({ value: id, label: name })),
            ]}
            onChange={setAgent}
          />
        );
      case 'models':
        return (
          <Select
            key={which}
            label={t('Model')}
            width={width}
            value={models}
            options={[
              { value: 'all', label: t('All models') },
              ...(person ? [{ value: 'ready', label: t('Usable models') }] : []),
              ...makers.map(({ id, name }) => ({ value: id, label: name })),
            ]}
            onChange={setModels}
          />
        );
      case 'lang':
        return (
          <Select
            key={which}
            label={t('Language')}
            width={width}
            value={lang}
            options={[
              { value: 'all', label: t('All languages') },
              ...languages.map(({ lang: id }) => ({
                value: id,
                label: id === 'other' ? t('Other') : languageName(id),
              })),
            ]}
            onChange={setSpoken}
          />
        );
    }
  };

  const [size, setSize] = useState<RoomSize>('full');
  const room = (
    <StatsRoom phone={phone} edges={edges} onSize={setSize}>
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
  );
  return { page, goTo, title, hint, isOffered, isEmpty, choices, choose, size, room };
}
