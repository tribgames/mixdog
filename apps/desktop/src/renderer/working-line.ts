import { useEffect, useLayoutEffect, useReducer, useRef, useState, useSyncExternalStore } from 'react';
import { activityVerb, thinkingLabel } from './activity-verbs';
import { browserOpenedPage, savedSignInSites } from './browser-peek-line';
import { useToolOutcomeUnknown } from './connection-link-store';
import { connectorCardIds } from './connectors-model';
import type { Snapshot, TranscriptItem } from './desktop-types';
import { t } from './i18n';
import { useSessionLaneSelector } from './session-lane-store';
import { formatTurnDuration } from './text-format';
import { lastTitle, thoughtReader } from './thought-text';
import { transcriptArtifacts } from './transcript-artifacts';
import { transcriptRowNamespace } from './transcript-virtual-cache';
import {
  groupSteps,
  isTaskReportCard,
  isThought,
  isUnsaid,
  type TranscriptRowModel,
  type TurnWorkRow,
} from './transcript-rows';
import {
  desktopToolActivityBrowserPage,
  desktopToolComputerReadinessNotice,
  toolWorkSummary,
} from './transcript-tool-core';
import { flattenedToolActivityItems, toolItemDone } from './transcript-tool-model';

const reportless = new WeakMap<readonly TranscriptItem[], readonly TranscriptItem[]>();

/** The calls the turn itself made among `items`, each of a card its own: what the runtime reported meanwhile is none. */
export function callsMade(items: readonly TranscriptItem[]): readonly TranscriptItem[] {
  let calls = reportless.get(items);
  if (!calls) {
    calls = flattenedToolActivityItems(items).filter((item) => !isTaskReportCard(item));
    reportless.set(items, calls);
  }
  return calls;
}

/** The calls the turn made in `rows`. */
export const callsIn = (rows: readonly TranscriptRowModel[]): readonly TranscriptItem[] =>
  rows.flatMap((row) => (row._tag === 'ToolActivity' ? callsMade(row.items) : []));

const thoughtWords = (): string => t('Thought (group)', { defaultValue: 'Thought' });

const stepsIn = (row: TranscriptRowModel): readonly TranscriptItem[] =>
  row._tag === 'ToolActivity' ? flattenedToolActivityItems(groupSteps(row)) : [];

/** The response that asked for a call: the core ends the names of a response's cards alike. '' where the name tells none. */
const responseOf = ({ rowId, id }: TranscriptItem): string => /:([0-9a-f]{32})$/.exec(String(rowId ?? id))?.[1] ?? '';

/** What the turn did last in `rows`: a thought, or the calls one response asked for and the reports that came after them. */
function lastStep(rows: readonly TranscriptRowModel[]): readonly TranscriptItem[] {
  const last: TranscriptItem[] = [];
  let response: string | undefined;
  for (const row of rows.toReversed()) {
    const steps = stepsIn(row);
    if (steps.length === 0 && last.length > 0) return last;
    for (const step of steps.toReversed()) {
      if (isThought(step)) {
        if (last.length > 0) return last;
        if (!isUnsaid(step)) return [step];
        continue;
      }
      const asked = isTaskReportCard(step) ? undefined : responseOf(step);
      if (response !== undefined && asked !== response) return last;
      response = asked;
      last.unshift(step);
    }
  }
  return last;
}

/** What the line over a stretch of a turn's work tells of: all that stands under it, or while the turn is at work in it and
 *  the line is shut, what the turn did last. */
export const toldSteps = (row: TurnWorkRow): readonly TranscriptItem[] =>
  row.line && !row.open ? lastStep(row.rows) : row.rows.flatMap(stepsIn);

export function turnWorkLabel(row: TurnWorkRow, steps: readonly TranscriptItem[] = toldSteps(row)): string {
  if (steps.length > 0 && steps.every(isThought)) return thoughtSummary(steps);
  const calls = steps.filter((step) => !isThought(step));
  if (calls.length > 0 || row.tools) {
    return toolWorkSummary(calls, { total: (row.tools ?? 0) + calls.filter(isTaskReportCard).length });
  }
  const replies = row.woke?.agent ?? 0;
  if (replies > 0) return t('{{count}} agent replies', { count: replies });
  return row.line ? thoughtWords() : t('Complete');
}

