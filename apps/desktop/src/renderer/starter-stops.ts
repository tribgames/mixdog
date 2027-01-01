import { isSshConnectionWindow } from './desktop-connection';
import { desktopFeatureEnabled, desktopSidebarDestinationEnabled } from './desktop-feature-config';
import { t } from './i18n';
import { capabilityBlockedRemotely } from './settings/remote-capability-guard';

/** The sections of the tour. Those a finished tour completes are stored under these names. */
export type StepId = 'provider' | 'project' | 'workflow' | 'remote' | 'extensions' | 'mixy';

/** One place the tour points at. */
export interface StarterStop {
  id: string;
  section: StepId;
  /** The section's name, as the card and the checklist have it. */
  sectionLabel: string;
  /** CSS selector, or selectors in priority order; the first VISIBLE match is spotlighted. */
  target: string | readonly string[];
  title: string;
  body: string;
  /** The spotlighted control is live: it does its real work, and the tour carries on once what it opened is closed. */
  action?: boolean;
  /** The side view it stands in. */
  view?: 'projects' | 'workflows' | 'extensions' | 'agents';
  /** The page of Settings it stands in. */
  settings?: 'providers' | 'connection';
}

/** Neither in a side view nor in Settings: whether such a control is there is known at once. */
export const standsInConversation = (stop: StarterStop): boolean => !stop.view && !stop.settings;

/** Every stop this window can have, in the order of the tour. */
export function starterStops(): StarterStop[] {
  const stops: StarterStop[] = [
    {
      id: 'provider',
      section: 'provider',
      sectionLabel: t('Providers'),
      target: '.settings-provider-cards',
      title: t('Connect a provider'),
      body: t('Sign in with a subscription you already have.'),
      action: true,
      settings: 'providers',
    },
    {
      id: 'project-add',
      section: 'project',
      sectionLabel: t('Projects'),
      target: '.session-panel-action.projects-add',
      title: t('Add a project folder'),
      body: t('Press + and pick a folder to work in. You can also chat without one.'),
      action: true,
      view: 'projects',
    },
    // The session panel's Info has the picker while it shows.
    {
      id: 'project-pick',
      section: 'project',
      sectionLabel: t('Projects'),
      target: ':is(.composer-project-context, .session-rail .session-rail-select)',
      title: t('Project to work in'),
      body: t('Pick it here when you start a new task.'),
      action: true,
    },
    {
      id: 'agents',
      section: 'workflow',
      sectionLabel: t('Agents'),
      target: '.workflows-packs ~ section.workflows-models:last-of-type .schedules-row',
      title: t('Agents'),
      body: t('They share large tasks. Turn on the ones you want and pick their models.'),
      view: 'workflows',
    },
    {
      id: 'maintainer',
      section: 'workflow',
      sectionLabel: t('Agents'),
      target: '[data-agent-id="maintainer"]',
      title: t('Maintainer'),
      body: t('It summarizes conversations and tidies memory in the background. A cheap model is enough.'),
      action: true,
      view: 'workflows',
    },
    // A New Task picks it in its context bar or, beside the session panel, in
    // the panel's Info; a session tab shows it in the route label and sets it
    // from the model menu (the "simple" composer style shows no label).
    {
      id: 'delegation',
      section: 'workflow',
      sectionLabel: t('Agents'),
      target: [
        ':is(.orchestration-mode-select, .session-rail [data-route-choice="orchestration-mode"])',
        '.composer-route-label',
        ':is(.composer-item, .composer-model-line-controls) .model-trigger',
      ],
      title: t('Delegation mode'),
      body: t('How much work goes to the agents. Leave it on {{mode}} at first.', { mode: t('Collaborative') }),
    },
    {
      id: 'remote',
      section: 'remote',
      sectionLabel: t('Connect your phone'),
      target: '[data-connect-device]',
      title: t('Connect a device'),
      body: t("Follow and continue this PC's tasks on your phone or another PC."),
      action: true,
      settings: 'connection',
    },
    {
      id: 'extensions',
      section: 'extensions',
      sectionLabel: t('Extensions'),
      target: '.extensions-pane[data-surface-active="true"] .settings-group',
      title: t('Turn on what you need'),
      body: t('Office, Browser, Memory: turn on only what you will use.'),
      action: true,
      view: 'extensions',
    },
    {
      id: 'mixy',
      section: 'mixy',
      sectionLabel: t('Representative bot'),
      target: '[data-mixy-create]',
      title: t('Create representative bot'),
      body: t('It handles automations such as schedules and webhooks. Just give it a name and a model.'),
      action: true,
      view: 'agents',
    },
  ];
  return stops.filter(({ section, view, settings }) => {
    if (section === 'provider' && capabilityBlockedRemotely('saveProviderApiKey')) return false;
    if (view === 'agents') return desktopFeatureEnabled(view);
    if (view) return desktopSidebarDestinationEnabled(view);
    // A server window has the providers and the connections of the desktop it runs on.
    return !settings || (desktopFeatureEnabled('settings') && !isSshConnectionWindow());
  });
}
