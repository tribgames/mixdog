import { ChevronDown, ChevronRight } from 'lucide-react';
import { Fragment, type ReactNode, type RefObject, useEffect, useMemo, useRef, useState } from 'react';
import { AgentIslandRow } from './AgentIslandRow';
import type { DesktopAgentPoolRow } from '../shared/contract';
import { agentKindPlace, agentPlace, agentRoleLabel, poolRowKey, type IslandAgentRow } from './agent-activity-model';
import { agentStateWords } from './agent-row-meta';
import { useSharedRouteText } from './agent-row-parts';
import {
  type IslandUsageSummary,
  islandUsageCue,
  islandUsageSummary,
  useIslandSessionUsage,
} from './island-session-usage';
import {
  cacheHitReadoutItem,
  costReadoutItem,
  FittedReadout,
  formatCompactTokens,
  formatHitPercent,
  type ReadoutItem,
  readoutVariants,
  tokensReadoutItem,
} from './composer-usage-readout';
import { hitRateNote, plainFloorNote } from './usage-stats-model';
import { useWholeRowList } from './whole-row-list';
import { usageMoney } from './usage-format';
import { t } from './i18n';
import { IslandColumnSizer, IslandPanelFoot, IslandPanelHead } from './IslandPanelFoot';
import { MxIcon } from './MxIcon';
import { useStableCallback } from './use-stable-callback';
import { releasePointerFocus, useSessionRailFolds } from './session-rail-folds';
import { agentsHeadMark, agentsInProgress, HeadFigures, jobsTabMark, widestClocks } from './island-marks';

type AgentKindGroup = {
  /** One fold each. */
  kind: string;
  rows: IslandAgentRow[];
};

/** The listed agents by kind (Worker, Reviewer, …), whatever provider or model each runs on, each kind's rows in the
 *  list's order. The kinds stand in the order they were first listed (agentKindPlace), so work starting, ending or
 *  being cleared moves no kind. */
function agentKindGroups(sessionId: string, agents: readonly IslandAgentRow[]): AgentKindGroup[] {
  const groups = new Map<string, AgentKindGroup>();
  for (const row of agents) {
    const { agent } = row.node;
    const kind = agentRoleLabel(agent.agent || agent.tag);
    const group = groups.get(kind);
    if (group) group.rows.push(row);
    else groups.set(kind, { kind, rows: [row] });
  }
  const places = new Map([...groups.keys()].map((kind) => [kind, agentKindPlace(sessionId, kind)]));
  return [...groups.values()].sort((a, b) => (places.get(a.kind) ?? 0) - (places.get(b.kind) ?? 0));
}

/** `agent` on the route its place remembers while its own row carries none, as between turns. */
function rememberedRoute(sessionId: string, agent: DesktopAgentPoolRow): DesktopAgentPoolRow {
  if (agent.provider || agent.model) return agent;
  const { provider, model } = agentPlace(sessionId, agent);
  return provider || model ? { ...agent, provider, model } : agent;
}

/** A kind's fold, one line, as To-do's "Remaining 6" line: the kind, the chevron, then at the line's end the mark and
 *  how many are in progress, as a section head reads, neither with none in progress. The route (model and effort)
 *  is the line's tooltip where every agent of the kind whose route is known, now or last, shows the same one. */