/** How long thoughts took, where each states when it began and ended. */
export function thoughtSummary(thoughts: readonly TranscriptItem[]): string {
  if (thoughts.some((thought) => thought.streaming === true)) return thinkingLabel();
  const ms = thoughts.reduce((total, { startedAt, at }) => total + (Number(at) - Number(startedAt)), 0);
  if (!(ms >= 0)) return thoughtWords();
  return t('Thought for {{elapsed}}', { elapsed: formatTurnDuration(Math.max(1, Math.round(ms / 1_000)) * 1_000) });
}

const carded = new WeakMap<readonly TranscriptItem[], boolean>();

/** Whether the calls leave a card under their round: what they made for the person to see. */
export function leavesCards(items: readonly TranscriptItem[]): boolean {
  let leaves = carded.get(items);
  if (leaves === undefined) {
    leaves =
      browserOpenedPage(items) !== null ||
      desktopToolActivityBrowserPage(items) !== null ||
      savedSignInSites(items).length > 0 ||
      desktopToolComputerReadinessNotice(items) !== null ||
      transcriptArtifacts(items).length > 0 ||
      connectorCardIds(items).length > 0;
    carded.set(items, leaves);
  }
  return leaves;
}

/** The stretches of turns' work the reader opened or shut over their line, by the keys of their rows (turn-fold.ts). */
let chosenWork: ReadonlyMap<string, boolean> = new Map();
const chosenWorkListeners = new Set<() => void>();
const onChosenWork = (listener: () => void): (() => void) => {
  chosenWorkListeners.add(listener);
  return () => chosenWorkListeners.delete(listener);
};
const readChosenWork = () => chosenWork;
export const useChosenWork = (): ReadonlyMap<string, boolean> =>
  useSyncExternalStore(onChosenWork, readChosenWork, readChosenWork);

const ofSession = (key: string, sessionId: string): boolean => key.startsWith(`${transcriptRowNamespace(sessionId)}:`);
export const chosenWorkOf = (sessionId: string): [string, boolean][] =>
  [...chosenWork].filter(([key]) => ofSession(key, sessionId));

function writeChosenWork(next: ReadonlyMap<string, boolean>): void {
  chosenWork = next;
  for (const listener of chosenWorkListeners) listener();
}
export function chooseWork(chosen: Iterable<readonly [string, boolean]>): void {
  const entries = [...chosen];
  if (entries.length > 0) writeChosenWork(new Map([...chosenWork, ...entries]));
}
/** The same for another window, whose rows may be keyed otherwise (`transcriptRowNamespace`): what follows that part. */
export const lentWork = (sessionId: string): [string, boolean][] =>
  chosenWorkOf(sessionId).map(([key, open]) => [key.slice(transcriptRowNamespace(sessionId).length), open]);
export function adoptLentWork(sessionId: string, lent: readonly (readonly [string, boolean])[]): void {
  forgetChosenWork(sessionId);
  chooseWork(lent.map(([key, open]) => [`${transcriptRowNamespace(sessionId)}${key}`, open]));
}
export function forgetChosenWork(sessionId: string): void {
  const kept = [...chosenWork].filter(([key]) => !ofSession(key, sessionId));
  if (kept.length < chosenWork.size) writeChosenWork(new Map(kept));
}

export const liveThoughtOf = (lane: Snapshot | null, id: unknown): TranscriptItem | undefined =>
  lane?.streamingThought && lane.streamingThought.id === id ? lane.streamingThought : undefined;

/** What `read` makes of the session's thought `item`, as far as it has come: the rows hold it from its first words, and what
 *  shows it hears the rest from the lane. */
export function useLiveThought<T>(
  sessionId: string,
  item: TranscriptItem | undefined,
  read: (item: TranscriptItem) => T
): T | undefined {
  const live = item?.streaming === true && sessionId !== '';
  // The thought heard last: between its last words and the row it settles in, the lane holds it no more.
  const heard = useRef(item);
  return useSessionLaneSelector(live ? sessionId : '', (lane) => {
    if (!item) return undefined;
    if (heard.current?.id !== item.id || !live) heard.current = item;
    if (live) heard.current = liveThoughtOf(lane, item.id) ?? heard.current;
    return read(heard.current as TranscriptItem);
  });
}

/** What the session's thought `thought` is headed by, as far as it has come; '' for none. */
export function useThoughtTitle(sessionId: string, thought: TranscriptItem | undefined): string {
  const [read] = useState(thoughtReader);
  const titleOf = ({ text, streaming }: TranscriptItem) => lastTitle(read(String(text ?? ''), streaming === true));
  return useLiveThought(sessionId, thought, titleOf) ?? '';
}

/** How long nothing goes on before a line says that the model thinks. */
const SILENCE_MS = 1_000;

