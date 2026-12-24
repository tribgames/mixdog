import { useEffect, useState } from 'react';
import { MIXY_AGENT_ID } from '../shared/agent-contacts';
import type { DesktopApi } from '../shared/contract';
import type { RecordValue } from './desktop-types';
import { record } from './record-utils';
import { subscribeSetupChanges } from './setup-change-refresh';
import { useSidebarReferences } from './sidebar-reference-cache';
import { useLeadMainRoute } from './workflows-main-route';

const AGENT_KEYS = ['agents'] as const;
const UNKNOWN_ROUTE: RecordValue = {};

export type AgentRoutesApi =
  | (NonNullable<Parameters<typeof useSidebarReferences>[0]> & Partial<Pick<DesktopApi, 'getSnapshot'>>)
  | undefined;

/** The routes the agents `ids` run on, in that order, read while `wanted`. An agent without a model of its own runs on
 *  Main's. A route is empty until it is known. */
export function useAgentRoutes(api: AgentRoutesApi, ids: readonly string[], wanted: boolean): RecordValue[] {
  const { values } = useSidebarReferences(api, AGENT_KEYS, wanted, false);
  const mixy = wanted && ids.includes(MIXY_AGENT_ID);
  const [mainRoute] = useLeadMainRoute(mixy, api);
  const [mixyRoute, setMixyRoute] = useState<RecordValue | null>(null);
  useEffect(() => {
    if (!mixy || !api?.invokeCapability) return undefined;
    let live = true;
    const read = () =>
      void api.invokeCapability?.({ capability: 'getLeadStatus', args: [] }).then(
        (status) => {
          if (live) setMixyRoute(record(record(status?.value).route));
        },
        () => undefined
      );
    read();
    const unsubscribe = subscribeSetupChanges(read);
    return () => {
      live = false;
      unsubscribe();
    };
  }, [api, mixy]);
  return ids.map((id) => {
    if (!wanted) return UNKNOWN_ROUTE;
    // Mixy is no catalog row. Every other row's `route` is the agent's own, else Main's.
    if (id !== MIXY_AGENT_ID) return record(values.agents.find((row) => row.id === id)?.route);
    if (!mixyRoute) return UNKNOWN_ROUTE;
    return mixyRoute.model ? mixyRoute : mainRoute;
  });
}
