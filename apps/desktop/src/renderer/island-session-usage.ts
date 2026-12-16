import { useEffect, useRef, useState } from 'react';
import type { DesktopAgentPoolRow } from '../shared/contract';
import { registerIdleReclaim } from './idle-reclaim';
import { record } from './record-utils';
import { usageFloor } from './usage-stats-model';

/** Same bound the desktop main process enforces on the request. */
const MAX_AGENT_SESSION_IDS = 64;
const SESSION_ID = /^[A-Za-z0-9_-]+$/;

interface MeasuredUsage {
  turns: number;
  tokens: number;
  prompt: number;
  cacheRead: number;
  costUsd: number;
  unpricedTurns: number;
  /** A call reported no usage: every figure counts only the calls that did. */
  floor: boolean;
}

/** The agents' own usage: the Lead's is the session's readout (the composer's and Info's line), never added here. */
export interface IslandUsageSummary {
  /** Every agent session the Lead ran, together; null before the ledger answers or when nothing was measured. */
  agentTokens: number | null;
  /** Share of the agents' prompt tokens read from cache. */
  cacheHitRate: number | null;
  /** Estimated value of the agents' priced turns; null when none is priced. */
  costUsd: number | null;
  /** `costUsd` leaves out a turn without a known price or without measured usage. */
  costFloor: boolean;
  /** The agents' figures are a floor (`agentTokens`). */
  agentsFloor: boolean;
  /** Each agent session's own total, keyed by session id. */
  agentRowTokens: ReadonlyMap<string, number>;
  /** The agent sessions whose total is a floor. */
  agentRowFloors: ReadonlySet<string>;
}

function count(value: unknown): number | null {
  return typeof value === 'number' && Number.isFinite(value) && value >= 0 ? value : null;
}

/** One getSessionUsage snapshot, or null without its counts. */
function measuredUsage(value: unknown): MeasuredUsage | null {
  const usage = record(value);
  const turns = count(usage.turns);
  const tokens = count(usage.tokens);
  const input = count(usage.input);
  const cacheRead = count(usage.cacheRead);
  const cacheWrite = count(usage.cacheWrite);
  if (turns === null || tokens === null || input === null || cacheRead === null || cacheWrite === null) return null;
  return {
    turns,
    tokens,
    prompt: input + cacheRead + cacheWrite,
    cacheRead,
    costUsd: count(usage.costUsd) ?? 0,
    // Unknown pricing coverage counts as unpriced.
    unpricedTurns: count(usage.costUnpricedTurns) ?? turns,
    floor: usageFloor(usage),
  };
}

/** A floor of zero measured nothing: it is no figure. */
function figure(value: number, floor: boolean): number | null {
  return floor && value === 0 ? null : value;
}

/** Each session's last answer, so reopening the panel paints its figures at
 *  once instead of growing when the next read lands. Most recent last. */
const LAST_USAGE_SESSIONS = 16;
const lastUsage = new Map<string, unknown>();
const usageReads = new Map<string, symbol>();

export function releaseIslandSessionUsage(sessionId: string): void {
  lastUsage.delete(sessionId);
  usageReads.delete(sessionId);
}

registerIdleReclaim(() => {
  lastUsage.clear();
  usageReads.clear();
});

/** Reads of one session start at least this far apart; cues inside it share one follow-up. */
export const MIN_READ_GAP_MS = 4_000;

function rememberUsage(sessionId: string, value: unknown): void {
  if (value === null) return;
  lastUsage.delete(sessionId);
  lastUsage.set(sessionId, value);
  if (lastUsage.size > LAST_USAGE_SESSIONS) lastUsage.delete(lastUsage.keys().next().value as string);
}

/** The agent sessions a usage read can name: real ids, bounded. */
export function islandUsageSessionIds(sessionIds: readonly string[]): string[] {
  return [...new Set(sessionIds.filter((id) => SESSION_ID.test(id)))].slice(0, MAX_AGENT_SESSION_IDS);
}

export function islandUsageSummary(value: unknown, agentSessionIds: readonly string[]): IslandUsageSummary {
  const result = record(value);
  const agents = value ? measuredUsage(result.agents) : null;
  const sessions = record(result.sessions);
  const agentRowTokens = new Map<string, number>();
  const agentRowFloors = new Set<string>();
  for (const id of agentSessionIds) {
    const usage = Object.hasOwn(sessions, id) ? measuredUsage(sessions[id]) : null;
    const tokens = usage && figure(usage.tokens, usage.floor);
    if (usage === null || tokens === null) continue;
    agentRowTokens.set(id, tokens);
    if (usage.floor) agentRowFloors.add(id);
  }
  const floor = Boolean(agents?.floor);
  const costFloor = floor || (agents?.unpricedTurns ?? 0) > 0;
  return {
    agentTokens: agents ? figure(agents.tokens, floor) : null,
    cacheHitRate: agents && agents.prompt > 0 ? agents.cacheRead / agents.prompt : null,
    costUsd: agents && agents.unpricedTurns < agents.turns ? figure(agents.costUsd, costFloor) : null,
    costFloor,
    agentsFloor: floor,
    agentRowTokens,
    agentRowFloors,
  };
}

