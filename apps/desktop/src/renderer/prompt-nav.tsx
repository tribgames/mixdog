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
} from 'react';
import { historyPositionOf } from '../../../../packages/protocol-client/src/rows.ts';
import './desktop/prompt-nav.css';
import { t } from './i18n';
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
  type StoredPrompt,
} from './prompt-nav-model';
import {
  openReaderPlace,
  owedReaderPlace,
  pendingReaderPlace,
  readerPlace,
  readerRows,
  useReaderPane,
} from './transcript-list-reader-place';
import type { TranscriptRowModel } from './transcript-rows';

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
/** The rail's right edge in a gutter wide enough to hold it (left 10px + 26px). */
const RAIL_GUTTER = 36;
/** Rows that start the reading column (12-transcript.css); a blank row takes no room and no inset. */
const COLUMN_ROWS = ['AssistantPart', 'UserMessage']
  .map((tag) => `${ROW}[data-tag="${tag}"]:not([data-blank="true"])`)
  .join(', ');

/** Alt+Up / Alt+Down (Cmd+Option on macOS): the previous or next prompt. */
export function promptStepOf(event: KeyboardEvent, isMac = IS_MAC): -1 | 0 | 1 {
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

/** The session's stored prompts, oldest first, read again when `refresh` changes; null when the host lists none. */
function useStoredPrompts(sessionId: string, refresh: string): readonly StoredPrompt[] | null {
  const [stored, setStored] = useState<{ sessionId: string; prompts: StoredPrompt[] } | null>(null);
  // biome-ignore lint/correctness/useExhaustiveDependencies: `refresh` names when the stored prompts changed
  useEffect(() => {
    const list = window.mixdogDesktop?.listRewindTargets;
    if (!sessionId || !list) return undefined;
    let live = true;
    const read = async () => {
      const prompts: StoredPrompt[] = [];
      let cursor: string | undefined;
      do {
        const page = await list(sessionId, cursor ? { cursor, limit: STORED_PAGE } : { limit: STORED_PAGE });
        prompts.push(...page.data);
        cursor = page.nextCursor;
      } while (cursor && live);
      if (live) setStored({ sessionId, prompts: prompts.reverse() });
    };
    // A host that cannot list them leaves the rows held to stand alone.
    read().catch(() => undefined);
    return () => {
      live = false;
    };
  }, [sessionId, refresh]);
  return stored && stored.sessionId === sessionId ? stored.prompts : null;
}

/** The user's own prompts as a rail of marks in the transcript's left gutter, with a list beside it on hover: a
 *  prompt picked there, or stepped to with Alt+Up/Down anywhere in the conversation, is opened at the top of the view
 *  and tinted a moment. The whole conversation's prompts are listed: one the rows held do not reach is read in. */
export function PromptNav({
  rows,
  viewport,
  sessionKey,
  sessionId,
  liveEnd,
  pauseFollow,
  toEnd,
}: {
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
}) {
  const held = useMemo(() => navPrompts(rows), [rows]);
  // Read again when the newest stored prompt at the live end changes (a prompt sent, an undo).
  const refreshRef = useRef('');
  if (liveEnd) refreshRef.current = held.filter((prompt) => prompt.position !== undefined).at(-1)?.position ?? '';
  const stored = useStoredPrompts(sessionId, refreshRef.current);
  const prompts = useMemo(() => mergeStoredPrompts(held, stored), [held, stored]);
  const count = prompts.length;
  const shown = count >= PROMPT_NAV_MIN;
  const readerPane = useReaderPane();
  const listId = useId();
  const [current, setCurrent] = useState(-1);
  const [hover, setHoverState] = useState<number | null>(null);
  const [windowStart, setWindowStart] = useState(0);
  const [gutter, setGutter] = useState<number | null>(null);
  const rowsRef = useRef(rows);
  rowsRef.current = rows;
  const promptsRef = useRef(prompts);
  promptsRef.current = prompts;
  const hoverRef = useRef(hover);
  hoverRef.current = hover;
  const currentRef = useRef(current);
  currentRef.current = current;
  // The prompt last jumped to and the top it was put at: the current one while the view stays where the jump left it
  // and no prompt has been added since (a send may move nothing when the jump sat at the view's end).
  const anchor = useRef<{ id: string; position: string | undefined; top: number; newest: string } | null>(null);
  const liveEndRef = useRef(liveEnd);
  liveEndRef.current = liveEnd;
  const stopLanding = useRef<(() => void) | null>(null);
  const zoneRef = useRef<HTMLDivElement | null>(null);
  const hitRef = useRef<HTMLButtonElement | null>(null);
  const listRef = useRef<HTMLOListElement | null>(null);

  const readNow = useCallback(
    (list: readonly NavPrompt[]): number => {
      const view = viewport.current;
      if (!view || list.length === 0) return -1;
      const jumped = anchor.current;
      if (jumped) {
        const kept = list.findIndex((prompt) => identity(prompt) === jumped.id);
        const newest = list[list.length - 1];
        if (kept >= 0 && newest && identity(newest) === jumped.newest) return kept;
        anchor.current = null;
      }
      const found = promptAtRow(list, readingRow(view), liveEndRef.current);
      return found >= 0 ? found : Math.min(currentRef.current, list.length - 1);
    },
    [viewport]
  );
  useLayoutEffect(() => setCurrent(readNow(prompts)), [readNow, prompts]);

  // biome-ignore lint/correctness/useExhaustiveDependencies: measured again as rows come and go
  useLayoutEffect(() => {
    const view = viewport.current;
    if (!view || !shown) return undefined;
    const measure = () => {
      const width = readGutter(view);
      if (width !== null) setGutter(Math.round(width));
    };
    measure();
    const observer = new ResizeObserver(measure);
    observer.observe(view);
    // A skin or theme changes the gutter without a resize.
    const look = new MutationObserver(measure);
    look.observe(view.ownerDocument.documentElement, { attributes: true });
    return () => {
      observer.disconnect();
      look.disconnect();
    };
  }, [viewport, shown, rows]);

  const setHover = useCallback((index: number | null, centre = true) => {
    setHoverState(index);
    if (index !== null && centre) setWindowStart(promptWindowStart(index, promptsRef.current.length));
  }, []);

  /** The prompt's transcript row as drawn; null while the list has not drawn it. */
  const drawnRowOf = useCallback((view: HTMLElement, prompt: NavPrompt): HTMLElement | null => {
    const row = rowsRef.current.findIndex(
      (entry) =>
        entry._tag === 'UserMessage' &&
        (String(entry.key) === prompt.key ||
          (prompt.position !== undefined && historyPositionOf(entry.item) === prompt.position))
    );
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
      const prompt = promptsRef.current[index];
      if (!prompt) return;
      const view = viewport.current;
      const element = view ? drawnRowOf(view, prompt) : null;
      const top = landingTop(view, index, element);
      const newest = promptsRef.current[promptsRef.current.length - 1] ?? prompt;
      anchor.current = { id: identity(prompt), position: prompt.position, top, newest: identity(newest) };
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
    [drawnRowOf, pauseFollow, readerPane, sessionKey, tintOnLanding, toEnd, viewport]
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
      const prompt = promptsRef.current.find((entry) => identity(entry) === jumped.id);
      const element = prompt ? drawnRowOf(view, prompt) : null;
      const space = view.querySelector(SPACE);
      if (!element || !space) return false;
      const off = element.getBoundingClientRect().top - space.getBoundingClientRect().top - view.scrollTop - jumped.top;
      if (Math.abs(off) <= LANDED_SLACK) return true;
      const end = view.scrollHeight - view.clientHeight;
      return off > 0 ? view.scrollTop >= end - LANDED_SLACK : view.scrollTop <= LANDED_SLACK;
    },
    [drawnRowOf, readerPane, sessionKey]
  );

  /** After a jump by pointer, keys stay in the conversation (the list's rows hide as it closes). */
  const keepPaneFocus = useCallback(() => {
    const view = viewport.current;
    const active = document.activeElement;
    const pane = view && paneOf(view);
    if (!view || (active && active !== document.body && pane?.contains(active) && !zoneRef.current?.contains(active)))
      return;
    view.focus({ preventScroll: true });
  }, [viewport]);

  // Alt+Up/Down anywhere in the conversation, the composer included; taken before the transcript reads it as paging.
  useEffect(() => {
    const view = viewport.current;
    const pane = view && paneOf(view);
    if (!view || !pane) return undefined;
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.defaultPrevented || event.isComposing) return;
      const direction = promptStepOf(event);
      const list = promptsRef.current;
      if (!direction || list.length < PROMPT_NAV_MIN) return;
      event.preventDefault();
      event.stopPropagation();
      land(clamp(readNow(list) + direction, 0, list.length - 1));
    };
    const onScroll = () => {
      if (anchor.current && !jumpStands(view)) {
        anchor.current = null;
        stopLanding.current?.();
      }
      setCurrent(readNow(promptsRef.current));
    };
    pane.addEventListener('keydown', onKeyDown, true);
    view.addEventListener('scroll', onScroll, { passive: true });
    return () => {
      pane.removeEventListener('keydown', onKeyDown, true);
      view.removeEventListener('scroll', onScroll);
    };
  }, [viewport, readNow, land, jumpStands]);

  useEffect(() => () => stopLanding.current?.(), []);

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
  }, [shown, setHover, viewport]);

  if (!shown) return null;

  // The browser re-sends a hover move while the pointer stands still: it must not undo a wheel step.
  const still = (event: MouseEvent) => event.nativeEvent.isTrusted && event.movementX === 0 && event.movementY === 0;
  const pointerIndex = (event: MouseEvent<HTMLElement>): number | null => {
    const rect = event.currentTarget.getBoundingClientRect();
    return promptIndexAt(count, rect.top, rect.height, event.clientY);
  };
  const height = promptRailHeight(count);
  const marks = promptMarkCount(count, height);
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
      <nav className="prompt-nav-rail" aria-label={t('My messages')} style={{ height }}>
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
            if (index !== null) land(index);
            setHover(null);
            if (!keyboard) keepPaneFocus();
          }}
          onFocus={() => setHover(hoverRef.current ?? reading)}
          onBlur={() => {
            if (!zoneRef.current?.matches(':hover')) setHover(null);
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
              style={{ top: `${promptMarkTop(mark, marks, height)}px` }}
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
