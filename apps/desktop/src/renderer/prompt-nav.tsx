import {
  type CSSProperties,
  type MouseEvent,
  type RefObject,
  useCallback,
  useEffect,
  useId,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
  useSyncExternalStore,
} from 'react';
import { flushSync } from 'react-dom';
import './desktop/prompt-nav.css';
import { t } from './i18n';
import { type LayoutReader, layoutReader } from './layout-reader';
import {
  clamp,
  createWheelStepper,
  mergeStoredPrompts,
  type NavPrompt,
  navPrompts,
  PROMPT_LANDING_TOP,
  PROMPT_NAV_MIN,
  PROMPT_WINDOW,
  promptAtRow,
  promptIndexAt,
  promptMarkCount,
  promptMarkOf,
  promptRailHeight,
  promptMarkTop,
  promptWindowStart,
  rowOfPrompt,
  sameNavPrompts,
  type StoredPrompt,
} from './prompt-nav-model';
import { getPromptRail, subscribePromptRail } from './prompt-rail-preference';
import {
  openReaderPlace,
  owedReaderPlace,
  pendingReaderPlace,
  readerPlace,
  readerRows,
  useReaderPane,
} from './transcript-list-reader-place';
import { byFinger, isHovered } from './touch-gestures';
import type { TranscriptRowModel } from './transcript-rows';
import { TOUCH_POINTER_QUERY, useMediaBand } from './use-responsive-shell-bands';

const IS_MAC = typeof navigator !== 'undefined' && /Mac/i.test(navigator.platform);
const ROW = '.transcript-virtual-row-content';
const SPACE = '.transcript-virtual-space';
const LANDING = 'data-prompt-landing';
/** A view this close to its end stands at the last prompt. */
const AT_END_SLACK = 8;
/** The prompt that began at or above this line under the view's top is the one being read. */
const READING_LINE = 64;
/** Surfaces inside the conversation that keep Alt+arrows for themselves; the composer's field does not use them. */
const OWN_KEYS = 'input, select, [contenteditable="true"], .monaco-editor, .xterm, .rich-markdown';
const COMPOSER_FIELD = '.composer-text-field';
/** How far a jumped-to row may sit from where it was put and still count as put there (scroll rounding). */
const LANDED_SLACK = 2;
/** Stored prompts read per request (the list's most). */
const STORED_PAGE = 200;
/** The width of the rail, and of a gutter that holds it whole. */
const RAIL_GUTTER = 36;
/** Rows that start the reading column (12-transcript.css); a blank row takes no room and no inset. */
const COLUMN_ROWS = ['AssistantPart', 'UserMessage']
  .map((tag) => `${ROW}[data-tag="${tag}"]:not([data-blank="true"])`)
  .join(', ');
/** On the root: what moves the gutter without a resize. A skin (33-skin.css) and the phone layout (07-mobile-chrome.css)
 *  set the rows' inset; the scrollbar reserve the column is centred with is inline (scrollbar-metrics.ts). */
const GUTTER_ATTRIBUTES = ['data-mixdog-skin', 'data-mixdog-mobile-tabs', 'style'];

/** Alt+Up / Alt+Down (Cmd+Option on macOS): the previous or next prompt. */
function promptStepOf(event: KeyboardEvent, isMac = IS_MAC): -1 | 0 | 1 {
  if (event.key !== 'ArrowUp' && event.key !== 'ArrowDown') return 0;
  if (!event.altKey || event.shiftKey || event.ctrlKey || event.metaKey !== isMac) return 0;
  const target = event.target as Partial<Element> | null;
  if (target?.closest?.(OWN_KEYS)) return 0;
  if (target?.closest?.('textarea') && !target.closest(COMPOSER_FIELD)) return 0;
  return event.key === 'ArrowUp' ? -1 : 1;
}

