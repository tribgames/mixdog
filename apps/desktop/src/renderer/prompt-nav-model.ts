import { historyPositionOf } from '../../../../packages/protocol-client/src/rows.ts';
// @ts-expect-error The shared runtime module is plain ESM and has no declaration file.
import { isTranscriptCancelledStatusText } from '../../../../packages/protocol-client/src/shared/tool-execution-contract.mjs';
import { carriedFold } from './list-carry';
import { isVisibleTranscriptItem, userTranscriptDisplayText } from './transcript-row';
import type { TranscriptRowModel } from './transcript-rows';

/** Rail pitch per prompt, and the rail's longest extent: up to ten prompts sit 9px apart, past that the marks squeeze
 *  to keep the rail within 88px. */
const PROMPT_RAIL_PITCH = 9;
const PROMPT_RAIL_CAP = 88;
/** Marks closer than this merge into one (a 2px mark needs the gap to stay apart). */
const PROMPT_MARK_MIN_GAP = 5;
/** Rows the list shows at once. */
export const PROMPT_WINDOW = 7;
/** Fewer prompts than this have nowhere to go. */
export const PROMPT_NAV_MIN = 2;
/** A prompt jumped to lands this far below the view's top. */
export const PROMPT_LANDING_TOP = 20;
/** Pixels of wheel travel one prompt step takes. */
const WHEEL_NOTCH = 50;
/** A wheel pause longer than this starts a new step. */
const WHEEL_GAP_MS = 200;

export interface NavPrompt {
  readonly key: string;
  /** The prompt's row in the transcript's rows; -1 for a stored prompt the rows held do not reach. */
  readonly rowIndex: number;
  /** The stored record it shows, read as it is asked for: a prompt sent gets its record while its row stays as drawn
   *  (protocol-client `heldInPlace`). None for a prompt still sending, at the live end. */
  readonly position: string | undefined;
  readonly label: string;
}

/** A stored prompt (`thread/rewindTargets/list`). */
export interface StoredPrompt {
  readonly position: string;
  readonly text: string;
}

const oneLine = (text: string): string => text.replace(/\s+/g, ' ').trim();

/** The prompts the transcript draws, in order, each as one line. Rows carried on from a list already read are read from
 *  the ones it did not keep, and while none of those is a prompt the list is the one made before. */
export const navPrompts = carriedFold<
  TranscriptRowModel,
  { prompts: NavPrompt[]; changed: boolean },
  readonly NavPrompt[]
>({
  make: () => ({ prompts: [], changed: false }),
  rewind(state, from) {
    while ((state.prompts.at(-1)?.rowIndex ?? -1) >= from) {
      state.prompts.pop();
      state.changed = true;
    }
  },
  read(state, rows, from) {
    for (let rowIndex = from; rowIndex < rows.length; rowIndex += 1) {
      const row = rows[rowIndex] as TranscriptRowModel;
      if (row._tag !== 'UserMessage' || !isVisibleTranscriptItem(row.item)) continue;
      const text = userTranscriptDisplayText(row.item);
      if (isTranscriptCancelledStatusText(text)) continue;
      const { item } = row;
      state.prompts.push({
        key: String(row.key),
        rowIndex,
        label: oneLine(text),
        get position() {
          return historyPositionOf(item);
        },
      });
      state.changed = true;
    }
  },
  result(state, _rows, held) {
    if (held && !state.changed) return held;
    state.changed = false;
    return [...state.prompts];
  },
});

/** The two lists say the same. A prompt still sending is the same as itself alone: another made for it may be the one that
 *  gets the record. */
export function sameNavPrompts(left: readonly NavPrompt[], right: readonly NavPrompt[]): boolean {
  if (left === right) return true;
  return (
    left.length === right.length &&
    left.every((prompt, index) => {
      const other = right[index] as NavPrompt;
      return (
        prompt === other ||
        (prompt.key === other.key &&
          prompt.rowIndex === other.rowIndex &&
          prompt.position !== undefined &&
          prompt.position === other.position &&
          prompt.label === other.label)
      );
    })
  );
}

/** The conversation's prompts: the stored ones, oldest first, with the rows held standing in for those they show; a
 *  held prompt the store does not list (a steered one, one still sending) follows the held prompt before it, else
 *  precedes the one after it. Null `stored`: the held alone. */
