// The Workflows panel's agent rows (WorkflowsView.tsx): each agent's model
// route summarized, its leading mark, and the row itself.
import { Bot, ChevronRight, Globe } from 'lucide-react';
import type { CSSProperties } from 'react';
import type { DesktopModelOption } from '../shared/contract';
import { isContactAgentRow } from '../shared/agent-contacts';
import type { RecordValue } from './desktop-types';
import { t } from './i18n';
import { modelOffersUltrafast, preferredModelEffort } from './model-route-utils';
import { readEffortAuto } from './route-auto-effort';
import { formatAutoEffortLabel, useAutoEffortShown } from './auto-effort-store';
import {
  ModelRouteLabel,
  ProviderIcon,
  modelDisplayName,
  modelRouteDisplayParts,
  routeDaybreakBlue,
} from './provider-display';
import { record } from './record-utils';
import { pinnedAccountProblemText, usePinnedAccount } from './route-account';
import { contextMenuRowProps } from './ScmContextMenu';
import { SidebarResourceTitle } from './sidebar-resource-row';
import type { usePersistedListOrder } from './use-persisted-list-order';

type AgentRouteSummary = {
  model: string;
  effort: string;
  fast: boolean;
  ultra: boolean;
  blue: boolean;
  effortLabel: string;
  autoEffortCapable: boolean;
  effortAuto?: boolean;
};

function unpinnedModelLabel(webSearch: boolean, lead: boolean): string {
  if (lead) return t('Select model');
  return webSearch ? t('Follows Main') : t('Default');
}

/** Web Search never runs per-call Auto reasoning: an explicit route sends its
 *  stored effort, and the default route inherits Main's effective effort. So
 *  its row never claims Auto, and the default marker says it follows Main.
 *  The Lead (`lead`) follows no one: with no model it asks for one. */
export function agentRouteSummary(
  route: RecordValue,
  models: DesktopModelOption[],
  { webSearch = false, lead = false }: { webSearch?: boolean; lead?: boolean } = {}
): AgentRouteSummary {
  const provider = String(route.provider || '');
  const model = String(route.model || '');
  const selected = models.find((entry) => entry.provider === provider && entry.model === model);
  // Every row reads the same way: a row
  // with no model — Web Search's default marker or an empty route — says
  // "Default", and a set model shows its name.
  const pinned = model !== '' && !(provider === 'default' && model === 'default');
  const modelLabel = pinned
    ? modelDisplayName(model, provider, selected?.display || '')
    : unpinnedModelLabel(webSearch, lead);
  const effortValue = String(
    'effectiveEffort' in route
      ? route.effectiveEffort || ''
      : route.effort ||
          record(route.modelParameters).thinkingLevel ||
          preferredModelEffort(selected, { includeSaved: false }) ||
          ''
  );
  const effortOption = selected?.effortOptions.find((entry) => entry.value === effortValue);
  const rawEffortLabel = effortOption?.label || effortValue;
  const fastCapable = selected?.fastCapable === true || typeof route.fast === 'boolean';
  const fast = typeof route.fast === 'boolean' ? route.fast : selected?.fastPreferred === true;
  return {
    model: modelLabel,
    effort: effortValue,
    fast: fastCapable && fast,
    ultra:
      fastCapable &&
      fast &&
      // A model the catalog has not listed yet keeps its saved tier; only a listed one can deny it.
      (!selected || modelOffersUltrafast(selected)) &&
      record(route.modelParameters).serviceTier === 'ultrafast',
    blue:
      pinned &&
      routeDaybreakBlue(record(route.modelParameters) as Record<string, string>, selected?.modelParameterOptions),
    effortLabel: rawEffortLabel,
    autoEffortCapable: !webSearch && selected?.autoEffortCapable === true,
    effortAuto: webSearch ? false : readEffortAuto(route.effortAuto),
  };
}

/** The row's leading mark: the brand of the model it runs on, so flat rows
 *  part at a glance. A route with no
 *  pinned model — off, or following Main — shows the row's own glyph. */
export function AgentRowIcon({ route, fallback = 'agent' }: { route: RecordValue; fallback?: 'agent' | 'web' }) {
  const provider = String(route.provider || '');
  const pinned = provider !== '' && provider !== 'default' && String(route.model || '') !== '';
  let mark = <Bot size={16} />;
  if (pinned) mark = <ProviderIcon provider={provider} width={16} height={16} />;
  else if (fallback === 'web') mark = <Globe size={16} />;
  return (
    <span className="sidebar-resource-icon" aria-hidden="true">
      {mark}
    </span>
  );
}