/** The row being read at the view's top; past every row at the view's end. */
function readingRow(view: HTMLElement): number {
  if (view.scrollHeight - view.scrollTop - view.clientHeight <= AT_END_SLACK) return Number.POSITIVE_INFINITY;
  const line = view.getBoundingClientRect().top + READING_LINE;
  let row = readerRows(view)?.from ?? -1;
  for (const element of view.querySelectorAll<HTMLElement>(`${ROW}[data-tag="UserMessage"]`)) {
    const index = Number(element.dataset.index);
    if (index > row && element.getBoundingClientRect().top <= line) row = index;
  }
  return row;
}

/** Where the reading column starts from the view's left edge; null before a row is drawn. */
function readGutter(view: HTMLElement): number | null {
  const row = view.querySelector<HTMLElement>(COLUMN_ROWS);
  if (!row) return null;
  const pad = Number.parseFloat(row.ownerDocument.defaultView?.getComputedStyle(row).paddingLeft ?? '') || 0;
  return row.getBoundingClientRect().left - view.getBoundingClientRect().left + pad;
}

/** The row's top under the view's top a jump puts it at: 20px, less when the rows above it cannot scroll that far. */
function landingTop(view: HTMLElement | null, index: number, element: HTMLElement | null): number {
  const space = view?.querySelector(SPACE);
  if (!element || !space) return index > 0 ? PROMPT_LANDING_TOP : 0;
  const above = element.getBoundingClientRect().top - space.getBoundingClientRect().top;
  return clamp(Math.floor(above), 0, PROMPT_LANDING_TOP);
}

const identity = (prompt: NavPrompt): string => prompt.position ?? prompt.key;

const paneOf = (view: HTMLElement): HTMLElement | null =>
  view.closest<HTMLElement>('.conversation') ?? view.parentElement;

type ListStoredPrompts = NonNullable<NonNullable<typeof window.mixdogDesktop>['listRewindTargets']>;

/** The session's stored prompts, oldest first, a page after the other while they are `wanted` (null once they are not).
 *  Prompts are added and taken back at the end alone, so a page that reaches one of `known`, those read before, is
 *  followed by the ones known before it. */
async function readStoredPrompts(
  list: ListStoredPrompts,
  sessionId: string,
  wanted: () => boolean,
  known: readonly StoredPrompt[]
): Promise<StoredPrompt[] | null> {
  const newestFirst: StoredPrompt[] = [];
  let cursor: string | undefined;
  do {
    const page = await list(sessionId, cursor ? { cursor, limit: STORED_PAGE } : { limit: STORED_PAGE });
    newestFirst.push(...page.data);
    cursor = page.nextCursor;
    if (!cursor) break;
    const oldest = page.data.at(-1)?.position;
    const at = known.findLastIndex((prompt) => prompt.position === oldest);
    if (at >= 0) return [...known.slice(0, at), ...newestFirst.reverse()];
  } while (wanted());
  return cursor ? null : newestFirst.reverse();
}

/** The newest stored prompt of the rows held: at the live end, another one says the stored prompts changed (a prompt
 *  sent, an undo). */
const newestStored = (held: readonly NavPrompt[]): string =>
  held.findLast((prompt) => prompt.position !== undefined)?.position ?? '';

/** The prompt last jumped to: where it is listed, the top it was put at, and the newest prompt then. */
interface Jumped {
  readonly id: string;
  index: number;
  readonly position: string | undefined;
  readonly top: number;
  readonly newest: string;
}

/** Where the prompt jumped to is listed now; -1 when it is not. */
function jumpedIndex(list: readonly NavPrompt[], jumped: Jumped): number {
  const known = list[jumped.index];
  if (!known || identity(known) !== jumped.id) {
    jumped.index = list.findIndex((prompt) => identity(prompt) === jumped.id);
  }
  return jumped.index;
}