function AgentKindFold({
  sessionId,
  group,
  foldKey,
  open,
  onToggle,
}: {
  sessionId: string;
  group: AgentKindGroup;
  foldKey: string;
  open: boolean;
  onToggle(): void;
}) {
  const { kind, rows } = group;
  const route = useSharedRouteText(rows.map(({ node }) => rememberedRoute(sessionId, node.agent)));
  const active = agentsInProgress(rows);
  const needs = rows.filter((row) => row.state === 'needs-user').length;
  const Chevron = open ? ChevronDown : ChevronRight;
  const label = t('{{kind}}: {{count}} agents, {{active}} not finished', { kind, count: rows.length, active });
  return (
    <div className="composer-island-agent-group" role="none">
      <button
        type="button"
        className="composer-island-agent-fold"
        data-fold={foldKey}
        role="treeitem"
        aria-level={1}
        aria-expanded={open}
        // Folded, the head stands for its rows: one that waits on the user is named, as its mark shows.
        aria-label={!open && needs > 0 ? `${label}, ${t('Needs you {{needs}}', { needs })}` : label}
        title={route || undefined}
        onClick={(event) => {
          onToggle();
          releasePointerFocus(event);
        }}
      >
        <span className="composer-island-agent-fold-name">{kind}</span>
        <Chevron size={12} className="composer-island-agent-fold-cv" aria-hidden="true" />
        {/* At the line's end, as a section head writes its own: the mark, then how many are in progress. */}
        {active > 0 && jobsTabMark('agent', rows, 0)}
        {active > 0 && <span className="composer-island-agent-fold-count">{active}</span>}
      </button>
    </div>
  );
}

/** An agents list (the island's Agents tab, the session panel's Agents
 *  section), built as the To-do list: one fold a kind
 *  (AgentKindFold), its agents one line each under it. A fold is remembered
 *  per session; a kind the user never folded or opened is open as
 *  `kindsOpen` says. `sizer` holds the state column's width. */
export function AgentGroupList({
  sessionId,
  agents,
  usage,
  listRef,
  className,
  sizer,
  kindsOpen = true,
  onOpenSession,
}: {
  sessionId: string;
  agents: IslandAgentRow[];
  /** A kind's fold before the user sets it: open on the island, folded in the session panel. */
  kindsOpen?: boolean;
  usage: Pick<IslandUsageSummary, 'agentRowTokens' | 'agentRowFloors'>;
  listRef?: RefObject<HTMLDivElement | null>;
  className: string;
  sizer: ReactNode;
  onOpenSession?(sessionId: string, title: string, ownerSessionId: string): void;
}) {
  const folds = useSessionRailFolds(sessionId);
  const groups = agentKindGroups(sessionId, agents);
  const openSession = useStableCallback((agentSessionId: string, title: string, ownerSessionId: string) =>
    onOpenSession?.(agentSessionId, title, ownerSessionId)
  );
  return (
    <div ref={listRef} className={className} role="tree" aria-label={t('Agents')}>
      {groups.map((group) => {
        const { rows } = group;
        const key = `agents:${group.kind}`;
        const open = folds.groupOpen(key, kindsOpen);
        return (
          <Fragment key={group.kind}>
            <AgentKindFold
              sessionId={sessionId}
              group={group}
              foldKey={key}
              open={open}
              onToggle={() => folds.setGroups({ [key]: !open })}
            />
            {open &&
              rows.map(({ node, state, finished }, index) => (
                <div key={poolRowKey(node.agent, index)} className="composer-island-agent-item" role="none">
                  <AgentIslandRow
                    agent={node.agent}
                    depth={node.depth}
                    parentSessionId={node.parentSessionId}
                    state={state}
                    finished={finished}
                    tokens={usage.agentRowTokens.get(node.sessionId)}
                    tokensFloor={usage.agentRowFloors.has(node.sessionId)}
                    posInSet={index + 1}
                    setSize={rows.length}
                    ownerSessionId={sessionId}
                    onOpenSession={openSession}
                  />
                </div>
              ))}
          </Fragment>
        );
      })}
      {sizer}
    </div>
  );
}

/** Everything an agent row's state column can read (agentElapsedText). */
function agentStateLabels(): string[] {
  return [...widestClocks(), ...agentStateWords()];
}

/** Narrowing drops the cache hit first, as the composer's readout does, then
 *  the cost (which that line lacks); the token total stays longest. */
const SUMMARY_KEEP_ORDER = ['total', 'cost', 'hit'];
const SUMMARY_DISPLAY_ORDER = ['total', 'hit', 'cost'];

/** The agents' usage line: what every agent the Lead ran used together, in
 *  the composer readout's wording; the Lead's own is that readout. A figure
 *  the ledger has not answered or cannot attribute exactly is left out, never
 *  written as a placeholder or an invented zero; with none known there is no
 *  line. */
