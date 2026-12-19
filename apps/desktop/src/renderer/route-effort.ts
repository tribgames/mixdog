import { type MutableRefObject, useEffect } from 'react';
import type { DesktopModelOption } from '../shared/contract';
import { useAgentRoute } from './acp-agent-status';
import { effortAutoField, useAutoEffortRoute } from './auto-effort-store';
import { agentTierRouteInModels, cachedAgentTierRoute, cachedModelRow } from './model-catalog-cache';
import { preferredModelEffort } from './model-route-utils';
import type { RouteEffortState } from './persistent-effort';
import { useProviderModelCatalog } from './use-model-catalog';
import { useModelSelection } from './use-model-selection';

type AgentTierRoute = ReturnType<typeof cachedAgentTierRoute>;
type ConversationRoute = {
  provider: string;
  model: string;
  effort?: string;
  effortAuto?: boolean;
  /** A New Task draft: a route with no level of its own shows the model's preferred one. */
  draft: boolean;
  preview?: boolean;
};

/** The catalog row naming a route (a model listed twice by its later row, as /model lists it), else the ACP
 *  tier the route names, else the cached catalog's row while no read has brought the catalog. */
export function routeCatalogRow(
  models: readonly DesktopModelOption[],
  provider: string,
  model: string
): { known: DesktopModelOption | undefined; agentTier: AgentTierRoute } {
  const known = models.findLast((option) => option.provider === provider && option.model === model);
  if (known) return { known, agentTier: undefined };
  const agentTier = agentTierRouteInModels(models, provider, model) ?? cachedAgentTierRoute(provider, model);
  const cached = models.length === 0 ? cachedModelRow(provider, model) : undefined;
  return { known: agentTier?.row || cached, agentTier };
}

/** The efforts a route offers, the level it runs with and whether Auto replaces it: what its picker shows and what
 *  /persistent acts on. */
export function routeEffortState({
  route,
  known,
  agentTier,
  notApplicable,
  autoOn,
}: {
  route: ConversationRoute;
  known: DesktopModelOption | undefined;
  agentTier: AgentTierRoute;
  notApplicable: ReadonlySet<string>;
  autoOn: boolean;
}): RouteEffortState {
  if (notApplicable.has('effort')) return { values: [], effort: '', autoOn };
  // A live route with no level of its own (a fallback entry saved without one) runs at the level the core resolves,
  // which never reads the model's saved setting.
  const unset = preferredModelEffort(known, { includeSaved: route.draft || route.preview === true }) || '';
  return {
    values: (known?.effortOptions || []).map((option) => option.value),
    effort: route.effort || agentTier?.effort || unset,
    autoOn,
  };
}

const NOTHING_LEFT_OUT: ReadonlySet<string> = new Set();
const noop = () => undefined;

/** `routeEffortState` for a conversation's route over the live catalog, whichever surface hosts its picker; it reads the
 *  catalog itself only for a route the cached catalog cannot name. */
export function useRouteEffort(route: ConversationRoute): RouteEffortState {
  const { models } = useProviderModelCatalog({ load: !cachedModelRow(route.provider, route.model) });
  const { known, agentTier } = routeCatalogRow(models, route.provider, route.model);
  const notApplicable = useAgentRoute(route.provider, route.model, known)?.notApplicable ?? NOTHING_LEFT_OUT;
  const { autoEffort } = useAutoEffortRoute(
    known?.autoEffortCapable === true && !notApplicable.has('autoEffort'),
    route.effortAuto,
    noop,
    known !== undefined
  );
  return routeEffortState({ route, known, agentTier, notApplicable, autoOn: autoEffort?.enabled === true });
}

/** Keeps `held` on the conversation's route effort as its pickers show it, a pick still being previewed included,
 *  apart from its host so the catalog's updates redraw only this. */
export function ConversationRouteEffort({
  sessionId,
  route,
  held,
}: {
  sessionId: string;
  route: ConversationRoute;
  held: MutableRefObject<RouteEffortState | null>;
}): null {
  const { selection } = useModelSelection(sessionId, {
    provider: route.provider,
    model: route.model,
    ...(route.effort ? { effort: route.effort } : {}),
    ...effortAutoField(route.effortAuto, true),
  });
  const state = useRouteEffort({
    provider: selection.provider,
    model: selection.model,
    effort: selection.effort,
    effortAuto: selection.effortAuto,
    draft: route.draft,
    preview: selection.provider !== route.provider || selection.model !== route.model,
  });
  useEffect(() => {
    held.current = state;
  }, [held, state]);
  return null;
}
