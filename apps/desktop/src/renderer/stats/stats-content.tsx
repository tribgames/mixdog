// The statistics without a frame: their pages, what is chosen on them and what comes from where. The app's window
// (StatsWindow.tsx) and the page of the web (web/) each put them into a frame of their own.
import { type ReactNode, useLayoutEffect, useMemo, useRef, useState } from 'react';

import { t, uiFormatLocale } from '../i18n';
import type { SettingsSection } from '../slash-commands';
import { Select } from '../ui/select';
import { ChartGrounds } from './stats-charts';
import { dated } from './stats-curves';
import { DashboardPage } from './stats-dashboard';
import {
  daysBehind,
  languageName,
  makerNames,
  type ModelFilter,
  NO_FIGURES,
  sharesOf,
  type SpeedSort,
  STATS_PERIODS,
  type StatsFigures,
  type StatsPeriod,
  type StatsSpan,
  statsAgents,
  type TrendFact,
  trendFacts,
} from './stats-figures';
import { type Choice, hasAny, type PageId, PAGES } from './stats-menu';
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
  placeOf: () => 'unknown',
  saving: false,
  isSaving: () => false,
  apply: async () => undefined,
};

/** Reads the figures of the wanted periods and days; from where, and when anew, is its own affair. */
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

const ofDays = (count: StatsPeriod) => (count === 1 ? t('1 day') : t('{{count}} days', { count }));
/** A period with the last day of its figures. */
const until = (count: StatsPeriod, day: string) => `${ofDays(count)} · ${day}`;
/** The last days in words: a choice of one is as wide whichever it is. */
function dayWords(): string[] {
  const today = { to: new Date().toISOString().slice(0, 10) };
  return Array.from({ length: LONGEST }, (_, ago) => dated(today, ago));
}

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
  return (
    <div className="pubstats-tools" data-line={line ? '' : undefined} data-many={many ? '' : undefined}>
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
  const [period, setPeriod] = useState<StatsPeriod>(1);
  /** One before the newest. */
  const [chosenDay, setDay] = useState<string | null>(null);
  const [today, setToday] = useState<StatsFigures | null>(null);
  const [agent, setAgent] = useState('all');
  const [models, setModels] = useState('all');
  const [sort, setSort] = useState<SpeedSort | null>(null);
  const [spans, setSpans] = useState<Partial<Record<PageId, StatsPeriod>>>({});
  const [spoken, setSpoken] = useState('all');
  const [fact, setFact] = useState<TrendFact>('kept');
  const [opened, setOpened] = useState<OpenedValue | null>(null);
  const [model, setModel] = useState<string | null>(null);
  const routes = person?.routes ?? NOBODY;

  const { title, hint, choices: offered, curves, has } = PAGES[page];
  const days = offered.includes('day') ? 1 : curves ? (spans[page] ?? LONGEST) : period;
  const isDay = days === 1 && !curves;
  // The newest day with figures is not today before the first report of it.
  const newestDay = today && (today.days[0] ?? today.to);
  const pickedDay = chosenDay && today?.days.includes(chosenDay) ? chosenDay : null;
  const day = pickedDay ?? newestDay;
  // One day has no course of its own: its curves are the end of the seven days'.
  const from: StatsSpan = isDay && day && day !== today?.to ? day : curves && days === 1 ? 7 : days;
  /** What is chosen; the newest day is, whichever that comes to be. */
  const about: StatsSpan = (isDay && pickedDay) || days;
  // With nothing for the page in this period, the longest one tells whether there is any at all.
  const [isBare, setBare] = useState(false);
  // The figures of today name the days there are.
  const wanted: StatsSpan[] = isDay && from !== 1 ? [1, from] : [from];
  if (isBare && from !== LONGEST) wanted.push(LONGEST);
  const figures = useFigures(person?.api, wanted);
  const newest = figures.of(1);
  // The day in sight may be another with it: this pass is done over at once.
  const isNewToday = typeof newest === 'object' && newest !== today;
  if (isNewToday) setToday(newest);
  const found = figures.of(from);
  const bare = typeof found === 'object' && !has(found);
  if (bare !== isBare) setBare(bare);
  const longest = figures.of(LONGEST);
  const answer = bare && longest === undefined ? undefined : found;
  const isCollecting = bare && typeof longest === 'object' && !hasAny(longest);
  const isElsewhere = bare && (typeof longest === 'object' ? has(longest) : !hasAny(found));
  /** The page has nothing but a word in its middle. */
  const isEmpty = typeof answer === 'string' || (bare && answer !== undefined);
  // What the page stood on last. Until those of another period or day are there, its places stay and its words are bars. One
  // without the page's figures shows nothing, and another page stands on none but its own.
  const held = useRef<{ page: PageId; figures: StatsFigures; about: StatsSpan } | null>(null);
  if (!isNewToday) {
    if (typeof answer === 'object') held.current = { page, figures: answer, about };
    else if (answer || held.current?.page !== page) held.current = null;
  }
  const standing = held.current && has(held.current.figures) ? held.current : null;
  const ready = models !== 'ready' || routes.ready;
  const loading = !ready || (answer === undefined && standing?.about !== about);
  /** Nothing is known of the page yet, or not which of its models are wanted. */
  const isBlank = loading && (!ready || !standing);
  const shown = isBlank ? placeholderFigures() : held.current?.figures;
  // Once figures of a period ended before today, the width of its choice counts with their day, whatever is loading.
  const [isBehind, setBehind] = useState(false);
  const lasts = [newestDay, typeof about === 'number' && typeof answer === 'object' && answer.to];
  if (!isBehind && lasts.some((to) => to && daysBehind({ to }))) setBehind(true);

  const agents = useMemo(() => statsAgents(routes.agents, shown, agent), [routes.agents, shown, agent]);
  // Kept code alone is told by language, of all agents together.
  const told = typeof answer === 'object' ? answer : held.current?.figures;
  const languages = told?.languages ?? [];
  const lang = page === 'speed' && languages.some((one) => one.lang === spoken) ? spoken : 'all';
  // Kept code leads, with figures or before the first of them: another fact is never shown in its place.
  const facts: TrendFact[] =
    shown && page === 'speedTrend' ? ['kept', ...trendFacts(shown).filter((one) => one !== 'kept')] : [];
  const trend = facts.includes(fact) ? fact : 'kept';
  const choices: ReadonlyArray<Choice | 'view'> = [
    ...(facts.length > 1 ? (['view'] as const) : []),
    ...offered.filter((one) => (one === 'lang' ? loading || languages.length > 0 : one !== 'agent' || lang === 'all')),
  ];

  const goTo = (next: PageId) => {
    setPage(next);
    setOpened(null);
    setModel(null);
    onPage?.(next);
  };
  /** From a field of the dashboard: its page says the same, of that day and of all. */
  const goOn = (next: PageId) => {
    setPeriod(1);
    setAgent('all');
    setModels('all');
    setSpoken('all');
    goTo(next);
  };

  const makers = useMemo(() => {
    const found = new Set(told ? sharesOf(told).map(({ maker }) => maker) : []);
    return makerNames().filter(({ id }) => !found.size || found.has(id) || id === models);
  }, [told, models]);
  const filterOf = (user?: string): ModelFilter | undefined => {
    if (isBlank || models === 'all' || !choices.includes('models')) return undefined;
    return models === 'ready' ? ({ model }) => routes.runs(model, user) : ({ maker }) => maker === models;
  };

  const body = () => {
    if (answer === 'offline') {
      return <Empty text={t('Not connected')} action={t('Try again')} onAction={figures.again} />;
    }
    // The newest day may still come to have them.
    if (answer && (isCollecting || (isElsewhere && isDay && !pickedDay))) return collecting();
    if (answer && isElsewhere) return <Empty text={isDay ? t('No data on this day') : t('No data in this period')} />;
    const known = answer === 'few' ? null : shown;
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
      filter: filterOf(),
      filterOf,
      agent,
      sort,
      onSort: setSort,
      routes,
      onConnectProvider: () => person?.onLeave('providers'),
    };
    switch (page) {
      case 'dashboard':
        return (
          <DashboardPage
            view={view}
            over={typeof from === 'string'}
            onPage={goOn}
            onDiscipline={(key) => {
              setSort({ key, turned: false });
              goOn('speed');
            }}
          />
        );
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
        return <SpeedTrendPage view={view} days={days} fact={trend} opened={model} />;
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
        return <ValueTrendPage figures={view.figures} days={days} opened={opened} />;
      case 'extensions':
        return <ExtensionsPage figures={view.figures} api={person?.api} onInstall={() => person?.onLeave('plugins')} />;
      case 'connectors':
        return <ConnectorsPage figures={view.figures} onLeave={() => person?.onLeave()} />;
    }
  };

  const [lastDays] = useState(dayWords);
  const ofDay = (one: string) => ({ value: one, label: dated({ to: one }, 0) });
  /** A phone's line has room for the longest words of all its choices at once; in other languages it has not. */
  const isBrief = phone && /^(ja|ko|zh)/.test(uiFormatLocale());
  /** A choice as a list, `width` px wide or as wide as its room, and more where its words need it: the same whichever is
   *  chosen, as one that grew with its word would move the others. */
  const choose = (which: Choice | 'view', width?: number) => {
    // Of a list of names what stands for all of them is whole, and what stands for some where few share the line.
    const least = offered.length > 3 || size === 'tight' || !person ? 1 : 2;
    const forNames = (options: ReadonlyArray<{ label: string }>) =>
      options.slice(0, isBrief ? undefined : least).map((one) => one.label);
    const list = <T extends string>(
      label: string,
      value: T,
      options: ReadonlyArray<{ value: T; label: string; description?: string }>,
      onChange: (value: T) => void,
      words = forNames(options)
    ) => (
      <Select<T>
        key={which}
        label={label}
        width={width}
        words={words}
        value={value}
        options={options}
        onChange={onChange}
      />
    );
    switch (which) {
      case 'view':
        return list(
          t('View'),
          trend,
          facts.map((key) => {
            const { name, tip } = speedFacts()[key];
            return { value: key, label: name, description: tip };
          }),
          setFact,
          facts.map((key) => speedFacts()[key].name)
        );
      case 'period': {
        // Curves tell where they end. Elsewhere figures that do not reach today are told by their last day.
        const lastOf = (to?: string | null) => (to && !curves && daysBehind({ to }) ? dated({ to }, 0) : '');
        const old = loading ? '' : lastOf(shown?.to);
        const newest = lastOf(newestDay) || ofDays(1);
        return list(
          t('Period'),
          String(about),
          [
            { value: '1', label: newest },
            ...(pickedDay && !curves ? [ofDay(pickedDay)] : []),
            ...STATS_PERIODS.slice(1).map((count) => ({
              value: String(count),
              label: count === about && old ? until(count, old) : ofDays(count),
            })),
          ],
          (value) => {
            const chosen = STATS_PERIODS.find((count) => String(count) === value) ?? 1;
            if (curves) setSpans((now) => ({ ...now, [page]: chosen }));
            else setPeriod(chosen);
            if (!curves && value === '1') setDay(null);
          },
          [
            ...STATS_PERIODS.map(ofDays),
            newest,
            // Curves have no dates in it: it is as wide where it stands in the same place as on the other pages.
            ...(curves && offered.length > 1 ? [] : lastDays),
            ...(isBehind && !curves ? lastDays.map((day) => until(LONGEST, day)) : []),
          ]
        );
      }
      case 'day': {
        const days = day ? (today?.days.length ? today.days : [day]).map(ofDay) : [{ value: '', label: t('Today') }];
        return list(t('Statistics: Date'), day ?? '', days, (value) => setDay(value === newestDay ? null : value), [
          ...days.map((one) => one.label),
          ...lastDays,
        ]);
      }
      case 'agent':
        return list(
          t('Agent'),
          agent,
          [{ value: 'all', label: t('All agents') }, ...agents.map(({ id, name }) => ({ value: id, label: name }))],
          setAgent
        );
      case 'models':
        return list(
          t('Model'),
          models,
          [
            { value: 'all', label: t('All models') },
            ...(person ? [{ value: 'ready', label: t('Usable models') }] : []),
            ...makers.map(({ id, name }) => ({ value: id, label: name })),
          ],
          setModels
        );
      case 'lang':
        return list(
          t('Language'),
          lang,
          [
            { value: 'all', label: t('All languages') },
            ...languages.map(({ lang: id }) => ({ value: id, label: id === 'other' ? t('Other') : languageName(id) })),
          ],
          setSpoken
        );
    }
  };

  const [size, setSize] = useState<RoomSize>('full');
  const room = (
    <StatsRoom phone={phone} edges={edges} onSize={setSize}>
      <LoadingContext.Provider value={loading}>
        <StatsScroller key={`${page} ${about} ${agent} ${models} ${lang} ${loading}`}>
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
  return { page, goTo, title, hint, isEmpty, choices, choose, size, room };
}
