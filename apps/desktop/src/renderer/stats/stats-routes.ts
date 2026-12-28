// The recommended models against what this person has: which of them the app can run for an agent, which already do its
// work, and setting one for it.
import { useMemo, useState } from 'react';

import type { DesktopApi, DesktopModelOption, DesktopModelSelection } from '../../shared/contract';
import { modelRouteWrite } from '../../shared/model-route-write';
import { hostRouteAutoEffort, readEffortAuto, routeAutoEffortActive, useAutoEffortState } from '../auto-effort-store';
import type { RecordValue } from '../desktop-types';
import { t } from '../i18n';
import { connectedProviderEntries, filterConfiguredModels } from '../model-catalog';
import { routeOption } from '../model-route-utils';
import { showErrorToast } from '../notifications';
import { normalizeModelOptions } from '../provider-display';
import { record } from '../record-utils';
import { announceSetupChange } from '../setup-change-refresh';
import { acknowledgeLeadRoute, useSidebarReferences } from '../sidebar-reference-cache';
import { subscriptionLabel } from '../subscription-providers';
import { agentRosterOf, agentRouteSummary, ownRoute } from '../workflows-agent-rows';
import { leadRouteFrom, useLeadMainRoute } from '../workflows-main-route';
import { routeEditorModels } from '../workflows-editors';

const ROUTE_KEYS = ['agents', 'webSearchRoute', 'webSearchModels', 'providerSetup', 'quickProviderModels'] as const;

export type StatsApi = Partial<DesktopApi>;

interface Recommended {
  model: string;
  effort?: string;
}
interface RouteWrite {
  provider: string;
  model: string;
  effort?: string;
}

/** How a recommendation stands for an agent: not known yet, nothing connected runs it, to be set, or what it runs on. */
type PickPlace = 'unknown' | 'elsewhere' | 'free' | 'used';

/** One id for a model whoever serves it: without the route, the date and the "latest" a provider adds, dots as dashes. */
const publicId = (model: string) =>
  (model.split('/').at(-1) ?? '')
    .toLowerCase()
    .replace(/[._]/g, '-')
    .replace(/-(?:\d{8}|\d{4}-\d{2}-\d{2}|latest)$/, '');

export const sameModel = (one: string, other: string) => Boolean(one) && publicId(one) === publicId(other);

const takesEffort = (option: DesktopModelOption, effort = '') =>
  !option.notApplicable?.includes('effort') && option.effortOptions.some(({ value }) => value === effort);

/** What runs `wanted` here: at the provider the agent is on, else a subscription, else an external agent, else a key. */
function optionFor(wanted: Recommended, options: readonly DesktopModelOption[], current: RecordValue) {
  const place = ({ provider, runner }: DesktopModelOption) => {
    if (provider === current.provider) return 0;
    if (runner === 'acp') return 2;
    return subscriptionLabel(provider) ? 1 : 3;
  };
  return options.filter(({ model }) => sameModel(model, wanted.model)).sort((a, b) => place(a) - place(b))[0];
}

/** The route that runs `wanted` here; an effort its provider does not offer is left to it. null: nothing connected runs
 *  the model. */
export function routeFor(
  wanted: Recommended,
  options: readonly DesktopModelOption[],
  current: RecordValue = {}
): RouteWrite | null {
  const option = optionFor(wanted, options, current);
  if (!option) return null;
  const { provider, model } = option;
  return { provider, model, ...(takesEffort(option, wanted.effort) ? { effort: wanted.effort } : {}) };
}

const WEB_SEARCH = 'web-search';
const LEAD = 'lead';