export function mergeStoredPrompts(held: readonly NavPrompt[], stored: readonly StoredPrompt[] | null): NavPrompt[] {
  if (!stored) return [...held];
  const merged: NavPrompt[] = stored.map((prompt) => ({
    key: `stored:${prompt.position}`,
    rowIndex: -1,
    position: prompt.position,
    label: oneLine(userTranscriptDisplayText({ kind: 'user', text: prompt.text })),
  }));
  const at = new Map(merged.map((prompt, index) => [prompt.position, index]));
  // Inserts land at or before `after`, so a listed prompt further on has moved by `inserted`.
  let inserted = 0;
  let after = -1;
  const leading: NavPrompt[] = [];
  for (const prompt of held) {
    const listed = prompt.position === undefined ? undefined : at.get(prompt.position);
    let index = listed === undefined ? -1 : listed + inserted;
    if (index > after) {
      merged.splice(index, 0, ...leading);
      inserted += leading.length;
      index += leading.length;
      leading.length = 0;
      merged[index] = prompt;
      after = index;
    } else if (after >= 0) {
      after += 1;
      inserted += 1;
      merged.splice(after, 0, prompt);
    } else {
      leading.push(prompt);
    }
  }
  merged.push(...leading);
  return merged;
}

export function promptRailHeight(count: number): number {
  return Math.max(1, Math.min((count - 1) * PROMPT_RAIL_PITCH, PROMPT_RAIL_CAP));
}

export function promptMarkCount(count: number, railHeight: number): number {
  return Math.min(count, Math.max(2, Math.floor(railHeight / PROMPT_MARK_MIN_GAP) + 1));
}

/** The mark nearest the prompt's own place on the rail. */
export function promptMarkOf(index: number, count: number, marks: number): number {
  return marks >= count ? index : Math.round((index / (count - 1)) * (marks - 1));
}

/** The mark's top on a rail `height` tall, on a whole pixel so every dash draws equally sharp. */
export function promptMarkTop(index: number, count: number, height: number): number {
  return count <= 1 ? 0 : Math.round((index / (count - 1)) * height);
}

/** The prompt under the pointer on a rail `height` tall; null on a rail not laid out. */
export function promptIndexAt(count: number, top: number, height: number, y: number): number | null {
  if (count <= 0 || height <= 0) return null;
  return Math.round(clamp((y - top) / height, 0, 1) * (count - 1));
}

/** The first row of the list's window, centred on `index`. */
export function promptWindowStart(index: number, count: number): number {
  return clamp(index - Math.floor(PROMPT_WINDOW / 2), 0, Math.max(0, count - PROMPT_WINDOW));
}

/** The prompt being read with row `rowIndex` at the view's top: the last held one at or above it, else the one before
 *  the first held (a stored prompt above the rows held). With no prompt held, the rows are one turn's: the latest's
 *  when they reach the live end, else unknown (-1). */
export function promptAtRow(prompts: readonly NavPrompt[], rowIndex: number, liveEnd: boolean): number {
  let found = -1;
  let first = -1;
  for (let index = 0; index < prompts.length; index += 1) {
    const row = (prompts[index] as NavPrompt).rowIndex;
    if (row < 0) continue;
    if (first < 0) first = index;
    if (row > rowIndex) break;
    found = index;
  }
  if (first < 0) return liveEnd ? prompts.length - 1 : -1;
  return found >= 0 ? found : Math.max(0, first - 1);
}

export const clamp = (value: number, low: number, high: number): number => Math.max(low, Math.min(high, value));

/** One prompt per wheel notch; a trackpad's small deltas add up to a step. */
export function createWheelStepper(): (
  event: { deltaY: number; deltaMode: number; timeStamp: number },
  pageHeight: number
) => -1 | 0 | 1 {
  let sum = 0;
  let at = Number.NEGATIVE_INFINITY;
  return (event, pageHeight) => {
    const unit = event.deltaMode === 1 ? 16 : event.deltaMode === 2 ? pageHeight : 1;
    const dy = event.deltaY * unit;
    if (!dy) return 0;
    if (event.timeStamp - at > WHEEL_GAP_MS || Math.sign(dy) !== Math.sign(sum)) sum = 0;
    at = event.timeStamp;
    if (event.deltaMode !== 0 || Math.abs(dy) >= WHEEL_NOTCH) return Math.sign(dy) as -1 | 1;
    sum += dy;
    if (Math.abs(sum) < WHEEL_NOTCH) return 0;
    const step = Math.sign(sum) as -1 | 1;
    sum = 0;
    return step;
  };
}