interface Pace {
  /** Nothing goes on since then; 0: something does. */
  silentSince: number;
  /** The line says that the model thinks. */
  thinks?: boolean;
}

const newPace = (): Pace => ({ silentSince: 0 });

/** The lines that tell it on screen, by session: where one takes over from another in the same commit it goes on as it was.
 *  `stretch`: the work it tells of, or stands under. */
const lines = new Map<string, { pace: Pace; rows: number; stretch?: string }>();

/** The pace of a line that `tells`. One that goes on without the work it stood under begins anew: the model reads what came
 *  in between. */
function usePace(sessionId: string, stretch: string | undefined, tells: boolean): Pace | undefined {
  const own = useRef<{ pace: Pace; stretch?: string } | undefined>(undefined);
  if (!tells) own.current = undefined;
  else if (!own.current || own.current.stretch !== stretch) {
    const told = own.current ?? lines.get(sessionId);
    const leaves = told?.stretch !== undefined && told.stretch !== stretch;
    own.current = { pace: leaves ? { ...newPace(), thinks: true } : (told?.pace ?? newPace()), stretch };
  }
  const pace = own.current?.pace;
  useLayoutEffect(() => {
    if (!sessionId || !pace) return;
    let line = lines.get(sessionId);
    if (!line) {
      line = { pace, rows: 0 };
      lines.set(sessionId, line);
    }
    const held = line;
    held.rows += 1;
    held.pace = pace;
    held.stretch = stretch;
    return () => {
      held.rows -= 1;
      queueMicrotask(() => {
        if (held.rows === 0 && lines.get(sessionId) === held) lines.delete(sessionId);
      });
    };
  }, [pace, sessionId, stretch]);
  return pace;
}

/** Whether a line says that the model thinks (`pace.thinks`): not while a call runs or a text is written (`busy`), else at
 *  once where the thought is all there is to tell of (`only`), or once nothing else has gone on for `SILENCE_MS`. Gives the
 *  wait left until then (0: none). `rests`: something else was told before it. */
export function paceThinking(
  pace: Pace,
  { busy, only = false, rests }: { busy: boolean; only?: boolean; rests: boolean },
  now: number
): number {
  if (busy) {
    pace.silentSince = 0;
    pace.thinks = false;
    return 0;
  }
  pace.silentSince ||= now;
  const wait = pace.silentSince + SILENCE_MS - now;
  if (only || wait <= 0) pace.thinks = true;
  // A turn that begins with nothing told of says so: the model reads what it was sent.
  else pace.thinks ??= !rests;
  return Math.max(0, wait);
}

/** Whether the turn is at a state of its own, which the working line names: a retry, a compaction, the stop. */
function laneHolds(lane: Snapshot | null): boolean {
  const spinner = lane?.spinner;
  if (!spinner || spinner.active === false) return false;
  const mode = spinner.stopping === true ? 'stopping' : String(spinner.mode ?? '');
  const retry = spinner.attempt == null ? undefined : { attempt: Number(spinner.attempt) };
  return activityVerb({ mode, retry, now: 0 }) !== null;
}

/** Whether the line that `tells` of a session's turn says now that the model thinks. One line at a time does: the shut line
 *  over the work the turn is at, or its group's header where the thought has a title or is all there is, else the working
 *  line. */
export function useModelThinks(
  sessionId: string,
  {
    tells,
    stretch,
    calls,
    thought,
    only = calls.length === 0,
    writing = false,
    rests,
  }: {
    tells: boolean;
    stretch?: string;
    /** The calls made there. */
    calls: readonly TranscriptItem[];
    /** The thought it ends in. */
    thought?: TranscriptItem;
    /** That thought is all the line tells of. */
    only?: boolean;
    writing?: boolean;
    rests: boolean;
  }
): boolean {
  const pace = usePace(sessionId, stretch, tells);
  const outcomeUnknown = useToolOutcomeUnknown();
  const holds = useSessionLaneSelector(tells ? sessionId : '', laneHolds);
  const busy = writing || (tells && calls.some((item) => !toolItemDone(item) && !outcomeUnknown(item.id)));
  const wait = pace ? paceThinking(pace, { busy, only: only && thought?.streaming === true, rests }, Date.now()) : 0;
  const [, wake] = useReducer((count: number) => count + 1, 0);
  useEffect(() => {
    if (wait <= 0) return;
    const timer = setTimeout(wake, wait);
    return () => clearTimeout(timer);
  });
  return pace?.thinks === true && !holds;
}
