import { type DeferredModule, deferredModule } from '../deferred-module';
import { t } from '../i18n';
import type { ComposerPanel } from './contract';

interface PanelEntry {
  title(): string;
  /** Loaded as the pointer or the focus reaches an element that opens it. */
  module: DeferredModule<{ default: ComposerPanel }>;
}

const panel = (title: PanelEntry['title'], load: () => Promise<{ default: ComposerPanel }>): PanelEntry => ({
  title,
  module: deferredModule(load),
});

/** The panels the composer's elements open over the island, a file each. */
export const COMPOSER_PANELS = {
  project: panel(
    () => t('Project'),
    () => import('./project')
  ),
  outputs: panel(
    () => t('Outputs'),
    () => import('./outputs')
  ),
  usage: panel(
    () => t('Usage'),
    () => import('./usage')
  ),
  context: panel(
    () => t('Context'),
    () => import('./context')
  ),
  time: panel(
    () => t('Working time'),
    () => import('./time')
  ),
  others: panel(
    () => t('Other conversations'),
    () => import('./others')
  ),
  pull: panel(
    () => t('Pull request'),
    () => import('./pull')
  ),
  schedule: panel(
    () => t('Schedules'),
    () => import('./schedule')
  ),
  studio: panel(
    () => t('Studio'),
    () => import('./studio')
  ),
} satisfies Record<string, PanelEntry>;
export type ComposerPanelId = keyof typeof COMPOSER_PANELS;

const IN_USAGE = ['tokens', 'speed', 'cache', 'cost'];

/** The panel an element opens; null for one that has none of its own. */
export function panelOf(element: string): ComposerPanelId | null {
  if (IN_USAGE.includes(element) || element.startsWith('usage:')) return 'usage';
  return Object.hasOwn(COMPOSER_PANELS, element) ? (element as ComposerPanelId) : null;
}