export function useStatsRoutes(api: StatsApi | undefined) {
  const { values, loading, completeMutation } = useSidebarReferences(api, ROUTE_KEYS);
  const [mainRoute, setMainRoute] = useLeadMainRoute(true, api);
  // Each read of the main route is a new object, one that found none, too.
  const [unread] = useState(mainRoute);
  const [saving, setSaving] = useState('');
  const { agents, providerSetup, quickProviderModels, webSearchModels, webSearchRoute } = values;
  const models = useMemo(
    () => filterConfiguredModels(normalizeModelOptions(quickProviderModels), providerSetup),
    [quickProviderModels, providerSetup]
  );
  const searchModels = useMemo(
    () => filterConfiguredModels(normalizeModelOptions(webSearchModels.map(routeOption)), providerSetup),
    [webSearchModels, providerSetup]
  );
  const usable = useMemo(
    () => new Set([...models, ...searchModels].map(({ model }) => publicId(model))),
    [models, searchModels]
  );
  const roster = useMemo(() => agentRosterOf(agents), [agents]);
  const leftToAuto = [mainRoute, ...agents.map(ownRoute)].some((route) => readEffortAuto(route.effortAuto));
  const autoEffort = useAutoEffortState(leftToAuto);
  const ready = !loading && providerSetup != null;

  const rowOf = (agent: string) => agents.find(({ id }) => id === agent);
  /** What an agent runs on: a route of its own, else the main one. undefined: not read yet. */
  const currentOf = (agent: string): RecordValue | undefined => {
    const main = mainRoute === unread ? undefined : mainRoute;
    if (agent === LEAD) return main;
    if (agent === WEB_SEARCH && !webSearchRoute.model) return undefined;
    const own = agent === WEB_SEARCH ? webSearchRoute : ownRoute(rowOf(agent));
    return own.model && own.provider !== 'default' ? own : main;
  };
  const optionsOf = (agent: string) =>
    routeEditorModels({ id: agent, modelKind: agent === WEB_SEARCH ? 'webSearch' : 'agent' }, models, searchModels);

  const placeOf = (agent: string, wanted: Recommended): PickPlace => {
    const current = currentOf(agent);
    if (!ready || !current) return 'unknown';
    const options = optionsOf(agent);
    if (!optionFor(wanted, options, current)) return 'elsewhere';
    const own = options.find(({ provider, model }) => provider === current.provider && model === current.model);
    if (!own || !sameModel(own.model, wanted.model)) return 'free';
    if (!takesEffort(own, wanted.effort)) return 'used';
    const { effort, effortAuto, autoEffortCapable } = agentRouteSummary(current, options, {
      webSearch: agent === WEB_SEARCH,
    });
    const auto = autoEffortCapable && effortAuto === true;
    if (auto && !autoEffort) return 'unknown';
    return effort === wanted.effort && !(auto && routeAutoEffortActive(effortAuto, autoEffort)) ? 'used' : 'free';
  };

  const write = async (agent: string, wanted: RouteWrite) => {
    const call = <T>(capability: 'setRoute' | 'setAgentRoute' | 'setWebSearchRoute', args: unknown[]) => {
      if (!api?.invokeCapability) throw new Error(t('This can only be managed on the host computer.'));
      return api.invokeCapability<T>({ capability, args });
    };
    if (agent === WEB_SEARCH) {
      await call('setWebSearchRoute', [wanted]);
      await completeMutation('setWebSearchRoute');
      return;
    }
    // A level that is chosen turns the automatic effort off, as it does in the app's own choice.
    const route = wanted.effort && hostRouteAutoEffort() ? { ...wanted, effortAuto: false } : wanted;
    if (agent === LEAD) {
      const { value } = await call<RecordValue>('setRoute', [modelRouteWrite(route as DesktopModelSelection)]);
      const preset = record(value?.preset);
      const saved = leadRouteFrom(record(value), [preset]);
      if (preset.id === 'workflow-lead' && saved.provider && saved.model) {
        const confirmed = { ...saved, fallbacks: preset.fallbacks ?? [] };
        acknowledgeLeadRoute(api, confirmed);
        setMainRoute(confirmed);
      }
      announceSetupChange('set_route');
      return;
    }
    // A route is also the switch of its agent: one that is off stays off.
    const off = rowOf(agent)?.disabled === true;
    await call('setAgentRoute', [agent, off ? { ...route, disabled: true } : route]);
    await completeMutation('setAgentRoute');
  };

  const keyOf = (agent: string, { model }: Recommended) => `${agent} ${model}`;
  return {
    /** The agents as the app's Workflows page lists them; empty until they are read. */
    agents: roster,
    ready,
    connected: models.length > 0 || connectedProviderEntries(providerSetup).length > 0,
    /** Whether the app can run the model at all, or for the agent `user`. */
    runs: (model: string, user?: string) =>
      user ? optionsOf(user).some((option) => sameModel(option.model, model)) : usable.has(publicId(model)),
    placeOf,
    saving: saving !== '',
    isSaving: (agent: string, wanted: Recommended) => saving === keyOf(agent, wanted),
    async apply(agent: string, wanted: Recommended) {
      const route = routeFor(wanted, optionsOf(agent), currentOf(agent));
      if (!route) return;
      setSaving(keyOf(agent, wanted));
      try {
        await write(agent, route);
      } catch (reason) {
        showErrorToast(t("Couldn't save the route."), reason, { scope: 'stats:route' });
      } finally {
        setSaving('');
      }
    },
  };
}
export type StatsRoutes = ReturnType<typeof useStatsRoutes>;
