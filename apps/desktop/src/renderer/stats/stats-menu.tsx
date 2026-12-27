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
import { hasDays, sharesOf, type StatsFigures, sweetsOf, trendFacts } from './stats-figures';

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
export type Choice = 'period' | 'agent' | 'models' | 'lang';

export interface MenuPage {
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

/** Whether any page has something: before the first report there is nothing on all of them. */
export const hasAny = (figures: StatsFigures): boolean =>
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
        choices: ['period'],
        has: hasAny,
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
        hint: t('Of all connected subscriptions'),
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
export const PAGES = Object.fromEntries(MENU.flatMap(({ pages }) => pages).map((page) => [page.id, page])) as Record<
  PageId,
  MenuPage
>;

export function StatsMenu({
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
