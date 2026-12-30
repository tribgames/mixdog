// The statistics without a frame: their pages, what is chosen on them and what comes from where. The app's window
// (StatsWindow.tsx) and the page of the web (web/) each put them into a frame of their own.
import { type ReactNode, type RefObject, useEffect, useLayoutEffect, useMemo, useRef, useState } from 'react';

import type { DayRange } from '../DateRangePicker';
import { t, uiFormatLocale } from '../i18n';
import type { SettingsSection } from '../slash-commands';
import { Select } from '../ui/select';
import { ChartGrounds } from './stats-charts';
import { DashboardPage } from './stats-dashboard';
import {
  type EffortSpeed,
  makerNames,
  type ModelFilter,
  sharesOf,
  type SpeedSort,
  STATS_PERIODS,
  type StatsFigures,
  type StatsPeriod,
  type StatsSpan,
  statsAgents,
  TREND_FACTS,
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
import { advised, dayAfter, daysIn, rangeAnswer, SWEET_PERIOD } from './stats-range';
import { type DayBounds, PeriodPick } from './stats-range-picker';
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

/** Newer figures do not change a page under the eyes of who has just opened it: they are for the next page, or for who stays
 *  on this one so long. */
const STAY_MS = 4 * 60_000;
interface Standing {
  page: PageId;
  /** Its days. */
  of: string;
  figures: StatsFigures;
  /** The file their recommended efforts are from, where they have none of their own. */
  advice: SharedFigures | undefined;
  /** When newer ones may take their place. */
  until: number;
}

/** The figures of the days somebody chose, made once of the same answers. */
function useRangeAnswer(
  range: DayRange | null,
  days: ReadonlyArray<SharedFigures | undefined>,
  advice: SharedFigures | undefined
) {
  const made = useRef<{ range: DayRange; of: typeof days; answer: SharedFigures | undefined } | null>(null);
  if (!range) return undefined;
  const of = [...days, advice];
  if (made.current?.range !== range || of.some((one, at) => one !== made.current?.of[at]))
    made.current = { range, of, answer: rangeAnswer(days, range, advice) };
  return made.current.answer;
}
/** The days there are to choose from end before the open day, which only the file of 1 day names: those of 7 and 30 days
 *  end on it or before it. The first of them is the earliest that any file names. */
function boundsOf(open: SharedFigures | undefined, others: ReadonlyArray<SharedFigures | undefined>): DayBounds | null {
  if (typeof open !== 'object') return null;
  const to = dayAfter(open.to, -1);
  const [firstDay] = [open, ...others]
    .flatMap((file) => (typeof file === 'object' && file.firstDay ? [file.firstDay] : []))
    .sort();
  return firstDay && firstDay <= to ? { firstDay, to } : null;
}
/** Why there are none to choose from, once the file of the open day is answered. */
function missingBounds(open: SharedFigures | undefined): string | undefined {
  if (open === undefined) return undefined;
  return open === 'offline' ? t('Not connected') : t('Collecting data');
}
/** Among the periods: the days one chooses oneself. */
const CUSTOM = 'custom';

/** What stands before the period: which figure the curves show, and a page's own choices. */
type Beside = Choice | 'view';
/** How wide each is on the title's line, and wider where its words need it: a longer one is cut there. */
const WIDE: Record<Beside, number> = { view: 120, models: 120, agent: 132 };
/** On a phone, and on a line of its own, it has what its words need. */
const LEAST_WIDE = 72;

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
  /** One for all pages, once it is chosen. */
  const [asked, setAsked] = useState<StatsPeriod | null>(null);
  /** In place of the period: the days somebody chose. */
  const [range, setRange] = useState<DayRange | null>(null);
  const [picking, setPicking] = useState(false);
  /** They stand while a file is asked for anew. */
  const [bounds, setBounds] = useState<DayBounds | null>(null);
  const [agent, setAgent] = useState('all');
  const [models, setModels] = useState('all');
  const [sort, setSort] = useState<SpeedSort | null>(null);
  const [fact, setFact] = useState<TrendFact>('kept');
  const [opened, setOpened] = useState<OpenedValue | null>(null);
  /** The row of model performance that was pressed. */
  const [speed, setSpeed] = useState<Pick<EffortSpeed, 'model' | 'effort'> | null>(null);
  const routes = person?.routes ?? NOBODY;

  const { title, hint, choices: offered, opensOn = STATS_PERIODS[0], has } = PAGES[page];
  const period = asked ?? opensOn;
  const spans: StatsSpan[] = range ? daysIn(range) : [period];
  /** The days somebody chose recommend no effort of themselves. */
  const isAdvised = range !== null && page === 'sweet';
  const advisers: StatsSpan[] = isAdvised ? [SWEET_PERIOD] : [];
  const figures = useFigures(person?.api, spans, [...(picking ? [1 as const] : []), ...advisers]);
  const told = boundsOf(figures.of(1), STATS_PERIODS.map(figures.of));
  if (told && (told.to !== bounds?.to || told.firstDay !== bounds.firstDay)) setBounds(told);
  const advice = isAdvised ? figures.of(SWEET_PERIOD) : 'few';
  const chosen = useRangeAnswer(range, spans.map(figures.of), advice);
  const newest = range ? chosen : figures.of(period);
  const of = range ? `${range.startDay} ${range.endDay}` : `${period}`;
  // What the page stands on: the newest there was when it was opened or its days were chosen, for as long as somebody reads
  // it. Until the figures of another period are there, its places stay and its words are bars. One without the page's
  // figures shows nothing, and another page stands on none but its own. Recommended efforts that were not to be had come to
  // the figures that stand there as soon as they are.
  const held = useRef<Standing | null>(null);
  if (typeof newest === 'object') {
    const now = held.current;
    const stands =
      now?.page === page &&
      now.of === of &&
      (now.figures === newest || (Date.now() < now.until && (has(now.figures) || !has(newest))));
    if (!stands) held.current = { page, of, figures: newest, advice, until: Date.now() + STAY_MS };
    else if (typeof advice === 'object' && typeof now.advice !== 'object')
      held.current = { ...now, figures: advised(now.figures, advice), advice };
  } else if (newest || held.current?.page !== page) held.current = null;
  const answer = typeof newest === 'object' ? held.current?.figures : newest;
  const [, setTurn] = useState(0);
  // biome-ignore lint/correctness/useExhaustiveDependencies: what is held is new with the page and its days
  useEffect(() => {
    const now = held.current;
    if (typeof newest !== 'object' || !now || now.figures === newest) return undefined;
    const turn = setTimeout(() => {
      now.until = 0;
      setTurn((count) => count + 1);
    }, now.until - Date.now());
    return () => clearTimeout(turn);
  }, [newest, page, of]);
  /** The page has nothing but a word in its middle. */
  const isEmpty = typeof answer === 'string' || (answer !== undefined && !has(answer));
  const known = held.current?.figures;
  const isStanding = known !== undefined && has(known);
  const ready = models !== 'ready' || routes.ready;
  /** Whether any are held is known in a moment: until then nothing on the page changes. */
  const isLooking = answer === undefined && ![...spans, ...advisers].some(figures.isAwaited);
  const loading = !ready || (answer === undefined && !isLooking && !(isStanding && held.current?.of === of));
  /** Nothing is known of the page yet, or not which of its models are wanted. */
  const isBlank = loading && (!ready || !isStanding);
  const shown = isBlank ? placeholderFigures(period) : known;

  const agents = useMemo(() => statsAgents(routes.agents, shown, agent), [routes.agents, shown, agent]);
  // Kept code leads, with figures or before the first of them: another fact is never shown in its place.
  const facts: TrendFact[] =
    shown && page === 'speedTrend' ? ['kept', ...trendFacts(shown).filter((one) => one !== 'kept')] : [];
  const trend = facts.includes(fact) ? fact : 'kept';
  const choices: readonly Beside[] = [...(page === 'speedTrend' ? (['view'] as const) : []), ...offered];

  const goTo = (next: PageId) => {
    held.current = null;
    setPage(next);
    setOpened(null);
    setSpeed(null);
    onPage?.(next);
  };
  /** From a field of the dashboard: its page is of all agents and models too. */
  const goOn = (next: PageId) => {
    setAgent('all');
    setModels('all');
    goTo(next);
  };

  const makers = useMemo(() => {
    const found = new Set(known ? sharesOf(known).map(({ maker }) => maker) : []);
    return makerNames().filter(({ id }) => !found.size || found.has(id) || id === models);
  }, [known, models]);
  const filterOf = (user?: string): ModelFilter | undefined => {
    if (isBlank || models === 'all' || !choices.includes('models')) return undefined;
    return models === 'ready' ? ({ model }) => routes.runs(model, user) : ({ maker }) => maker === models;
  };

  const body = () => {
    if (answer === 'offline') {
      return <Empty text={t('Not connected')} action={t('Try again')} onAction={figures.again} />;
    }
    if (!shown && isLooking) return null;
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
  /** A choice as a list, `width` px wide, and more where its words need it: the same whichever is
   *  chosen, as one that grew with its word would move the others. */
  const choose = (which: Beside | 'period', width: number) => {
    // Of a list of names what stands for all of them is whole, and what stands for some where the line has room for it.
    const least = person && choices.length <= 2 && (isBelow || !line.tight) ? 2 : 1;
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
          { words: TREND_FACTS.map((key) => speedFacts()[key].name), disabled: facts.length < 2 }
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
            bounds={bounds}
            missing={missingBounds(figures.of(1))}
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
                setAsked(STATS_PERIODS.find((one) => `${one}` === value) ?? period);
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
          agent,
          [{ value: 'all', label: t('All agents') }, ...agents.map(({ id, name }) => ({ value: id, label: name }))],
          setAgent
        );
      case 'models': {
        const all = [
          { value: 'all', label: t('All models') },
          ...(person ? [{ value: 'ready', label: t('Usable models') }] : []),
        ];
        const named = (some: typeof makers) => [...all, ...some.map(({ id, name }) => ({ value: id, label: name }))];
        // As wide with every maker: which of them the figures have may change.
        return list(t('Model'), models, named(makers), setModels, { words: forNames(named(makerNames())) });
      }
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
      {!isBelow && choices.map((one) => choose(one, phone ? LEAST_WIDE : WIDE[one]))}
      {choose('period', 88)}
    </div>
  );
  const below = (
    <>
      {phone && days}
      {isBelow && (
        <div className="pubstats-tools" data-line="">
          {choices.map((one) => choose(one, LEAST_WIDE))}
        </div>
      )}
    </>
  );
  const room = (
    <StatsRoom phone={phone} edges={edges} onSize={setLine}>
      <LoadingContext.Provider value={loading}>
        <StatsScroller key={`${page} ${of} ${agent} ${models} ${loading}`}>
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
  // Without any figures the page says itself that the server is out of reach.
  const since = answer === 'offline' ? null : figures.since;
  /** `head`: the choices on the title's line; `below`: what has a line of its own under it. */
  return { page, goTo, title, hint, since, head, below, room };
}
