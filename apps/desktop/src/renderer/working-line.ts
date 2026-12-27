import {
  type ReactNode,
  type RefObject,
  useEffect,
  useLayoutEffect,
  useMemo,
  useReducer,
  useRef,
  useState,
  useSyncExternalStore,
} from 'react';
import { thinkingLabel } from './activity-verbs';
import { holdsAskUser } from './ask-user-record';
import { browserOpenedPage, savedSignInSites } from './browser-peek-line';
import { useToolOutcomeUnknown } from './connection-link-store';
import { connectorCardIds } from './connectors-model';
import type { Snapshot, TranscriptItem } from './desktop-types';
import { t } from './i18n';
import { defaultSessionLaneStore, useSessionLaneSelector } from './session-lane-store';
import { formatTurnDuration } from './text-format';
import { thoughtReader, thoughtTitle } from './thought-text';
import { type ToolActivityExpansion, toolActivityCallExpands } from './tool-activity-expansion';
import { transcriptArtifacts } from './transcript-artifacts';
import { transcriptRowNamespace } from './transcript-virtual-cache';
import {
  groupSteps,
  isTaskReportCard,
  isThought,
  type ToolActivityRow,
  type TranscriptRowModel,
  type TurnWorkRow,
} from './transcript-rows';
import {
  desktopToolActivityBrowserPage,
  desktopToolComputerReadinessNotice,
  toolWorkSummary,
} from './transcript-tool-core';
import { flattenedToolActivityItems, startedTask, toolItemDone } from './transcript-tool-model';

/** What the working line says of the turn: the title of the thought the model is at, or what its calls do (`tool`).
 *  `unseen`: words for a screen reader alone, over a text that says itself what goes on. */
export interface LineWords {
  text: string;
  tool?: true;
  unseen?: true;
  /** A sentence with a number in it, whatever the number: that changes in place. */
  kind?: string;
  /** No light goes over them. */
  still?: true;
}

/** Draws the working line in the header of the group it stands in; `said` takes its words for the group's name and for a
 *  screen reader, which is not told the clock. */
export type WorkingLine = (said: Said) => ReactNode;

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