/** The session's stored prompts, oldest first, read again when `refresh` changes; null when the host lists none. */
function useStoredPrompts(sessionId: string, refresh: string): readonly StoredPrompt[] | null {
  const [stored, setStored] = useState<{ sessionId: string; prompts: StoredPrompt[] } | null>(null);
  const known = useRef(stored);
  known.current = stored;
  // biome-ignore lint/correctness/useExhaustiveDependencies: `refresh` names when the stored prompts changed
  useEffect(() => {
    const list = window.mixdogDesktop?.listRewindTargets;
    if (!sessionId || !list) return undefined;
    let live = true;
    const before = known.current?.sessionId === sessionId ? known.current.prompts : [];
    // A host that cannot list them leaves the rows held to stand alone.
    readStoredPrompts(list, sessionId, () => live, before).then(
      (prompts) => {
        if (live && prompts) setStored({ sessionId, prompts });
      },
      () => undefined
    );
    return () => {
      live = false;
    };
  }, [sessionId, refresh]);
  return stored && stored.sessionId === sessionId ? stored.prompts : null;
}

interface PromptNavProps {
  rows: readonly TranscriptRowModel[];
  viewport: RefObject<HTMLDivElement | null>;
  sessionKey: string;
  /** The stored session ('' for a draft): its whole list of prompts is read. */
  sessionId: string;
  /** The rows held reach the conversation's live end. */
  liveEnd: boolean;
  pauseFollow: () => void;
  /** Takes the reader to the live end (a prompt not stored yet). */
  toEnd: () => void;
}

/** The jumps to one of the prompts `listed` now, and which of them the reader is at: a jump opens the prompt at the top of
 *  the view and tints it a moment. `onCurrent` is told the prompt jumped to, and `onMoved` of each scroll; a scroll itself
 *  reads nothing but whether the last jump still stands. */
