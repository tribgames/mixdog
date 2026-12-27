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
import { reducedMotion } from './markdown-stream-fade';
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
  type WokenBy,
} from './transcript-rows';
import {
  desktopToolActivityBrowserPage,
  desktopToolComputerReadinessNotice,
  runningCallWords,
} from './transcript-tool-core';
import {
  desktopToolActivityItemPresentation,
  flattenedToolActivityItems,
  startedTask,
  toolItemDone,
} from './transcript-tool-model';

/** What the working line says of the turn: the title of the thought the model is at, or the call at work and what it
 *  works on (`tool`). `unseen`: words for a screen reader alone, over a text that says itself what goes on. */
export interface LineWords {
  text: string;
  detail?: string;
  /** The words after `detail`, in a language that says what is done after what it is done to. */
  after?: string;
  tool?: true;
  unseen?: true;
  /** A sentence with a number in it, whatever the number: that changes in place. */
  kind?: string;
  /** Nothing of it goes on now. */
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

/** How many calls the turn made in `rows`. */
export const toolsUsed = (rows: readonly TranscriptRowModel[]): number =>
  rows.reduce((sum, row) => sum + (row._tag === 'ToolActivity' ? callsMade(row.items).length : 0), 0);

export const toolsUsedWords = (count: number): string => t('{{count}} tools used', { count });
export const thoughtWords = (): string => t('Thought (group)', { defaultValue: 'Thought' });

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

/** What the runtime woke the turn with, while it reads that. */
function wokenWords({ agent, shell, other }: WokenBy): LineWords {
  const count = agent + shell + other;
  const words = (one: string, many: string): LineWords => ({
    text: count === 1 ? one : many,
    kind: `woken ${count > 1}`,
  });
  if (agent === count) return words(t('Checking the agent reply'), t('Checking {{count}} agent replies', { count }));
  if (shell === count)
    return words(t('Checking the command result'), t('Checking {{count}} command results', { count }));
  return words(t('Checking the result'), t('Checking {{count}} results', { count }));
}

/** The words of what goes on now; null while nothing says any: a call has just ended, a thought has no title yet. */
function useToldWords(
  sessionId: string,
  work: ToolActivityRow | undefined,
  writing: boolean,
  folds: boolean
): LineWords | null {
  const outcomeUnknown = useToolOutcomeUnknown();
  const calls = work ? callsMade(work.items) : [];
  const last = work && groupSteps(work).at(-1);
  const [titleOf] = useState(titleReader);
  const title = useLiveThought(sessionId, !folds && isThought(last) ? last : undefined, titleOf);
  if (writing && !folds) return { text: t('Writing'), unseen: true };
  const running = calls.filter((item) => !toolItemDone(item) && !outcomeUnknown(item.id));
  if (running.length > 0) {
    const present = (call: TranscriptItem) =>
      desktopToolActivityItemPresentation(call, undefined, { startedTask: startedTask(sessionId, call) });
    return { ...runningCallWords(running, present), tool: true };
  }
  return title ? { text: title } : null;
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
  /** A text was written while the line stood without words. */
  wrote?: true;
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
      pace: leaves ? { ...newPace(), shown: null } : (told?.pace ?? newPace()),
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
  a === b ||
  (a !== null &&
    b !== null &&
    (a.kind ? a.kind === b.kind : a.text === b.text) &&
    a.detail === b.detail &&
    a.after === b.after &&
    a.unseen === b.unseen &&
    a.still === b.still);

/** Has `pace` say what is told, once the words before have stood; gives the wait left until then (0: none). */
export function paceWords(pace: Pace, told: LineWords | null, now: number): number {
  if (told) pace.silentSince = 0;
  else if (!pace.silentSince) pace.silentSince = now;
  const silent = told || pace.shown === undefined ? 0 : SILENCE_MS - (now - pace.silentSince);
  if (pace.shown !== undefined) {
    if (sameWords(pace.shown, told)) {
      pace.shown = told;
      return 0;
    }
    // A text that begins takes the words' place at once.
    const wait = told?.unseen ? 0 : Math.max(silent, WORDS_STAND_MS - (now - pace.since));
    if (wait > 0) return wait;
  }
  pace.shown = told;
  pace.since = now;
  return 0;
}

/** The same over a turn's folded work. `rest`: what the line says of a stretch that is over. With nothing told the words
 *  before stand, until a thought has gone on for `THOUGHT_MS`: from `thoughtAt`, or since nothing else went on. While a
 *  text is written they stand still. What goes on takes the place of the thinking at once. */
export function paceFoldedWords(
  pace: Pace,
  { told, rest, writing, thoughtAt }: { told: LineWords | null; rest?: LineWords; writing: boolean; thoughtAt: number },
  now: number
): number {
  if (told || writing) pace.silentSince = 0;
  else pace.silentSince = thoughtAt || pace.silentSince || now;
  // A text ends the thinking: what comes after it is told of as after a call.
  if (writing && !pace.shown) {
    pace.shown = undefined;
    pace.wrote = true;
  }
  const thinks = pace.silentSince ? pace.silentSince + THOUGHT_MS - now : 0;
  // A line that begins with nothing told of says so: the model reads what it was sent.
  const starts = pace.shown === undefined && rest === undefined && !writing && !pace.wrote;
  const next = told ?? (starts || (pace.silentSince && thinks <= 0) ? null : rest);
  if (next !== undefined) {
    if (pace.shown === undefined || !sameWords(pace.shown, next)) {
      const wait = pace.shown ? WORDS_STAND_MS - (now - pace.since) : 0;
      if (wait > 0) return wait;
      pace.since = now;
    }
    pace.shown = next;
  }
  return Math.max(0, thinks);
}

/** Where what stands after the words of a line stood when it was last drawn. */
const stood = new WeakMap<Element, number>();

/** What stands after the words goes along with them as they change their width, in one short move. */
export function slideAfterWords(line: Element | null | undefined): void {
  for (const part of line?.querySelectorAll<HTMLElement>('.tool-chevron') ?? []) {
    const left = part.offsetLeft;
    const before = stood.get(part);
    stood.set(part, left);
    if (before === undefined || Math.abs(before - left) < 1 || reducedMotion()) continue;
    part.animate?.([{ transform: `translateX(${before - left}px)` }, { transform: 'none' }], {
      duration: 200,
      easing: 'cubic-bezier(0.22, 1, 0.36, 1)',
    });
  }
}

/** The words the session's working line shows now (none: the mark alone), and whether it came here from another row
 *  (`moved`). Where work folds (`folds`) two lines tell of it: the one over the folded work (`fold`, with `said`) says what
 *  is at work there, and the band under it what the model does of itself. */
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
  const told = useToldWords(sessionId, work, writing, folds);
  const { pace, moved } = usePace(sessionId, said, fold?.key ?? work?.key);
  const used = useMemo((): LineWords | undefined => {
    const calls = work ? callsMade(work.items) : [];
    if (fold?.woke && calls.length === 0) return { ...wokenWords(fold.woke), tool: true };
    if (!fold || !work) return undefined;
    // Without how long a thought took: beside the turn's own time it would be a second one.
    const count = toolsUsed(fold.rows);
    if (count === 0) return { text: thoughtWords(), tool: true, still: true };
    return { text: toolsUsedWords(count), kind: 'used', tool: true, still: true };
  }, [work, fold]);
  const rest = fold?.over || used?.kind !== 'used' ? used : undefined;
  const last = work && !fold?.over ? groupSteps(work).at(-1) : undefined;
  const thoughtAt = isThought(last) && last?.streaming === true ? Number(last.startedAt) || 0 : 0;
  const wait = folds
    ? paceFoldedWords(pace, { told, rest, writing, thoughtAt }, Date.now())
    : paceWords(pace, told, Date.now());
  const [, wake] = useReducer((count: number) => count + 1, 0);
  useEffect(() => {
    if (wait <= 0) return;
    const timer = setTimeout(wake, wait);
    return () => clearTimeout(timer);
  });
  const thinking = { text: thinkingLabel(), tool: true } as const;
  if (!folds) return { words: pace.shown ?? thinking, moved };
  if (said) return { words: pace.shown ?? used ?? null, moved: false };
  if (writing) return { words: null, moved };
  if (pace.shown === null) return { words: thinking, moved };
  return { words: fold ? null : (pace.shown ?? null), moved };
}