export function AgentsSummary({ usage }: { usage: IslandUsageSummary }) {
  const { agentTokens, cacheHitRate, costUsd, costFloor, agentsFloor } = usage;
  const noted = (item: ReadoutItem, note: string | null): ReadoutItem =>
    note ? { ...item, label: `${item.label}\n${note}` } : item;
  // The line's figures stand plain; that one is a floor is its tooltip's to say.
  const total = agentTokens === null ? null : tokensReadoutItem(formatCompactTokens(agentTokens));
  // The amount alone on the line, in every form; its tooltip names it.
  const costItem = costUsd === null ? null : costReadoutItem(usageMoney(costUsd));
  const parts = {
    total: total && noted(total, agentsFloor ? plainFloorNote() : null),
    hit:
      cacheHitRate === null
        ? null
        : noted(cacheHitReadoutItem(formatHitPercent(cacheHitRate)), agentsFloor ? hitRateNote() : null),
    cost: costItem && noted({ ...costItem, word: costItem.text }, costFloor ? plainFloorNote() : null),
  };
  const variants = readoutVariants(parts, SUMMARY_KEEP_ORDER, SUMMARY_DISPLAY_ORDER);
  if (variants.length === 0) return null;
  return <FittedReadout variants={variants} title={t('Agents usage')} className="composer-island-summary" />;
}

export function AgentsPanel({
  sessionId,
  agents,
  usage,
  onClose,
  onOpenSession,
}: {
  sessionId: string;
  agents: IslandAgentRow[];
  usage: IslandUsageSummary;
  onClose(): void;
  onOpenSession?(sessionId: string, title: string, ownerSessionId: string): void;
}) {
  const list = useRef<HTMLDivElement>(null);
  useWholeRowList(list);
  return (
    <section className="composer-island-panel" aria-label={t('Agents')}>
      <IslandPanelHead
        chip={
          <>
            <MxIcon name="agent" size={14} className="composer-island-seg-icon" aria-hidden="true" />
            {t('Agents')}
            <HeadFigures count={agentsInProgress(agents)} mark={agentsHeadMark(agents)} />
          </>
        }
        onClose={onClose}
      />
      <AgentGroupList
        sessionId={sessionId}
        agents={agents}
        usage={usage}
        listRef={list}
        className="composer-island-pbody composer-island-jobs composer-island-agents schedules-list agent-pool-list"
        sizer={<IslandColumnSizer labels={agentStateLabels()} />}
        onOpenSession={onOpenSession}
      />
      <IslandPanelFoot>
        <AgentsSummary usage={usage} />
      </IslandPanelFoot>
    </section>
  );
}

/** How many turns of the session have settled (busy, then idle) since it was shown. */
function useSettledTurns(busy: boolean): number {
  const wasBusy = useRef(busy);
  const [settled, setSettled] = useState(0);
  useEffect(() => {
    if (wasBusy.current && !busy) setSettled((count) => count + 1);
    wasBusy.current = busy;
  }, [busy]);
  return settled;
}

/** The agents list's usage (its footer line and each row's total), read while
 *  the list is shown: the island's panel and the session panel's category. */
export function useAgentsUsage({
  sessionId,
  agentRows,
  poolRows,
  busy,
  open,
}: {
  sessionId: string;
  agentRows: readonly IslandAgentRow[];
  poolRows: Parameters<typeof islandUsageCue>[0];
  busy: boolean;
  open: boolean;
}): IslandUsageSummary {
  const agentSessionIds = useMemo(() => agentRows.map(({ node }) => node.sessionId).filter(Boolean), [agentRows]);
  const settledTurns = useSettledTurns(busy);
  const usageCue = islandUsageCue(poolRows, sessionId, settledTurns);
  const sessionUsage = useIslandSessionUsage(sessionId, agentSessionIds, open, usageCue);
  return useMemo(() => islandUsageSummary(sessionUsage, agentSessionIds), [sessionUsage, agentSessionIds]);
}