/** The route's model line; a pinned `account` follows it and is the first part a narrow line gives up. */
export function AgentRouteSummaryView({ summary, account }: { summary: AgentRouteSummary; account?: string }) {
  return (
    <small className="agent-route-summary route-trigger-copy">
      <ModelRouteLabel
        model={summary.model}
        effort={summary.effort}
        fast={summary.fast}
        ultra={summary.ultra}
        blue={summary.blue}
        effortLabel={summary.effortLabel}
        autoEffortCapable={summary.autoEffortCapable}
        effortAuto={summary.effortAuto}
      />
      {account && <span className="agent-route-summary-account">{` · ${account}`}</span>}
    </small>
  );
}

/** The words `AgentRouteSummaryView`'s model line shows ("GPT-5.5 Blue High Fast"). */
function useSummaryWords(summary: AgentRouteSummary): string {
  const autoShown = useAutoEffortShown(summary.autoEffortCapable, summary.effort, summary.effortAuto);
  const parts = autoShown
    ? modelRouteDisplayParts(summary.model, '', summary.fast, formatAutoEffortLabel(''))
    : modelRouteDisplayParts(summary.model, summary.effort, summary.fast, summary.effortLabel);
  return [
    parts.model,
    summary.blue ? 'Blue' : '',
    parts.effort,
    parts.fast ? (summary.ultra ? 'Ultrafast' : parts.fast) : '',
  ]
    .filter(Boolean)
    .join(' ');
}

/** The agent's own route. The catalog's `route` falls back to Main, so a role
 *  the user never set would otherwise read (and save) as pinned to Main. */
export function ownRoute(row: RecordValue | undefined): RecordValue {
  return row?.routeConfigured === true ? record(row.route) : {};
}

export interface AgentSummary {
  id: string;
  label: string;
  description: string;
  custom: boolean;
  userOverride: boolean;
  /** A bot (agent-mode contact), listed on the Bots page instead. */
  contact: boolean;
}

// Shared services, not delegation targets: they run behind a tool (web_search,
// explore) or a background cycle (maintainer), so they carry a model route but
// no editable definition and never appear in a workflow's agent subset.
export const DEFAULT_AGENT_IDS = new Set(['maintainer', 'explore']);

/** The catalog's agents as rows; a row without an id is dropped. */
export function agentRosterOf(agents: readonly RecordValue[]): AgentSummary[] {
  return agents
    .map((agent) => ({
      id: String(agent.id || ''),
      label: String(agent.label || record(agent.definition).name || agent.id || ''),
      description: String(record(agent.definition).description || agent.description || ''),
      custom: agent.custom === true,
      userOverride: agent.userOverride === true,
      contact: isContactAgentRow(agent),
    }))
    .filter((agent) => agent.id);
}

/** One agent: its mark, name (tagged when switched off) and route summary;
 *  the click opens its settings, the context gesture its menu. A built-in
 *  shared-service agent (`builtIn`) is a route-only row in a fixed order. */
export function AgentRouteRow({
  agent,
  route,
  disabled,
  models,
  busy,
  builtIn,
  order,
  reorderProps,
  onOpen,
  onOpenMenu,
}: {
  agent: AgentSummary;
  route: RecordValue;
  disabled: boolean;
  models: DesktopModelOption[];
  busy: boolean;
  builtIn?: boolean;
  /** The built-in group's persisted order. */
  order?: number;
  reorderProps: ReturnType<ReturnType<typeof usePersistedListOrder>['getReorderProps']>;
  onOpen(): void;
  onOpenMenu(point: { x: number; y: number }): void;
}) {
  const pin = usePinnedAccount(String(route.provider || ''), String(route.model || ''), String(route.account || ''));
  const problem = pin?.problem ? pinnedAccountProblemText(pin.problem) : '';
  const summary = agentRouteSummary(route, models);
  const words = useSummaryWords(summary);
  // The line may cut the account off, so the tooltip names the whole route and its account.
  const tooltip = pin
    ? [`${words} · ${pin.label}`, problem].filter(Boolean).join('\n')
    : disabled
      ? t('Disabled')
      : t('Agent settings');
  return (
    <button
      type="button"
      className={`schedules-row utilities-row sidebar-resource-row workflows-agent-summary-row${builtIn ? ' workflows-default-agent-summary-row' : ''}`}
      data-agent-id={builtIn ? agent.id : undefined}
      data-enabled={disabled ? 'false' : 'true'}
      style={builtIn ? ({ order } as CSSProperties) : undefined}
      data-tooltip={tooltip}
      disabled={busy}
      aria-label={t('Edit {{name}}', { name: agent.label })}
      onClick={onOpen}
      {...contextMenuRowProps(onOpenMenu)}
      {...reorderProps}
    >
      <AgentRowIcon route={route} />
      <span className="schedules-row-copy utilities-row-copy">
        <SidebarResourceTitle label={agent.label} tag={disabled ? { label: t('Disabled'), tone: 'muted' } : null} />
        <AgentRouteSummaryView summary={summary} account={pin?.label} />
      </span>
      {problem && <i className="route-account-dot" role="img" aria-label={problem} />}
      <ChevronRight className="utilities-row-chevron" size={16} aria-hidden="true" />
    </button>
  );
}
