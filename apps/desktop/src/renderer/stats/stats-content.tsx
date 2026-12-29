// The statistics without a frame: their pages, what is chosen on them and what comes from where. The app's window
// (StatsWindow.tsx) and the page of the web (web/) each put them into a frame of their own.
import { type ReactNode, type RefObject, useLayoutEffect, useMemo, useRef, useState } from 'react';

import type { DayRange } from '../DateRangePicker';
import { t, uiFormatLocale } from '../i18n';
import type { SettingsSection } from '../slash-commands';
import { Select } from '../ui/select';
import { ChartGrounds } from './stats-charts';
import { DashboardPage } from './stats-dashboard';
import {
  type EffortSpeed,
  languageName,
  makerNames,
  type ModelFilter,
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
import { periodName, rangeName } from './stats-format';
import { type Choice, type PageId, PAGES } from './stats-menu';
import {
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
import { Empty, LayoutContext, LoadingContext, NoFigures, type StatsLayout, StatsScroller } from './stats-parts';
import { placeholderFigures } from './stats-placeholder';
import { daysIn, rangeAnswer } from './stats-range';
import { PeriodPick } from './stats-range-picker';
import type { StatsApi, StatsRoutes } from './stats-routes';
import { SweetPage } from './stats-sweet';
import { type OpenedValue, ValuePage, ValueTrendPage } from './stats-value';
import type { SharedFigures, useSharedFigures } from './use-shared-figures';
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
  onSize(size: { width: number; tight: boolean }): void;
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
  useLayoutEffect(() => onSize({ width: size.width, tight }), [onSize, size.width, tight]);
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

/** The figures of the days somebody chose, made once of the same answers. */
function useRangeAnswer(range: DayRange | null, days: ReadonlyArray<SharedFigures | undefined>) {
  const made = useRef<{ range: DayRange; days: typeof days; answer: SharedFigures | undefined } | null>(null);
  if (!range) return undefined;
  if (made.current?.range !== range || days.some((day, at) => day !== made.current?.days[at]))
    made.current = { range, days, answer: rangeAnswer(days, range) };
  return made.current.answer;
}
/** Among the periods: the days one chooses oneself. */
const CUSTOM = 'custom';

/** What stands before the period: which figure the curves show, and a page's own choices. */
type Beside = Choice | 'view';
/** How wide each is on the title's line, and wider where its words need it: a longer one is cut there. */
const WIDE: Record<Beside, number> = { view: 120, models: 120, lang: 120, agent: 132 };
/** On a phone it has what its words need. */
const PHONE_WIDE = 72;

export function useStatsContent({
  first = 'dashboard',
  phone,
  useFigures,
  person,
  edges,
  name,
  onPage,
}: {
  first?: PageId;
  phone: boolean;
  useFigures: UseFigures;
  person?: StatsPerson;
  edges: RoomEdges;
  /** The title, where it may have no room beside the choices. */
  name?: RefObject<HTMLElement | null>;
  /** Another page is opened, from the menu or from a page. */
  onPage?(page: PageId): void;
}) {
  const [page, setPage] = useState<PageId>(first);
  /** One for all pages. */
  const [period, setPeriod] = useState<StatsPeriod>(STATS_PERIODS[0]);
  /** In place of the period: the days somebody chose. */
  const [range, setRange] = useState<DayRange | null>(null);
  const [picking, setPicking] = useState(false);
  /** Those of the open day, which say what days there are to choose from. */
  const [open, setOpen] = useState<StatsFigures | null>(null);
  const [agent, setAgent] = useState('all');
  const [models, setModels] = useState('all');
  const [sort, setSort] = useState<SpeedSort | null>(null);
  const [spoken, setSpoken] = useState('all');
  const [fact, setFact] = useState<TrendFact>('kept');
  const [opened, setOpened] = useState<OpenedValue | null>(null);
  /** The row of model performance that was pressed. */
  const [speed, setSpeed] = useState<Pick<EffortSpeed, 'model' | 'effort'> | null>(null);
  const routes = person?.routes ?? NOBODY;

  const { title, hint, choices: offered, has } = PAGES[page];
  // The open day has no file of its own yet.
  const spans: StatsSpan[] = range ? daysIn(range).map((day) => (day === open?.to ? 1 : day)) : [period];
  const figures = useFigures(person?.api, range || picking ? [...new Set<StatsSpan>([1, ...spans])] : spans);
  const newest = figures.of(1);
  if (typeof newest === 'object' && newest !== open) setOpen(newest);
  const chosen = useRangeAnswer(range, spans.map(figures.of));
  const answer = range ? chosen : figures.of(period);
  const of = range ? `${range.startDay} ${range.endDay}` : `${period}`;
  /** The page has nothing but a word in its middle. */
  const isEmpty = typeof answer === 'string' || (answer !== undefined && !has(answer));
  // What the page stood on last. Until the figures of another period are there, its places stay and its words are bars. One
  // without the page's figures shows nothing, and another page stands on none but its own.
  const held = useRef<{ page: PageId; of: string; figures: StatsFigures } | null>(null);
  if (typeof answer === 'object') held.current = { page, of, figures: answer };
  else if (answer || held.current?.page !== page) held.current = null;
  const standing = held.current && has(held.current.figures) ? held.current.figures : null;
  const ready = models !== 'ready' || routes.ready;
  const loading = !ready || (answer === undefined && !(standing && held.current?.of === of));
  /** Nothing is known of the page yet, or not which of its models are wanted. */
  const isBlank = loading && (!ready || !standing);
  const shown = isBlank ? placeholderFigures(period) : held.current?.figures;

  const agents = useMemo(() => statsAgents(routes.agents, shown, agent), [routes.agents, shown, agent]);
  // Kept code alone is told by language, of all agents together.
  const told = typeof answer === 'object' ? answer : held.current?.figures;
  const languages = told?.languages ?? [];
  const lang = page === 'speed' && languages.some((one) => one.lang === spoken) ? spoken : 'all';
  // Kept code leads, with figures or before the first of them: another fact is never shown in its place.
  const facts: TrendFact[] =
    shown && page === 'speedTrend' ? ['kept', ...trendFacts(shown).filter((one) => one !== 'kept')] : [];
  const trend = facts.includes(fact) ? fact : 'kept';
  const choices: readonly Beside[] = [
    ...(facts.length > 1 ? (['view'] as const) : []),
    ...offered.filter((one) => one !== 'lang' || loading || languages.length > 0),
  ];

  const goTo = (next: PageId) => {
    setPage(next);
    setOpened(null);
    setSpeed(null);
    onPage?.(next);
  };
  /** From a field of the dashboard: its page says the same, of those days and of all. */
  const goOn = (next: PageId) => {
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
    if (!shown || isEmpty) return <NoFigures />;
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
      figures: shown,
      agents,
      filter: filterOf(),
      filterOf,
      agent,
      sort,
      onSort: setSort,
      routes,
      isOwn: Boolean(person),
      onConnectProvider: () => person?.onLeave('providers'),
    };
    switch (page) {
      case 'dashboard':
        return (
          <DashboardPage
            view={view}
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
            onOpen={(pressed, sorted) => {
              goTo('speedTrend');
              setFact(sorted);
              setSpeed(pressed);
            }}
          />
        );
      case 'speedTrend':
        return <SpeedTrendPage view={view} fact={trend} opened={speed} />;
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
        return <ValueTrendPage view={view} opened={opened} />;
      case 'extensions':
        return <ExtensionsPage view={view} api={person?.api} onInstall={() => person?.onLeave('plugins')} />;
      case 'connectors':
        return <ConnectorsPage view={view} onLeave={() => person?.onLeave()} />;
    }
  };

  /** Under the period: between the title's line and the page, which on a phone makes room for it. */
  const days = range && <p className="pubstats-days">{rangeName(range)}</p>;

  /** A phone's line has room for the longest words of all its choices at once; in other languages it has not. */
  const isBrief = phone && /^(ja|ko|zh)/.test(uiFormatLocale());
  /** A choice as a list, `width` px wide or as wide as its room, and more where its words need it: the same whichever is
   *  chosen, as one that grew with its word would move the others. */
  const choose = (which: Beside | 'period', width?: number) => {
    // Of a list of names what stands for all of them is whole, and what stands for some where few share the line.
    const least = choices.length > 2 || line.tight || !person ? 1 : 2;
    const forNames = (options: ReadonlyArray<{ label: string }>) =>
      options.slice(0, isBrief ? undefined : least).map((one) => one.label);
    const list = <T extends string>(
      label: string,
      value: T,
      options: ReadonlyArray<{ value: T; label: string; description?: string }>,
      onChange: (value: T) => void,
      { words = forNames(options), disabled }: { words?: readonly string[]; disabled?: boolean } = {}
    ) => (
      <Select<T>
        key={which}
        label={label}
        width={width}
        words={words}
        value={value}
        options={options}
        disabled={disabled}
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
          { words: facts.map((key) => speedFacts()[key].name) }
        );
      case 'period': {
        const periods = [
          ...STATS_PERIODS.map((one) => ({ value: `${one}`, label: periodName(one) })),
          { value: CUSTOM, label: t('Custom') },
        ];
        return (
          <PeriodPick
            key={which}
            range={range}
            note={!phone && days}
            bounds={open}
            picking={picking}
            onApply={(days) => {
              setRange(days);
              setPicking(false);
            }}
            onClose={() => setPicking(false)}
          >
            {list(
              t('Period'),
              range || picking ? CUSTOM : `${period}`,
              periods,
              (value) => {
                setPicking(value === CUSTOM);
                if (value === CUSTOM) return;
                setRange(null);
                setPeriod(STATS_PERIODS.find((one) => `${one}` === value) ?? period);
              },
              // In long words the last one is cut on a phone, and not the title: the days are told under it.
              {
                words: periods.slice(0, phone && !isBrief ? STATS_PERIODS.length : undefined).map(({ label }) => label),
              }
            )}
          </PeriodPick>
        );
      }
      case 'agent':
        return list(
          t('Agent'),
          lang === 'all' ? agent : 'all',
          [{ value: 'all', label: t('All agents') }, ...agents.map(({ id, name }) => ({ value: id, label: name }))],
          setAgent,
          // What a language is told of is that of all agents: the choice keeps its place.
          { disabled: lang !== 'all' }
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

  const [line, setLine] = useState({ width: 0, tight: false });
  /** The page and the width at which the title would be cut beside the choices: they have a line of their own there. */
  const [crowded, setCrowded] = useState('');
  const here = `${page} ${line.width}`;
  useLayoutEffect(() => {
    if (name?.current && name.current.scrollWidth > name.current.clientWidth) setCrowded(here);
  });
  const isBelow = (line.tight && choices.length > 1) || (choices.length > 0 && crowded === here);
  const head = (
    <div className="pubstats-tools">
      {!isBelow && choices.map((one) => choose(one, phone ? PHONE_WIDE : WIDE[one]))}
      {choose('period', 88)}
    </div>
  );
  const below = (
    <>
      {phone && days}
      {isBelow && (
        <div className="pubstats-tools" data-line="">
          {choices.map((one) => choose(one))}
        </div>
      )}
    </>
  );
  const room = (
    <StatsRoom phone={phone} edges={edges} onSize={setLine}>
      <LoadingContext.Provider value={loading}>
        <StatsScroller key={`${page} ${of} ${agent} ${models} ${lang} ${loading}`}>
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
  /** `head`: the choices on the title's line; `below`: what has a line of its own under it. */
  return { page, goTo, title, hint, since: figures.since, head, below, room };
}