/** What the line over a stretch of a turn's work says of it, at work or over: what its calls do, else what woke its turn. */
export function turnWorkLabel(row: TurnWorkRow): string {
  // Without how long a thought took: beside the turn's own time it would be a second one.
  if (row.thoughts) return thoughtWords();
  const calls = callsIn(row.rows);
  if (calls.length > 0 || row.tools) return toolWorkSummary(calls, { total: row.tools ?? 0 });
  const { agent = 0, shell = 0, other = 0 } = row.woke ?? {};
  const said = [
    agent > 0 ? t('{{count}} agent replies', { count: agent }) : '',
    shell > 0 ? t('{{count}} commands finished', { count: shell }) : '',
    other > 0 ? t('{{count}} background tasks', { count: other }) : '',
  ].filter(Boolean);
  return said.join(' · ') || (row.line ? thoughtWords() : t('Complete'));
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

/** Whether the working line can stand in the header of `group`, with nothing of the group under it: calls that leave a card
 *  under their round, or wait for an answer, or stand open by the reader's setting, have the line stand under them. */
export function hostsWorkingLine({ items }: ToolActivityRow, mode: ToolActivityExpansion): boolean {
  if (mode === 'all') return false;
  if (mode !== 'collapsed' && flattenedToolActivityItems(items).some((item) => toolActivityCallExpands(item, mode)))
    return false;
  return !items.some(holdsAskUser) && !leavesCards(items);
}

/** The turn whose work the reader has open over its line, by session: what comes next in that turn stands open too, until
 *  they fold it or another turn runs. */
const openedWork = new Map<string, string>();
const openedWorkListeners = new Set<() => void>();
const onOpenedWork = (listener: () => void): (() => void) => {
  openedWorkListeners.add(listener);
  return () => openedWorkListeners.delete(listener);
};

/** The turn whose work stands open in the session, '' for none: it goes along as the conversation moves between windows. */
export const openedWorkOf = (sessionId: string): string => openedWork.get(sessionId) ?? '';

export function setOpenedWork(sessionId: string, turn: string): void {
  if (turn) openedWork.set(sessionId, turn);
  else openedWork.delete(sessionId);
  for (const listener of openedWorkListeners) listener();
}

/** The stretches of turns' work the reader opened or shut over their line, by the keys of their rows (turn-fold.ts). */
let chosenWork: ReadonlyMap<string, boolean> = new Map();
const readChosenWork = () => chosenWork;
export const useChosenWork = (): ReadonlyMap<string, boolean> =>
  useSyncExternalStore(onOpenedWork, readChosenWork, readChosenWork);

const ofSession = (key: string, sessionId: string): boolean => key.startsWith(`${transcriptRowNamespace(sessionId)}:`);
export const chosenWorkOf = (sessionId: string): [string, boolean][] =>
  [...chosenWork].filter(([key]) => ofSession(key, sessionId));

function writeChosenWork(next: ReadonlyMap<string, boolean>): void {
  chosenWork = next;
  for (const listener of openedWorkListeners) listener();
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

/** `turnKey`: the turn, where the session's lane names none. */
export function useOpenedWork(sessionId: string, turnKey: string): [open: boolean, toggle: () => void] {
  const turn = () => String(defaultSessionLaneStore.get(sessionId)?.turnId || turnKey);
  const read = () => openedWork.has(sessionId) && openedWork.get(sessionId) === turn();
  const open = useSyncExternalStore(onOpenedWork, read, read);
  return [open, () => setOpenedWork(sessionId, read() ? '' : turn())];
}

/** Reads the title of the thought it is given, as far as that one has come. */
function titleReader(): (thought: TranscriptItem) => string {
  const read = thoughtReader();
  let last: { thought: TranscriptItem; title: string } | undefined;
  return (thought) => {
    if (last?.thought !== thought)
      last = { thought, title: thoughtTitle(String(thought.text ?? ''), thought.streaming === true, read) };
    return last.title;
  };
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

/** How long the line's words stand before others take their place, and how long nothing is told before it says that the
 *  model thinks: over a turn's folded work (`TurnWorkRow`), once a thought has gone on for a while. */
const WORDS_STAND_MS = 650;
const SILENCE_MS = 1_000;
const THOUGHT_MS = 5_000;

/** `null`: the model thinks. */
type Shown = LineWords | null;
interface Pace {
  shown: Shown | undefined;
  since: number;
  /** Nothing has been told since then; 0: something is. */
  silentSince: number;
  /** The same as `shown` for the band under folded work, which says that the model thinks or nothing. */
  thinks?: boolean;
}

const newPace = (): Pace => ({ shown: undefined, since: 0, silentSince: 0 });

/** Takes the words of the line that stands in a group's header, for the group. */
type Said = RefObject<HTMLElement | null>;

/** The lines on screen, by session: one that leaves a row for another in the same commit goes on with the words it had.
 *  `stretch`: the work it tells of. */
const lines = new Map<string, { pace: Pace; rows: number; said?: Said; stretch?: string }>();

export const lineStands = (sessionId: string): boolean => lines.has(sessionId);

/** `moved`: the line stood in another row until the commit that mounted this one. A line that goes on without the work it
 *  told of leaves its words there: the model reads what came in between. */
function usePace(
  sessionId: string,
  said: Said | undefined,
  stretch: string | undefined
): { pace: Pace; moved: boolean } {
  const own = useRef<{ pace: Pace; moved: boolean; stretch?: string } | null>(null);
  if (!own.current || own.current.stretch !== stretch) {
    const line = lines.get(sessionId);
    const told = own.current ?? line;
    const leaves = told?.stretch !== undefined && told.stretch !== stretch;
    own.current = {
      pace: leaves ? { ...newPace(), shown: null, thinks: true } : (told?.pace ?? newPace()),
      moved: own.current?.moved ?? (line !== undefined && (!said || line.said !== said)),
      stretch,
    };
  }
  const { pace } = own.current;
  useLayoutEffect(() => {
    if (!sessionId) return;
    let line = lines.get(sessionId);
    if (!line) {
      line = { pace, rows: 0 };
      lines.set(sessionId, line);
    }
    const held = line;
    held.rows += 1;
    held.pace = pace;
    held.said = said;
    held.stretch = stretch;
    return () => {
      held.rows -= 1;
      queueMicrotask(() => {
        if (held.rows === 0 && lines.get(sessionId) === held) lines.delete(sessionId);
      });
    };
  }, [pace, sessionId, said, stretch]);
  return own.current;
}

const sameWords = (a: Shown, b: Shown): boolean =>
  a === b || (a !== null && b !== null && (a.kind ? a.kind === b.kind : a.text === b.text) && a.unseen === b.unseen);

/** Has `pace` say what is told, once the words before have stood; gives the wait left until then (0: none). */
export function paceWords(pace: Pace, told: LineWords | null, now: number): number {
  if (told) pace.silentSince = 0;
  else if (!pace.silentSince) pace.silentSince = now;
  if (pace.shown === undefined || !sameWords(pace.shown, told)) {
    const silent = told ? 0 : SILENCE_MS - (now - pace.silentSince);
    // A text that begins takes the words' place at once.
    const wait = pace.shown === undefined || told?.unseen ? 0 : Math.max(silent, WORDS_STAND_MS - (now - pace.since));
    if (wait > 0) return wait;
    pace.since = now;
  }
  pace.shown = told;
  return 0;
}

/** Whether the band under a turn's folded work says that the model thinks (`pace.thinks`): not while a call runs or a text
 *  is written (`busy`), else once a thought has gone on for `THOUGHT_MS`: from `thoughtAt`, or since nothing else went on.
 *  Gives the wait left until then (0: none). `rests`: the line over the work tells of a stretch that is over, or that no
 *  call was made in yet. */
export function paceThinking(
  pace: Pace,
  { busy, rests, thoughtAt }: { busy: boolean; rests: boolean; thoughtAt: number },
  now: number
): number {
  if (busy) {
    pace.silentSince = 0;
    pace.thinks = false;
    return 0;
  }
  pace.silentSince = thoughtAt || pace.silentSince || now;
  const wait = pace.silentSince + THOUGHT_MS - now;
  if (wait <= 0) pace.thinks = true;
  else if (rests) pace.thinks = false;
  // A turn that begins with nothing told of says so: the model reads what it was sent.
  else pace.thinks ??= true;
  return Math.max(0, wait);
}

/** The words the session's working line shows now (none: the mark alone), and whether it came here from another row
 *  (`moved`). Where work folds (`folds`) the line over it (`fold`) says what its calls do, and this one, the band under it,
 *  that the model thinks. */
export function useLineWords(
  sessionId: string,
  {
    work,
    writing = false,
    said,
    fold,
    folds = false,
  }: { work?: ToolActivityRow; writing?: boolean; said?: Said; fold?: TurnWorkRow; folds?: boolean }
): { words: LineWords | null; moved: boolean } {
  const { pace, moved } = usePace(sessionId, said, fold?.key ?? work?.key);
  const outcomeUnknown = useToolOutcomeUnknown();
  const made = useMemo(() => (fold ? callsIn(fold.rows) : work ? callsMade(work.items) : []), [fold, work]);
  const running = made.some((item) => !toolItemDone(item) && !outcomeUnknown(item.id));
  const last = work && groupSteps(work).at(-1);
  const thought = isThought(last) ? last : undefined;
  const [titleOf] = useState(titleReader);
  const title = useLiveThought(sessionId, folds ? undefined : thought, titleOf);
  let wait: number;
  if (folds) {
    const rests = fold !== undefined && (fold.over === true || made.length === 0);
    const thoughtAt = thought?.streaming === true && !fold?.over ? Number(thought.startedAt) || 0 : 0;
    wait = paceThinking(pace, { busy: running || writing, rests, thoughtAt }, Date.now());
  } else {
    let told: LineWords | null = null;
    if (writing) told = { text: t('Writing'), unseen: true };
    else if (running && work) {
      const text = toolWorkSummary(work.items, { startedKindOf: (item) => startedTask(sessionId, item)?.kind });
      told = { text, kind: 'calls', tool: true };
    } else if (title) told = { text: title };
    wait = paceWords(pace, told, Date.now());
  }
  const [, wake] = useReducer((count: number) => count + 1, 0);
  useEffect(() => {
    if (wait <= 0) return;
    const timer = setTimeout(wake, wait);
    return () => clearTimeout(timer);
  });
  const thinking = { text: thinkingLabel(), tool: true } as const;
  if (folds) return { words: pace.thinks ? thinking : null, moved };
  return { words: pace.shown ?? thinking, moved };
}