function usePromptJumps(
  { rows, viewport, sessionKey, liveEnd, pauseFollow, toEnd }: PromptNavProps,
  listed: RefObject<readonly NavPrompt[]>,
  onCurrent?: (index: number) => void,
  onMoved?: () => void
) {
  const readerPane = useReaderPane();
  const rowsRef = useRef(rows);
  rowsRef.current = rows;
  /** The prompt the reader was last read to be at. */
  const currentRef = useRef(-1);
  // The prompt last jumped to and the top it was put at: the current one while the view stays where the jump left it
  // and no prompt has been added since (a send may move nothing when the jump sat at the view's end).
  const anchor = useRef<Jumped | null>(null);
  const liveEndRef = useRef(liveEnd);
  liveEndRef.current = liveEnd;
  const stopLanding = useRef<(() => void) | null>(null);

  const setCurrent = useCallback(
    (index: number) => {
      currentRef.current = index;
      onCurrent?.(index);
    },
    [onCurrent]
  );

  const readNow = useCallback((): number => {
    const view = viewport.current;
    const list = listed.current;
    if (!view || list.length === 0) return -1;
    const jumped = anchor.current;
    if (jumped) {
      const kept = jumpedIndex(list, jumped);
      const newest = list[list.length - 1];
      if (kept >= 0 && newest && identity(newest) === jumped.newest) return kept;
      anchor.current = null;
    }
    const found = promptAtRow(list, readingRow(view), liveEndRef.current);
    return found >= 0 ? found : Math.min(currentRef.current, list.length - 1);
  }, [listed, viewport]);

  /** Where the last prompt looked for was found among the rows. */
  const foundRow = useRef(-1);
  /** The prompt's transcript row as drawn; null while the list has not drawn it. */
  const drawnRowOf = useCallback((view: HTMLElement, prompt: NavPrompt): HTMLElement | null => {
    const row = rowOfPrompt(rowsRef.current, prompt, foundRow.current);
    foundRow.current = row;
    return row < 0 ? null : view.querySelector<HTMLElement>(`${ROW}[data-index="${row}"]`);
  }, []);

  /** Tints the prompt's bubble once its row is on the page (the list may read it in first). */
  const tintOnLanding = useCallback(
    (prompt: NavPrompt) => {
      stopLanding.current?.();
      const view = viewport.current;
      if (!view) return;
      const mark = (): boolean => {
        const element = drawnRowOf(view, prompt);
        if (!element) return false;
        element.removeAttribute(LANDING);
        void element.offsetWidth;
        element.setAttribute(LANDING, '');
        const ended = (event: AnimationEvent) => {
          if (event.animationName !== 'prompt-nav-landing') return;
          element.removeAttribute(LANDING);
          element.removeEventListener('animationend', ended);
        };
        element.addEventListener('animationend', ended);
        return true;
      };
      if (mark()) return;
      const observer = new MutationObserver(() => {
        if (mark()) stop();
      });
      const stop = () => {
        observer.disconnect();
        if (stopLanding.current === stop) stopLanding.current = null;
      };
      observer.observe(view, { childList: true, subtree: true });
      stopLanding.current = stop;
    },
    [drawnRowOf, viewport]
  );

  const land = useCallback(
    (index: number) => {
      const prompt = listed.current[index];
      if (!prompt) return;
      const view = viewport.current;
      const element = view ? drawnRowOf(view, prompt) : null;
      const top = landingTop(view, index, element);
      const newest = listed.current[listed.current.length - 1] ?? prompt;
      anchor.current = { id: identity(prompt), index, position: prompt.position, top, newest: identity(newest) };
      setCurrent(index);
      if (prompt.position === undefined) {
        toEnd();
      } else if (readerPane) {
        pauseFollow();
        openReaderPlace(readerPane, sessionKey, {
          position: prompt.position,
          ...(prompt.rowIndex >= 0 ? { key: prompt.key } : {}),
          top,
        });
      }
      tintOnLanding(prompt);
    },
    [drawnRowOf, listed, pauseFollow, readerPane, sessionKey, setCurrent, tintOnLanding, toEnd, viewport]
  );

  /** Whether the view still stands where the last jump put it: the jump still being put, or its row at the top it was
   *  put at (or as near as the view's end allowed). Any other move (the jump to latest, a send, a find) lets it go. */
  const jumpStands = useCallback(
    (view: HTMLElement): boolean => {
      const jumped = anchor.current;
      if (!jumped) return false;
      if (jumped.position !== undefined && readerPane) {
        if (pendingReaderPlace(readerPane, sessionKey)?.position === jumped.position) return true;
        if (
          owedReaderPlace(readerPane, sessionKey) &&
          readerPlace(readerPane, sessionKey)?.position === jumped.position
        )
          return true;
      }
      const prompt = listed.current[jumpedIndex(listed.current, jumped)];
      const element = prompt ? drawnRowOf(view, prompt) : null;
      const space = view.querySelector(SPACE);
      if (!element || !space) return false;
      const off = element.getBoundingClientRect().top - space.getBoundingClientRect().top - view.scrollTop - jumped.top;
      if (Math.abs(off) <= LANDED_SLACK) return true;
      const end = view.scrollHeight - view.clientHeight;
      return off > 0 ? view.scrollTop >= end - LANDED_SLACK : view.scrollTop <= LANDED_SLACK;
    },
    [drawnRowOf, listed, readerPane, sessionKey]
  );

  useEffect(() => {
    const view = viewport.current;
    if (!view) return undefined;
    const onScroll = () => {
      if (anchor.current && !jumpStands(view)) {
        anchor.current = null;
        stopLanding.current?.();
      }
      onMoved?.();
    };
    view.addEventListener('scroll', onScroll, { passive: true });
    return () => view.removeEventListener('scroll', onScroll);
  }, [viewport, jumpStands, onMoved]);

  useEffect(() => () => stopLanding.current?.(), []);

  /** Jumps to the prompt before or after the one the reader is at; false: there is nowhere to go. */
  const step = useCallback(
    (direction: -1 | 1): boolean => {
      const last = listed.current.length - 1;
      if (last + 1 < PROMPT_NAV_MIN) return false;
      land(clamp(readNow() + direction, 0, last));
      return true;
    },
    [land, listed, readNow]
  );

  return { currentRef, land, readNow, setCurrent, step };
}

