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

import { t } from '../i18n';
import { sharesOf, type StatsFigures, type StatsPeriod, sweetsOf, trendFacts } from './stats-figures';

export type PageId =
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
/** What can be chosen on a page beside the period, which every one has. */
export type Choice = 'agent' | 'models';

export interface MenuPage {
  id: PageId;
  label: string;
  title: string;
  /** What the title means, where the page's figures are named by nothing else. */
  hint?: string;
  icon: LucideIcon;
  /** In one order on every page. */
  choices: readonly Choice[];
  /** The days it opens on until somebody chooses a period; the shortest one without it. */
  opensOn?: StatsPeriod;
  /** Whether there is anything on it yet. */
  has(figures: StatsFigures): boolean;
}

const some = (lists: ReadonlyMap<string, readonly unknown[]>) => [...lists.values()].some(({ length }) => length > 0);
const VALUE = t('Full limit at API prices and standard speed, against the plan price');

/** Whether any page has something: before the first report there is nothing on all of them. */
const hasAny = (figures: StatsFigures): boolean =>
  MENU.some(({ pages }) => pages.some(({ has }) => has !== hasAny && has(figures)));

export const MENU: ReadonlyArray<{ label: string; pages: readonly MenuPage[] }> = [
  {
    label: '',
    pages: [
      {
        id: 'dashboard',
        label: t('Dashboard'),
        title: t('Dashboard'),
        icon: LayoutDashboard,
        choices: [],
        has: hasAny,
      },
      {
        id: 'picks',
        label: t('Recommended models'),
        title: t('Recommended models'),
        hint: t("By share of each agent's requests"),
        icon: ThumbsUp,
        choices: ['models'],
        has: ({ share }) => [...share].some(([agent, { length }]) => agent !== 'all' && length > 0),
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
        choices: ['models'],
        has: (figures) => sharesOf(figures).length > 0,
      },
      {
        id: 'speed',
        label: t('Performance'),
        title: t('Model performance'),
        icon: Gauge,
        choices: ['models', 'agent'],
        has: ({ speed }) => some(speed),
      },
      {
        id: 'speedTrend',
        label: t('Daily trends'),
        title: t('Daily trends'),
        icon: Activity,
        choices: ['models'],
        has: (figures) => trendFacts(figures).length > 0,
      },
      {
        id: 'sweet',
        label: t('Recommended effort'),
        title: t('Recommended effort'),
        hint: t('The effort that keeps the same code for the least of the limit, over the last 30 days'),
        icon: Target,
        choices: ['models'],
        has: (figures) => sweetsOf(figures).length > 0,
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
        hint: t('Of all connected subscriptions'),
        icon: LayoutPanelLeft,
        choices: [],
        opensOn: 30,
        has: ({ plans }) => plans.length > 0,
      },
      {
        id: 'mix',
        label: t('Combinations'),
        title: t('Plan combinations'),
        icon: Layers,
        choices: [],
        opensOn: 30,
        has: ({ mix }) => mix.length > 0,
      },
      {
        id: 'value',
        label: t('Statistics: Value'),
        title: t('Plan value'),
        hint: VALUE,
        icon: Coins,
        choices: [],
        opensOn: 30,
        has: ({ value }) => value.length > 0,
      },
      {
        id: 'valueTrend',
        label: t('Statistics: Value over time'),
        title: t('Value over time'),
        hint: VALUE,
        icon: ChartLine,
        choices: [],
        opensOn: 30,
        has: ({ value }) => value.length > 0,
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
        choices: [],
        has: ({ extensions }) => extensions.length > 0,
      },
      {
        id: 'connectors',
        label: t('Connectors'),
        title: t('Connectors'),
        icon: Plug,
        choices: [],
        has: ({ connectors }) => connectors.length > 0,
      },
    ],
  },
];
export const PAGES = Object.fromEntries(MENU.flatMap(({ pages }) => pages).map((page) => [page.id, page])) as Record<
  PageId,
  MenuPage
>;

export function StatsMenu({
  page,
  phone = false,
  onPage,
}: {
  page?: PageId;
  phone?: boolean;
  onPage(page: PageId): void;
}) {
  return (
    <nav className={phone ? 'pubstats-menu is-phone' : 'pubstats-menu'} aria-label={t('Statistics')}>
      {MENU.map(({ label, pages }) => (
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
    </nav>
  );
}