/**
 * What moves when a ledger figure for the session can have changed: the token
 * of the session's group that the pool rows carry (`ledgerToken`). The ledger
 * moves it for the group's own records, its agents at any depth, ownership,
 * and another session's record that changes which rows the ledger counts
 * for them; other sessions' commits leave it alone. A settled Lead turn also
 * moves the cue.
 */
export function islandUsageCue(
  pool: readonly DesktopAgentPoolRow[] | null | undefined,
  leadSessionId: string,
  settledTurns: number
): string {
  const token = (pool ?? []).find((row) => row.ownerSessionId === leadSessionId && row.ledgerToken)?.ledgerToken;
  return `${settledTurns}|${token ?? ''}`;
}

/**
 * The Lead session's getSessionUsage with its agents' total and rows for the
 * open agents panel. The ledger is the only source of the figures. It is read
 * on opening, when the agent set changes, and when `cue` moves: the cue is
 * the ledger's own token for the session's group that the agent pool already
 * pushes, plus settled turns, so nothing polls. No read starts while the session's
 * previous one is unanswered (the ledger worker serves one request at a time,
 * so it would only queue behind it); cues that land meanwhile collapse into
 * one follow-up read. A failed read keeps the last answer.
 */
export function useIslandSessionUsage(
  sessionId: string,
  agentSessionIds: readonly string[],
  open: boolean,
  cue: string
): unknown {
  const [usage, setUsage] = useState<{ sessionId: string; value: unknown } | null>(null);
  const known = usage?.sessionId === sessionId ? usage.value : (lastUsage.get(sessionId) ?? null);
  const reading = useRef(new Set<string>());
  const wanted = useRef('');
  const readAgain = useRef<(() => void) | null>(null);
  const followUp = useRef<ReturnType<typeof setTimeout> | null>(null);
  const readStarts = useRef(new Map<string, number>());
  const ids = islandUsageSessionIds(agentSessionIds);
  const idsKey = ids.join('\n');
  const mounted = useRef(true);
  useEffect(() => {
    mounted.current = true;
    return () => {
      mounted.current = false;
      if (followUp.current) clearTimeout(followUp.current);
      followUp.current = null;
    };
  }, []);
  // biome-ignore lint/correctness/useExhaustiveDependencies: ids ride idsKey; cue is the trigger
  useEffect(() => {
    if (!open || !sessionId) {
      wanted.current = '';
      readAgain.current = null;
      if (followUp.current) clearTimeout(followUp.current);
      followUp.current = null;
      return undefined;
    }
    const api = window.mixdogDesktop;
    if (typeof api?.invokeCapability !== 'function') return undefined;
    const read = () => {
      if (reading.current.has(sessionId)) {
        wanted.current = sessionId;
        return;
      }
      // The group's token moves with every model response of every agent, so a busy team cues a read back to back;
      // each is several ledger requests and a thread lookup. Reads start at most one per bound; cues inside it wait
      // for one follow-up that asks for the latest agents.
      const now = Date.now();
      for (const [id, started] of readStarts.current) {
        if (now - started >= MIN_READ_GAP_MS) readStarts.current.delete(id);
      }
      const wait = (readStarts.current.get(sessionId) ?? 0) + MIN_READ_GAP_MS - now;
      if (wait > 0) {
        if (!followUp.current) {
          followUp.current = setTimeout(() => {
            followUp.current = null;
            readAgain.current?.();
          }, wait);
        }
        return;
      }
      readStarts.current.set(sessionId, now);
      reading.current.add(sessionId);
      const token = Symbol();
      usageReads.set(sessionId, token);
      Promise.resolve(
        api.invokeCapability({ capability: 'getSessionUsage', args: [{ sessionIds: ids, agents: true }], sessionId })
      )
        .then(
          (result) => {
            if (usageReads.get(sessionId) === token) rememberUsage(sessionId, result?.value ?? null);
            if (mounted.current) setUsage({ sessionId, value: result?.value ?? null });
          },
          () => undefined
        )
        .finally(() => {
          if (usageReads.get(sessionId) === token) usageReads.delete(sessionId);
          reading.current.delete(sessionId);
          if (wanted.current !== sessionId) return;
          wanted.current = '';
          readAgain.current?.();
        });
    };
    readAgain.current = read;
    read();
    return () => {
      readAgain.current = null;
    };
  }, [open, sessionId, idsKey, cue]);
  return known;
}