/** Alt+Up/Down anywhere in the conversation, the composer included, is given to `step`; taken before the transcript reads
 *  it as paging, when `step` takes it. */
function usePromptKeys(viewport: RefObject<HTMLDivElement | null>, step: (direction: -1 | 1) => boolean): void {
  useEffect(() => {
    const view = viewport.current;
    const pane = view && paneOf(view);
    if (!pane) return undefined;
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.defaultPrevented || event.isComposing) return;
      const direction = promptStepOf(event);
      if (!direction || !step(direction)) return;
      event.preventDefault();
      event.stopPropagation();
    };
    pane.addEventListener('keydown', onKeyDown, true);
    return () => pane.removeEventListener('keydown', onKeyDown, true);
  }, [viewport, step]);
}

/** A session's stored prompts as read for the newest of them the rows held then: undefined while the read is on its way
 *  (`owed`: the steps pressed meanwhile), null when it failed. */
interface StoredRead {
  readonly of: string;
  readonly newest: string;
  prompts: readonly StoredPrompt[] | null | undefined;
  readonly owed: (-1 | 1)[];
}

/** Where the rail is not drawn (a touch layout, or turned off), the keys alone: the rows, the view and the stored prompts
 *  are read when one is pressed. */
function PromptKeys(props: PromptNavProps) {
  const { viewport } = props;
  const latest = useRef(props);
  latest.current = props;
  const listed = useRef<readonly NavPrompt[]>([]);
  const { step } = usePromptJumps(props, listed);
  const stored = useRef<StoredRead | null>(null);
  const live = useRef(true);
  useEffect(() => {
    live.current = true;
    return () => {
      live.current = false;
    };
  }, []);
  const stepNow = useCallback(
    (direction: -1 | 1): boolean => {
      const { rows, sessionId, liveEnd } = latest.current;
      const held = navPrompts(rows);
      const list = window.mixdogDesktop?.listRewindTargets;
      const known = stored.current?.of === sessionId ? stored.current : null;
      if (sessionId && list && (!known || (liveEnd && known.newest !== newestStored(held)))) {
        const read: StoredRead = { of: sessionId, newest: newestStored(held), prompts: undefined, owed: [direction] };
        stored.current = read;
        const wanted = () => live.current && stored.current === read && latest.current.sessionId === sessionId;
        const answered = (prompts: readonly StoredPrompt[] | null) => {
          read.prompts = prompts;
          if (wanted()) for (const each of read.owed.splice(0)) stepNow(each);
        };
        readStoredPrompts(list, sessionId, wanted, known?.prompts ?? []).then(
          (prompts) => {
            if (prompts) answered(prompts);
            else if (stored.current === read) stored.current = null;
          },
          () => answered(null)
        );
        return true;
      }
      if (known && known.prompts === undefined) {
        known.owed.push(direction);
        return true;
      }
      listed.current = mergeStoredPrompts(held, known?.prompts ?? null);
      return step(direction);
    },
    [step]
  );
  usePromptKeys(viewport, stepNow);
  return null;
}

/** The rows' prompts; the same list while it says the same, whatever else of the rows changed. */
function useHeldPrompts(rows: readonly TranscriptRowModel[]): readonly NavPrompt[] {
  const held = useRef<readonly NavPrompt[]>([]);
  const read = navPrompts(rows);
  if (!sameNavPrompts(held.current, read)) held.current = read;
  return held.current;
}

/** The user's own prompts as a rail of dots in the transcript's left gutter, with a list beside it on hover: a
 *  prompt picked there, or stepped to with Alt+Up/Down anywhere in the conversation, is opened at the top of the view
 *  and tinted a moment. The whole conversation's prompts are listed: one the rows held do not reach is read in. */
