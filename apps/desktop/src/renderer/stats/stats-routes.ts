// The recommended models against what this person has: which of them run through a connected provider, which already do
// the work, and setting one for its agent.
import { useMemo, useState } from 'react';

import type { DesktopApi, DesktopModelOption, DesktopModelSelection } from '../../shared/contract';
import { modelRouteWrite } from '../../shared/model-route-write';
import type { RecordValue } from '../desktop-types';
import { t } from '../i18n';
import { connectedProviderEntries, filterConfiguredModels } from '../model-catalog';
import { routeOption } from '../model-route-utils';
import { showErrorToast } from '../notifications';
import { normalizeModelOptions } from '../provider-display';
import { record } from '../record-utils';
import { announceSetupChange } from '../setup-change-refresh';
import { acknowledgeLeadRoute, useSidebarReferences } from '../sidebar-reference-cache';
import { ownRoute } from '../workflows-agent-rows';
import { leadRouteFrom, useLeadMainRoute } from '../workflows-main-route';
import { routeEditorModels } from '../workflows-editors';

const ROUTE_KEYS = ['agents', 'webSearchRoute', 'webSearchModels', 'providerSetup', 'quickProviderModels'] as const;

export type StatsApi = Partial<DesktopApi>;

interface Recommended {
  model: string;
  effort?: string;
}
export interface RouteWrite {
  provider: string;
  model: string;
  effort?: string;
}

/** One id for a model whoever serves it: without the route, the date and the "latest" a provider adds, dots as dashes. */
const publicId = (model: string) =>
  (model.split('/').at(-1) ?? '')
    .toLowerCase()
    .replace(/[._]/g, '-')
    .replace(/-(?:\d{8}|\d{4}-\d{2}-\d{2}|latest)$/, '');

export const sameModel = (one: string, other: string) => Boolean(one) && publicId(one) === publicId(other);

const takesEffort = (option: DesktopModelOption, effort = '') =>
  !option.notApplicable?.includes('effort') && option.effortOptions.some(({ value }) => value === effort);

/** The route that runs `wanted` here: at the provider the agent is on, else a subscription, else an external agent, else a
 *  key. An effort this provider does not offer is left to it. null: nothing connected runs the model. */
export function routeFor(
  wanted: Recommended,
  options: readonly DesktopModelOption[],
  current: RecordValue = {}
): RouteWrite | null {
  const place = ({ provider, runner }: DesktopModelOption) =>
    provider === current.provider ? 0 : provider.endsWith('-oauth') ? 1 : runner === 'acp' ? 2 : 3;
  const [option] = options.filter(({ model }) => sameModel(model, wanted.model)).sort((a, b) => place(a) - place(b));
  if (!option) return null;
  const { provider, model } = option;
  return { provider, model, ...(takesEffort(option, wanted.effort) ? { effort: wanted.effort } : {}) };
}

/** Whether an agent already runs on the recommendation; its effort counts where the model takes it. */
export function runsOn(current: RecordValue, wanted: Recommended, route: RouteWrite | null): boolean {
  if (!sameModel(String(current.model || ''), wanted.model)) return false;
  return !route?.effort || String(current.effort || '') === route.effort;
}

export function useStatsRoutes(api: StatsApi | undefined) {
  const { values, loading, completeMutation } = useSidebarReferences(api, ROUTE_KEYS);
  const [mainRoute, setMainRoute] = useLeadMainRoute(true, api);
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
  const usable = useMemo(() => new Set(models.map(({ model }) => publicId(model))), [models]);

  const rowOf = (agent: string) => agents.find(({ id }) => id === agent);
  const currentOf = (agent: string): RecordValue => {
    const own = agent === 'web-search' ? webSearchRoute : ownRoute(rowOf(agent));
    return agent !== 'lead' && own.model ? own : mainRoute;
  };
  const optionsOf = (agent: string) =>
    routeEditorModels({ id: agent, modelKind: agent === 'web-search' ? 'webSearch' : 'agent' }, models, searchModels);
  const routeOf = (agent: string, wanted: Recommended) => routeFor(wanted, optionsOf(agent), currentOf(agent));

  const write = async (agent: string, route: RouteWrite) => {
    const call = <T>(capability: 'setRoute' | 'setAgentRoute' | 'setWebSearchRoute', args: unknown[]) => {
      if (!api?.invokeCapability) throw new Error(t('This can only be managed on the host computer.'));
      return api.invokeCapability<T>({ capability, args });
    };
    if (agent === 'lead') {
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
    const capability = agent === 'web-search' ? 'setWebSearchRoute' : 'setAgentRoute';
    // A route is also the switch of its agent: one that is off stays off.
    const off = agent !== 'web-search' && rowOf(agent)?.disabled === true;
    await call(capability, agent === 'web-search' ? [route] : [agent, off ? { ...route, disabled: true } : route]);
    await completeMutation(capability);
  };

  return {
    ready: !loading,
    connected: models.length > 0 || connectedProviderEntries(providerSetup).length > 0,
    /** Whether a connected provider runs the model. */
    runs: (model: string) => usable.has(publicId(model)),
    /** null: nothing connected runs the recommendation for this agent. */
    routeOf,
    inUse: (agent: string, wanted: Recommended) => runsOn(currentOf(agent), wanted, routeOf(agent, wanted)),
    /** What is being saved, as `apply` was told. */
    saving,
    async apply(key: string, wanted: ReadonlyArray<{ agent: string; row: Recommended }>) {
      setSaving(key);
      try {
        for (const { agent, row } of wanted) {
          const route = routeOf(agent, row);
          if (route && !runsOn(currentOf(agent), row, route)) await write(agent, route);
        }
      } catch (reason) {
        showErrorToast(t("Couldn't save the route."), reason, { scope: 'stats:route' });
      } finally {
        setSaving('');
      }
    },
  };
}
export type StatsRoutes = ReturnType<typeof useStatsRoutes>;