export function PromptNav(props: PromptNavProps) {
  const enabled = useSyncExternalStore(subscribePromptRail, getPromptRail, () => true);
  // A touch reader has no hover to open the list with. A viewer that cannot tell its pointer has the rail.
  const touch = useMediaBand(TOUCH_POINTER_QUERY);
  return enabled && !touch ? <PromptRail {...props} /> : <PromptKeys {...props} />;
}

function PromptRail(props: PromptNavProps) {
  const { rows, viewport, sessionKey, sessionId, liveEnd } = props;
  const held = useHeldPrompts(rows);
  const refreshRef = useRef('');
  if (liveEnd) refreshRef.current = newestStored(held);
  const stored = useStoredPrompts(sessionId, refreshRef.current);
  // A prompt stored since the merge is merged with its record; one that has its record keeps it.
  const unsent = useMemo(() => held.filter((prompt) => prompt.position === undefined), [held]);
  const sending = unsent.filter((prompt) => prompt.position === undefined).length;
  // biome-ignore lint/correctness/useExhaustiveDependencies: `sending` tells that a prompt of `held` got its record
  const prompts = useMemo(() => mergeStoredPrompts(held, stored), [held, stored, sending]);
  const count = prompts.length;
  const shown = count >= PROMPT_NAV_MIN;
  const listId = useId();
  const [current, setCurrentMark] = useState(-1);
  const [hover, setHoverState] = useState<number | null>(null);
  const [windowStart, setWindowStart] = useState(0);
  const [gutter, setGutter] = useState<number | null>(null);
  const gutterNow = useRef(gutter);
  gutterNow.current = gutter;
  const promptsRef = useRef<readonly NavPrompt[]>(prompts);
  promptsRef.current = prompts;
  const hoverRef = useRef(hover);
  hoverRef.current = hover;
  const zoneRef = useRef<HTMLDivElement | null>(null);
  const hitRef = useRef<HTMLButtonElement | null>(null);
  const listRef = useRef<HTMLOListElement | null>(null);
  const place = useRef<LayoutReader | null>(null);
  const readPlace = useCallback(() => place.current?.again(), []);
  const { currentRef, land, readNow, setCurrent, step } = usePromptJumps(props, promptsRef, setCurrentMark, readPlace);
  usePromptKeys(viewport, step);

  // Read again only as the list changes and as the view scrolls, never for a streamed delta, and only while the rail is
  // drawn.
  useLayoutEffect(() => {
    const nav = zoneRef.current;
    if (!shown || !nav) return undefined;
    const reader = layoutReader(() => {
      const index = readNow();
      return index === currentRef.current ? undefined : () => flushSync(() => setCurrent(index));
    });
    place.current = reader;
    reader.observe(nav);
    return () => {
      reader.disconnect();
      place.current = null;
    };
  }, [shown, readNow, setCurrent, currentRef]);
  // biome-ignore lint/correctness/useExhaustiveDependencies: `prompts` and `liveEnd` are what the read is of
  useLayoutEffect(readPlace, [readPlace, prompts, liveEnd]);

  // The gutter is every row's: once a row drawn gave it, only the view's size and look change it.
  // biome-ignore lint/correctness/useExhaustiveDependencies: another session's rows are measured again
  useLayoutEffect(() => {
    const view = viewport.current;
    if (!view || !shown) return undefined;
    const reader = layoutReader(() => {
      const width = readGutter(view);
      if (width === null) {
        drawn.observe(view, { childList: true, subtree: true, attributeFilter: ['data-blank'] });
        return undefined;
      }
      drawn.disconnect();
      // A gutter the whole rail fits is one width to it: a pane being resized renders nothing here.
      const next = Math.min(Math.round(width), RAIL_GUTTER);
      return next === gutterNow.current ? undefined : () => flushSync(() => setGutter(next));
    });
    // While no row is drawn to measure: the first one drawn is.
    const drawn = new MutationObserver(reader.again);
    reader.observe(view);
    const look = new MutationObserver(reader.again);
    look.observe(view.ownerDocument.documentElement, { attributeFilter: GUTTER_ATTRIBUTES });
    return () => {
      drawn.disconnect();
      reader.disconnect();
      look.disconnect();
    };
  }, [sessionKey, shown, viewport]);

  // The heights the rail and its list are placed by (prompt-nav.css), written only as they change: as container units they
  // had the whole navigator laid out again at every key typed below the transcript.
  useLayoutEffect(() => {
    const nav = zoneRef.current;
    const pane = viewport.current && paneOf(viewport.current);
    if (!shown || !nav || !pane) return undefined;
    const observer = new ResizeObserver((entries) => {
      for (const { target, contentRect } of entries)
        nav.style.setProperty(
          target === nav ? '--prompt-nav-shell-height' : '--prompt-nav-pane-height',
          `${contentRect.height}px`
        );
    });
    observer.observe(pane);
    observer.observe(nav);
    return () => observer.disconnect();
  }, [shown, viewport]);

  const setHover = useCallback((index: number | null, centre = true) => {
    setHoverState(index);
    if (index !== null && centre) setWindowStart(promptWindowStart(index, promptsRef.current.length));
  }, []);

  /** After a jump by pointer, keys stay in the conversation (the list's rows hide as it closes). */
  const keepPaneFocus = useCallback(() => {
    const view = viewport.current;
    const active = document.activeElement;
    const pane = view && paneOf(view);
    if (!view || (active && active !== document.body && pane?.contains(active) && !zoneRef.current?.contains(active)))
      return;
    view.focus({ preventScroll: true });
  }, [viewport]);

  // Wheel over the rail or the list steps one prompt per notch and keeps the transcript still.
  useEffect(() => {
    const zone = zoneRef.current;
    if (!shown || !zone) return undefined;
    const stepper = createWheelStepper();
    const onWheel = (event: WheelEvent) => {
      event.preventDefault();
      const direction = stepper(event, viewport.current?.clientHeight ?? 0);
      if (!direction) return;
      const base = hoverRef.current ?? Math.max(0, currentRef.current);
      // Notches can land faster than renders: each steps from the one before it.
      hoverRef.current = clamp(base + direction, 0, promptsRef.current.length - 1);
      setHover(hoverRef.current);
    };
    const close = () => setHover(null);
    const nodes: (HTMLElement | null)[] = [hitRef.current, listRef.current];
    const targets = nodes.filter((node): node is HTMLElement => node !== null);
    for (const target of targets) target.addEventListener('wheel', onWheel, { passive: false });
    zone.addEventListener('mouseleave', close);
    return () => {
      for (const target of targets) target.removeEventListener('wheel', onWheel);
      zone.removeEventListener('mouseleave', close);
    };
  }, [currentRef, shown, setHover, viewport]);

  if (!shown) return null;

  // The browser re-sends a hover move while the pointer stands still: it must not undo a wheel step.
  const still = (event: MouseEvent) => event.nativeEvent.isTrusted && event.movementX === 0 && event.movementY === 0;
  const pointerIndex = (event: MouseEvent<HTMLElement>): number | null => {
    const rect = event.currentTarget.getBoundingClientRect();
    return promptIndexAt(count, rect.top, rect.height, event.clientY);
  };
  const marks = promptMarkCount(count);
  const reading = Math.max(0, Math.min(current, count - 1));
  const currentMark = current < 0 ? -1 : promptMarkOf(reading, count, marks);
  const hoverMark = hover === null ? -1 : promptMarkOf(hover, count, marks);
  const start = clamp(windowStart, 0, Math.max(0, count - PROMPT_WINDOW));
  const labelOf = (index: number) => prompts[index]?.label || t('Message');
  const shortcut = IS_MAC ? 'Meta+Alt+ArrowUp Meta+Alt+ArrowDown' : 'Alt+ArrowUp Alt+ArrowDown';
  const fit = gutter === null || gutter >= RAIL_GUTTER ? 'wide' : gutter > 0 ? 'narrow' : 'none';
  const open = hover !== null;

  return (
    <div
      className="prompt-nav"
      ref={zoneRef}
      data-open={open ? 'true' : undefined}
      data-gutter={fit}
      style={gutter === null ? undefined : ({ '--prompt-nav-gutter': `${gutter}px` } as CSSProperties)}
    >
      <nav
        className="prompt-nav-rail"
        aria-label={t('My messages')}
        style={{ '--prompt-nav-rail-height': `${promptRailHeight(marks)}px` } as CSSProperties}
      >
        <button
          type="button"
          ref={hitRef}
          className="prompt-nav-hit"
          aria-label={t('Jump to message: {{text}}', { text: labelOf(hover ?? reading) })}
          aria-keyshortcuts={shortcut}
          aria-expanded={open}
          aria-controls={listId}
          onMouseMove={(event) => {
            if (still(event)) return;
            const index = pointerIndex(event);
            if (index !== null) setHover(index);
          }}
          onMouseDown={(event) => event.preventDefault()}
          onClick={(event) => {
            const keyboard = event.detail === 0;
            const index = keyboard ? (hover ?? reading) : pointerIndex(event);
            // A narrow gutter shows a finger no dots: its first tap after a mouse, before prompt-nav.css hears of it, too.
            const unseen = !keyboard && fit === 'narrow' && byFinger(event);
            if (index !== null && !unseen) land(index);
            setHover(null);
            if (!keyboard) keepPaneFocus();
          }}
          onFocus={() => setHover(hoverRef.current ?? reading)}
          onBlur={() => {
            if (!isHovered(zoneRef.current)) setHover(null);
          }}
          onKeyDown={(event) => {
            if (event.altKey || event.ctrlKey || event.metaKey) return;
            const base = hover ?? reading;
            const moves: Record<string, number> = { ArrowUp: base - 1, ArrowDown: base + 1, Home: 0, End: count - 1 };
            const to = moves[event.key];
            if (to !== undefined) {
              event.preventDefault();
              setHover(clamp(to, 0, count - 1));
            } else if (event.key === 'Escape' && hover !== null) {
              event.preventDefault();
              setHover(null);
            }
          }}
        >
          {Array.from({ length: marks }, (_, mark) => (
            <span
              // biome-ignore lint/suspicious/noArrayIndexKey: a mark is its place on the rail
              key={mark}
              className="prompt-nav-mark"
              data-active={mark === currentMark ? 'true' : undefined}
              data-hover={mark === hoverMark ? 'true' : undefined}
              style={{ top: promptMarkTop(mark) }}
              aria-hidden="true"
            />
          ))}
        </button>
      </nav>
      <ol className="prompt-nav-list" id={listId} ref={listRef} aria-label={t('My messages')}>
        {prompts.slice(start, start + PROMPT_WINDOW).map((prompt, offset) => {
          const index = start + offset;
          return (
            <li key={prompt.key}>
              <button
                type="button"
                className="prompt-nav-row"
                tabIndex={-1}
                data-index={index}
                data-hover={index === hover ? 'true' : undefined}
                aria-current={index === current ? 'true' : undefined}
                onMouseDown={(event) => event.preventDefault()}
                onMouseMove={(event) => {
                  if (!still(event)) setHover(index, false);
                }}
                onClick={() => {
                  land(index);
                  setHover(null);
                  keepPaneFocus();
                }}
              >
                <span className="prompt-nav-num">{index + 1}</span>
                <span className="prompt-nav-label">{labelOf(index)}</span>
              </button>
            </li>
          );
        })}
      </ol>
    </div>
  );
}
