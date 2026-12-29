import { useLayoutEffect, useRef, type RefObject } from 'react';
import { isPhoneSurfaceMarked } from './mobile-surface';
import { useSurfaceActive } from './surface-activity';
import { petIslandReserveFor, subscribePetIslandReserve } from './composer-island-state';
import { noteFrameLaidOut } from './layout-reader';

/** Most recent last: drops the oldest entries past `max`. */
export function evictOldest<K>(map: Map<K, unknown>, max: number): void {
  for (const oldest of map.keys()) {
    if (map.size <= max) break;
    map.delete(oldest);
  }
}

/** Below this the worktree name reads as noise: the narrow island keeps its glyph alone. */
const WORKTREE_NAME_MIN_PX = 72;

/** On a phone the pill's labels give way one step at a time, least needed first (words
 *  before figures; counts and state marks never go), and come back in the
 *  reverse order. A fit is how many steps are taken; the island lists them in
 *  data-fit, which the stylesheet reads. The last step also lets a pill still
 *  wider than its room take another line, so no form runs past the pane. An
 *  island the user arranged folds as composer-zone-fit.ts folds every zone. */
const FIT_STEPS = [
  'git-word',
  'files-word',
  'files-lines',
  'shell-word',
  'agents-word',
  'resume-time',
  'goal-time',
  'branch-cap',
  'branch-glyph',
  'resume-glyph',
  'tight',
] as const;
const LAST_FIT = FIT_STEPS.length;
/** The first fits that take the worktree name's cap and its glyph step. */
const BRANCH_CAPPED = FIT_STEPS.indexOf('branch-cap') + 1;
const BRANCH_GLYPH = FIT_STEPS.indexOf('branch-glyph') + 1;
const fitTokens = (fit: number) => FIT_STEPS.slice(0, fit).join(' ');

/** How many of those a zone of the composer has taken at each of its own steps (FoldStep, composer-layout.ts): the words go
 *  at once, what a figure is for only after them. */
const FOLD_FITS = [0, 0, 0, FIT_STEPS.indexOf('agents-word') + 1, FIT_STEPS.indexOf('resume-time') + 1, BRANCH_CAPPED];
export const FOLD_FORMS = FOLD_FITS.length;
/** A phone has less room before anything hides: its last step leaves glyphs alone too. */
const PHONE_LAST_FIT = FIT_STEPS.indexOf('resume-glyph') + 1;
const foldFit = (step: number) =>
  step === FOLD_FORMS - 1 && isPhoneSurfaceMarked() ? PHONE_LAST_FIT : FOLD_FITS[step];
export const sameFoldFit = (step: number, other: number) => foldFit(step) === foldFit(other);

function setAttribute(element: Element, name: string, value: string): void {
  if (element.getAttribute(name) !== value) element.setAttribute(name, value);
}

/** Folds a zone, or the island, to `step`: the stylesheets read both attributes. */
export function foldTo(zone: Element, step: number): void {
  if (step > 0) setAttribute(zone, 'data-composer-fold', String(step));
  else zone.removeAttribute('data-composer-fold');
  setAttribute(zone, 'data-fit', fitTokens(foldFit(step)));
}

/** Folds it to be read there, at its natural width; `data-measuring` goes once it has been. */
export function layOutFold(zone: Element, step: number): void {
  foldTo(zone, step);
  setAttribute(zone, 'data-measuring', fitTokens(foldFit(step)));
}

/** A form's pill at its natural width, and how far its capped worktree name
 *  may still squeeze before only the glyph reads. */
type FormWidth = { width: number; squeeze: number };
/** Each form's width by what decides them (labelFitKey), read as a fit needs
 *  it: a pill drawn again with the same content — a revisited session's island
 *  remounting, a segment re-rendering unchanged — reuses them. */
const formWidths = new Map<string, FormWidth[]>();
const FORM_WIDTHS_MAX = 200;

/** A wrapped pill's line starts (markLineStarts); they move nothing. */
const LINE_START_MARKS = / data-line-start=""/g;

/** The root's attributes (theme, text size, phone): what lays out equal markup to equal widths. */
export function rootFitKey(): string {
  const root = document.documentElement;
  return `${root.className}|${root.getAttribute('style') ?? ''}|${JSON.stringify(root.dataset)}`;
}

/** The pill's markup plus the root's attributes: equal keys lay out to equal widths. */
function labelFitKey(pill: Element): string {
  const markup = pill.innerHTML.replace(LINE_START_MARKS, '');
  return `${rootFitKey()}|${markup}`;
}

/** Marks the segments that open a wrapped pill's later lines, as laid out
 *  (offsets: a running glide reads nothing), so no separator is drawn at a
 *  line's start (15-composer.css). The separator paints outside layout, so
 *  the mark never moves a line break. */
function markLineStarts(pill: Element): void {
  let lineBottom = Number.NEGATIVE_INFINITY;
  let first = true;
  for (const child of pill.children) {
    if (!(child instanceof HTMLElement) || child.getClientRects().length === 0) continue;
    const starts = !first && child.offsetTop >= lineBottom - 0.5;
    if (child.hasAttribute('data-line-start') !== starts) child.toggleAttribute('data-line-start', starts);
    const bottom = child.offsetTop + child.offsetHeight;
    lineBottom = starts ? bottom : Math.max(lineBottom, bottom);
    first = false;
  }
}

/** The last fit per room (the card's width, which every session of a window
 *  shares): a new island starts from it instead of the full labels. */
const fitByRoom = new Map<number, number>();
const FIT_BY_ROOM_MAX = 40;
let lastFit = 0;
/** A form that gave way comes back only with this much room to spare past its
 *  width: a count that grows or shrinks a digit near the limit never flips the
 *  island between two forms. */
export const FIT_EXPAND_MARGIN_PX = 24;
/** The pill's width at rest, which an opened panel takes (15-composer.css). */
export const REST_WIDTH = '--island-rest-width';
/** The pill's height at rest (two lines when wrapped): an opened panel keeps
 *  its floor and its slot's height (15-composer.css). */
export const REST_HEIGHT = '--island-rest-pill-height';

/** Over an island with nothing in it a panel opens right above the composer; undone by what it returns. */
export function restOnNothing(stage: HTMLElement): () => void {
  const taken = [REST_WIDTH, REST_HEIGHT].map((name) => [name, stage.style.getPropertyValue(name)]);
  stage.style.removeProperty(REST_WIDTH);
  stage.style.setProperty(REST_HEIGHT, 'calc(-1 * var(--island-stage-gap))');
  stage.toggleAttribute('data-bare', true);
  return () => {
    stage.toggleAttribute('data-bare', false);
    for (const [name, value] of taken) stage.style.setProperty(name, value);
  };
}

function applyFit(island: HTMLElement, fit: number): void {
  setAttribute(island, 'data-fit', fitTokens(fit));
}

/** The room of each mounted island of the phone's own look, as last laid out. */
const toldRooms = new Map<Element, number>();
let lastRoom = 0;
let watchesWindow = false;

function tellRoom(stage: Element, room: number): void {
  if (!watchesWindow) {
    watchesWindow = true;
    window.addEventListener('resize', () => {
      lastRoom = 0;
    });
  }
  toldRooms.set(stage, room);
  lastRoom = room;
}

/** The room an island mounting now has, or 0 where only a layout can tell it. */
const roomAhead = () => (new Set(toldRooms.values()).size > 1 ? 0 : lastRoom);

function rememberFit(fit: number, room: number): void {
  lastFit = fit;
  fitByRoom.delete(room);
  fitByRoom.set(room, fit);
  evictOldest(fitByRoom, FIT_BY_ROOM_MAX);
}

/** The fit of the phone's own look; off (`fixed` false) where the island folds as a zone of the composer. */
export function useIslandFit(
  islandRef: RefObject<HTMLDivElement | null>,
  pillRef: RefObject<HTMLDivElement | null>,
  fixed: boolean
) {
  useLayoutEffect(() => {
    if (!fixed) return undefined;
    const island = islandRef.current;
    const pill = pillRef.current;
    const stage = island?.parentElement;
    if (!island || !pill || !stage) return undefined;
    let room = roomAhead();
    let fit = fitByRoom.get(room) ?? lastFit;
    let widths: FormWidth[] = [];
    let widthsKey = '';
    let singleLineHeight = 0;
    let wrappedHeight = 0;
    const writeRestSize = (width: number, height: number, wrapped: boolean) => {
      if (width > 0) stage.style.setProperty(REST_WIDTH, `${width}px`);
      if (height > 0) {
        stage.style.setProperty(REST_HEIGHT, `${height}px`);
        if (wrapped) wrappedHeight = height;
        else singleLineHeight = height;
      }
    };
    // A form is read under data-measuring, which lays out the steps it names
    // at the pill's natural width over the fit shown (the stylesheet), so the
    // shown fit is never taken off to read.
    const readForm = (form: number): FormWidth => {
      island.setAttribute('data-measuring', fitTokens(form));
      const width = pill.getBoundingClientRect().width;
      const name =
        form >= BRANCH_CAPPED && form < BRANCH_GLYPH
          ? pill.querySelector('.composer-island-seg-branch .composer-island-seg-text')
          : null;
      const squeeze = name ? Math.max(0, name.getBoundingClientRect().width - WORKTREE_NAME_MIN_PX) : 0;
      return { width, squeeze };
    };
    const readWidths = (key: string, fresh: boolean) => {
      widthsKey = key;
      widths = (fresh ? undefined : formWidths.get(key)) ?? [];
      formWidths.delete(key);
      formWidths.set(key, widths);
      evictOldest(formWidths, FORM_WIDTHS_MAX);
    };
    // The width a form takes in this room. The capped worktree name squeezes
    // only against the room's own edge: no style holds the bot's reserve.
    const needIn = (known: FormWidth, reserve: number) => known.width - (reserve > 0 ? 0 : known.squeeze);
    /** Set where a form would have to be read that must not be. */
    let unread = false;
    let mayRead = true;
    const needOf = (form: number, reserve: number) => {
      if (!widths[form] && !mayRead) {
        unread = true;
        return 0;
      }
      const known = widths[form] ?? readForm(form);
      widths[form] = known;
      return needIn(known, reserve);
    };
    // The fullest form that fits, read from the form shown outward. A wider
    // form than the one shown needs the expand margin. While a late segment
    // is undecided (IslandSegmentPending) the words wait for it, which could
    // fold them again; the branch's name, its value, comes back at once.
    const decide = () => {
      const reserve = petIslandReserveFor(island);
      const budget = room - 2 * reserve;
      const shown = needOf(fit, reserve);
      let next = fit;
      if (shown > budget) {
        while (next < LAST_FIT && needOf(next, reserve) > budget) next += 1;
      } else {
        const fullest = pill.querySelector('[data-island-pending]') ? BRANCH_CAPPED : 0;
        while (next > fullest) {
          const wider = needOf(next - 1, reserve);
          if (wider + (wider > shown ? FIT_EXPAND_MARGIN_PX : 0) > budget) break;
          next -= 1;
        }
      }
      // Read before data-measuring goes: the last form is first read here.
      const fits = needOf(next, reserve) <= budget;
      island.removeAttribute('data-measuring');
      return { next, fits };
    };
    // Every width and the room known, it is fitted unread, and the frame's own layout confirms it (the observer below).
    // Any other pill may take one more line, which makes the dock's height: it is fitted with the commit.
    const fitUnread = (): boolean => {
      if (room <= 0 || island.getAttribute('data-mode') !== 'pill') return false;
      readWidths(labelFitKey(pill), false);
      mayRead = false;
      const { next } = decide();
      mayRead = true;
      if (!unread) fit = next;
      return !unread;
    };
    const overflows = () => pill.scrollWidth > pill.clientWidth;
    const fitPill = () => {
      // The widths are trusted only for what decides them, compared on every
      // path: a room change, the bot's reserve or the pill resizing may come
      // with other type (a smaller text size) and no change of markup.
      const key = labelFitKey(pill);
      if (key !== widthsKey) readWidths(key, false);
      let decided = decide();
      applyFit(island, decided.next);
      // The remembered widths came from other glyph metrics (a web font that
      // landed since, a fallback face): a form that should fit overflows as
      // laid out, so the forms are read again instead of trusted.
      if (decided.fits && overflows()) {
        readWidths(key, true);
        decided = decide();
        applyFit(island, decided.next);
      }
      fit = decided.next;
      rememberFit(fit, room);
      markLineStarts(pill);
      const box = pill.getBoundingClientRect();
      writeRestSize(box.width, box.height, fit === LAST_FIT && !decided.fits);
    };
    const refit = () => {
      // Only the resting pill is fitted: an open tab hides or fills it.
      if (room <= 0 || island.getAttribute('data-mode') !== 'pill') return;
      fitPill();
    };
    // Recompute resting pill width/height when the pane resizes while a panel
    // is open so `--island-rest-pill-height` never stays stale at a prior wrap.
    // Over an empty island there is no pill to measure (restOnNothing).
    const recomputeRestForPanel = () => {
      if (room <= 0 || island.getAttribute('data-mode') !== 'panel' || stage.hasAttribute('data-bare')) return;
      if (pill.hidden) {
        island.style.setProperty('--island-measure-room', `${room}px`);
        island.setAttribute('data-measuring-rest', '');
        try {
          fitPill();
        } finally {
          island.removeAttribute('data-measuring-rest');
          island.style.removeProperty('--island-measure-room');
        }
        return;
      }
      if (!widths.length) return;
      const reserve = petIslandReserveFor(island);
      const budget = room - 2 * reserve;
      const fitted = widths.find((known) => known && needIn(known, reserve) <= budget);
      if (fitted) {
        stage.style.setProperty(REST_WIDTH, `${Math.min(fitted.width, Math.max(0, budget))}px`);
        if (singleLineHeight > 0) stage.style.setProperty(REST_HEIGHT, `${singleLineHeight}px`);
        else stage.style.removeProperty(REST_HEIGHT);
      } else if (wrappedHeight > 0) {
        stage.style.setProperty(REST_HEIGHT, `${wrappedHeight}px`);
      }
    };
    if (fitUnread()) applyFit(island, fit);
    else {
      room = stage.clientWidth;
      if (room > 0) tellRoom(stage, room);
      fit = fitByRoom.get(room) ?? lastFit;
      applyFit(island, fit);
      refit();
    }
    // Delivered after the frame's layout: the room's read costs no layout.
    // The pill is watched too: type that lands later (fonts) resizes it with
    // no change of room or content, and its resting width is what an opened
    // panel takes. A stage with no box (its surface hidden) decides nothing.
    const resize = new ResizeObserver(() => {
      const next = stage.clientWidth;
      if (next <= 0) return;
      const roomChanged = next !== room;
      room = next;
      tellRoom(stage, room);
      const mode = island.getAttribute('data-mode');
      if (mode === 'pill') {
        refit();
      } else if (roomChanged && mode === 'panel') {
        recomputeRestForPanel();
      }
    });
    resize.observe(stage);
    resize.observe(pill);
    const fonts = document.fonts;
    const reread = () => {
      formWidths.clear();
      widthsKey = '';
      refit();
    };
    fonts?.addEventListener?.('loadingdone', reread);
    const stopReserve = subscribePetIslandReserve(refit);
    const mutation = new MutationObserver(refit);
    mutation.observe(pill, {
      subtree: true,
      childList: true,
      characterData: true,
      attributeFilter: ['hidden'],
    });
    return () => {
      resize.disconnect();
      mutation.disconnect();
      toldRooms.delete(stage);
      stopReserve();
      fonts?.removeEventListener?.('loadingdone', reread);
    };
  }, [islandRef, pillRef, fixed]);
}

/** Identifier retained for callers/tests inspecting island animations (none run). */
export const ISLAND_GLIDE_ID = 'island-glide';

/** Reads layout immediately (the island runs no glide animations). */
export function withoutGlides<T>(_island: Element, read: () => T): T {
  return read();
}

/** How long an emptied island keeps its slot before closing:
 *  content returning within it (one segment handing over to the next) moves
 *  nothing. */
export const ISLAND_COLLAPSE_GRACE_MS = 500;
/** What the island carries; the stylesheet's empty-island rule tests the same. */
const ISLAND_CONTENT =
  '.composer-island-seg, .session-goal-island, .composer-island-approval, .composer-island-flash, .composer-island-quota, .composer-island-panel, .turn-review-bar';
/** Any element may stand in an arranged pill (one with nothing to tell draws nothing, or an empty form)... */
export const ZONE_ELEMENT = '.composer-item > :not(:empty):not([hidden]):not([data-island-pending])';
const ZONE_CONTENT = `.composer-island-approval, .composer-island-flash, ${ZONE_ELEMENT}`;
/** ...and one that stands in another zone opens its tab here. */
const carries = (island: Element): boolean =>
  island.hasAttribute('data-zone')
    ? island.getAttribute('data-mode') === 'panel' || island.querySelector(ZONE_CONTENT) !== null
    : island.querySelector(ISLAND_CONTENT) !== null;
/** A segment still reading its state (IslandSegmentPending, a Goal whose
 *  module is loading): the only thing a reserved slot can wait for. */
const ISLAND_UNDECIDED = '[data-island-pending], [data-entry-pending]';

type SlotPresence = 'open' | 'grace' | 'closing' | 'closed';
/** The slot's height motion: one continuous change of the dock's height, which the transcript's tail rides. */
export const SLOT_MOTION: KeyframeAnimationOptions = { duration: 200, easing: 'cubic-bezier(0.2, 0, 0, 1)' };

const RESTING_SLOT_HEIGHTS_KEY = 'mixdog:composer-island-resting-heights';
const RESTING_SLOT_HEIGHTS_MAX = 200;
let restingSlotHeights: Map<string, number> | null = null;

function slotHeights(): Map<string, number> {
  if (restingSlotHeights) return restingSlotHeights;
  restingSlotHeights = new Map();
  try {
    const stored: unknown = JSON.parse(window.localStorage.getItem(RESTING_SLOT_HEIGHTS_KEY) || '[]');
    if (Array.isArray(stored)) {
      for (const entry of stored) {
        if (Array.isArray(entry) && typeof entry[0] === 'string' && Number.isFinite(entry[1])) {
          restingSlotHeights.set(entry[0], entry[1]);
        }
      }
    }
  } catch {
    /* an unreadable cache only costs one late opening per session */
  }
  return restingSlotHeights;
}

/** A session's remembered resting slot height; undefined for a session never
 *  shown (unlike a remembered 0: its island emptied). */
export function rememberedSlotHeight(sessionId: string): number | undefined {
  return sessionId ? slotHeights().get(sessionId) : undefined;
}

function rememberSlotHeight(sessionId: string, height: number): void {
  if (!sessionId) return;
  const heights = slotHeights();
  if (heights.get(sessionId) === height) return;
  // Most recent last, so the oldest entry is the first to go.
  heights.delete(sessionId);
  heights.set(sessionId, height);
  evictOldest(heights, RESTING_SLOT_HEIGHTS_MAX);
  try {
    window.localStorage.setItem(RESTING_SLOT_HEIGHTS_KEY, JSON.stringify([...heights]));
  } catch {
    /* quota or a disabled store: the in-memory cache still serves this run */
  }
}
/** The slot's eased height; the stylesheet rounds it to whole pixels. */
export const SLOT_HEIGHT = '--island-slot-height';
/** The height the slot would be given for what stands in it, `least` at the least. */
const ownSlotHeight = (least: number) => `calc-size(auto, max(round(size, 1px), round(${least}px, 1px)))`;
/** What the fit of a zone writes on the island and in it. */
const FOLD_MARKS = new Set([
  'data-composer-fold',
  'data-fit',
  'data-measuring',
  'data-folded',
  'data-idle',
  'data-empty',
  'data-bare',
  'data-crowded',
]);
/** Pane height above an open panel's floor; the stylesheet caps the panel to it. */
const PANEL_ROOM = '--island-panel-room';
/** The pane's height above the dock's floor: a docked approval may take all of
 *  it (it outranks the transcript), so its buttons are never cut off. */
const APPROVAL_ROOM = '--island-approval-room';
/** Below this room (a phone with its keyboard up) the card drops its face. */
const APPROVAL_TIGHT_ROOM = 420;
/** The gap a docked card keeps clear of the pane's top edge (the tab bar),
 *  so its top border and corners never sit flush against it. */
const APPROVAL_TOP_GAP = 10;
const APPROVAL_FIT_STEPS = ['row', 'compact', 'scroll'];
/** The body's readable floor: this many lines, or all of it. */
const APPROVAL_BODY_LINES = 3;

/** Fits a docked approval into the island's room: its body's floor is
 *  measured, then space is reclaimed step by step until nothing spills. */
function fitDockedApproval(slot: HTMLElement, island: HTMLElement): void {
  slot.removeAttribute('data-approval-fit');
  const prompt = island.querySelector<HTMLElement>('.composer-island-approval > .approval-prompt');
  if (!prompt) return;
  const body = prompt.querySelector<HTMLElement>(':scope > .approval-body > .approval-scroll');
  if (body?.offsetParent) {
    const style = getComputedStyle(body);
    const px = (value: string) => Number.parseFloat(value) || 0;
    const padding = px(style.paddingTop) + px(style.paddingBottom);
    const lead = body.firstElementChild;
    const words = lead instanceof HTMLElement && lead.matches('.approval-words') ? lead : null;
    // Words that open the body keep what says that they are cut in view under them.
    const more = words?.nextElementSibling;
    const cut =
      words && more instanceof HTMLElement && more.matches('.approval-more')
        ? more.offsetTop + more.offsetHeight - words.offsetTop - words.offsetHeight
        : 0;
    const readable = Math.min(body.scrollHeight, padding + APPROVAL_BODY_LINES * px(style.lineHeight) + cut);
    // The compact step's floor: the body's first row (the recipient, the site, the amount), whole. An address is never
    // under the fold, however many lines it takes.
    const first = words
      ? null
      : (body.querySelector<HTMLElement>('.approval-target, .approval-where, .approval-fields dd') ?? lead);
    const one = first instanceof HTMLElement ? padding + first.offsetHeight : readable;
    const floor = first?.matches('.approval-where') ? Math.max(readable, one) : readable;
    slot.style.setProperty('--approval-body-min', `${Math.ceil(floor)}px`);
    slot.style.setProperty('--approval-body-compact', `${Math.ceil(Math.min(one, floor))}px`);
  }
  // Its parts inside the card, the card inside the island.
  const fits = () => {
    const end = Math.max(0, ...[...prompt.children].map((child) => child.getBoundingClientRect().bottom));
    return end <= prompt.getBoundingClientRect().bottom + 1 && island.scrollHeight <= island.clientHeight + 1;
  };
  const taken: string[] = [];
  for (const step of APPROVAL_FIT_STEPS) {
    if (fits()) return;
    taken.push(step);
    slot.setAttribute('data-approval-fit', taken.join(' '));
  }
}

/** A panel paints upward from the pill's resting floor, so its real room is
 *  the pane's top down to that floor (the dock's height varies). */
function measurePanelRoom(slot: HTMLElement, stage: HTMLElement, pane: Element) {
  const style = window.getComputedStyle(stage);
  const px = (name: string) => Number.parseFloat(style.getPropertyValue(name)) || 0;
  const pillHeight = stage.hasAttribute('data-bare')
    ? -px('--island-stage-gap')
    : px(REST_HEIGHT) || px('--island-pill-height');
  const room = stage.getBoundingClientRect().top - pane.getBoundingClientRect().top + pillHeight;
  slot.style.setProperty(PANEL_ROOM, `${Math.max(0, Math.floor(room))}px`);
}

/** A docked approval sits on the dock's floor (the stage's bottom less its
 *  gap, which never moves as the card grows) and may reach the pane's top. */
function measureApprovalRoom(slot: HTMLElement, island: HTMLElement, stage: HTMLElement, pane: Element) {
  const gap = Number.parseFloat(getComputedStyle(stage).paddingBottom) || 0;
  const room = Math.floor(
    stage.getBoundingClientRect().bottom - gap - pane.getBoundingClientRect().top - APPROVAL_TOP_GAP
  );
  slot.style.setProperty(APPROVAL_ROOM, `${Math.max(0, room)}px`);
  slot.toggleAttribute('data-approval-tight', room < APPROVAL_TIGHT_ROOM);
  // Fitted at the island's own height, not the slot's current (eased or
  // last-fitted) one.
  slot.setAttribute('data-measuring', '');
  fitDockedApproval(slot, island);
  slot.removeAttribute('data-measuring');
}

/** Calls `sync` on height changes of the island or the pane without a DOM change (wrapping, the pane's height bound),
 *  and `dockMoved` when only the dock around an unchanged island did; returns the teardown. */
function observeIslandSizes(
  slot: HTMLElement,
  island: HTMLElement,
  pane: Element | null,
  sync: (paneMoved: boolean) => void,
  dockMoved: (regionHeight: number, slotHeight: number) => void
) {
  // Only a HEIGHT change can move the slot's target: a width-only change
  // (every step of a window drag) must not toggle data-measuring and force
  // two style passes for a target that cannot have changed. Neither can the
  // dock's own height, which a tray's or the slot's easing moves every frame.
  const observedHeights = new WeakMap<Element, number>();
  const region = slot.closest('.composer-region');
  const resizeObserver = new ResizeObserver((entries) => {
    noteFrameLaidOut();
    const changed = new Set<Element>();
    for (const { target, borderBoxSize, contentRect } of entries) {
      const height = borderBoxSize?.[0]?.blockSize ?? contentRect.height;
      if (observedHeights.get(target) === height) continue;
      observedHeights.set(target, height);
      changed.add(target);
    }
    const dockChanged = changed.delete(slot) || (region !== null && changed.has(region));
    if (region) changed.delete(region);
    if (changed.size > 0) sync(pane !== null && changed.has(pane));
    else if (dockChanged && region) dockMoved(observedHeights.get(region) ?? 0, observedHeights.get(slot) ?? 0);
  });
  resizeObserver.observe(slot);
  resizeObserver.observe(island);
  // The dock (textarea, queue, /btw) and the pane move the panel's floor.
  if (pane) resizeObserver.observe(pane);
  if (region) resizeObserver.observe(region);
  for (const child of island.children) resizeObserver.observe(child);
  const children = new MutationObserver(() => {
    for (const child of island.children) resizeObserver.observe(child);
  });
  children.observe(island, { childList: true });
  return () => {
    children.disconnect();
    resizeObserver.disconnect();
  };
}

export function useIslandSlotPresence(
  slotRef: RefObject<HTMLDivElement | null>,
  islandRef: RefObject<HTMLDivElement | null>,
  sessionIdRef: RefObject<string>,
  carriedHeightRef: RefObject<number>,
  routeSessionId?: string,
  closeSnapKey?: string,
  onCloseSnap?: () => void,
  carriesCard = false
) {
  // A surface kept off screen has its style and layout skipped: measured, it lays its whole transcript out for nothing.
  // What changed there is taken as it is put up again.
  const shown = useSurfaceActive();
  const shownRef = useRef(shown);
  shownRef.current = shown;
  const missedRef = useRef(false);
  const syncRef = useRef<((mutated?: boolean, snapClose?: boolean) => void) | null>(null);
  const closeSnapRef = useRef<(() => boolean) | null>(null);
  const settleMissedRef = useRef<(() => boolean) | null>(null);
  const mountedRouteRef = useRef(routeSessionId);
  const mountedCloseSnapRef = useRef(closeSnapKey);
  const latestCloseSnapRef = useRef({ routeSessionId, closeSnapKey });
  latestCloseSnapRef.current = { routeSessionId, closeSnapKey };
  const onCloseSnapRef = useRef(onCloseSnap);
  onCloseSnapRef.current = onCloseSnap;
  useLayoutEffect(() => {
    const slot = slotRef.current;
    const island = islandRef.current;
    const stage = island?.parentElement;
    if (!slot || !island || !stage) return undefined;
    // The session's resting height is reserved for the mount (see restingSlotHeights).
    let held = rememberedSlotHeight(sessionIdRef.current) ?? carriedHeightRef.current;
    // The height the island last rested at: while a segment is undecided the slot keeps it, so that nothing above moves
    // for a line the segment may bring back.
    let resting = held;
    let reserving = false;
    // A reserved height is the island's resting height when the session was last shown: the room the transcript is
    // presented above while the segments read. Segments that read as before leave it as it is; an island that
    // reads empty closes it, and the end-pinned rows drop by its height.
    const reserve = (value: boolean) => {
      reserving = value;
      slot.toggleAttribute('data-reserved', value);
    };
    reserve(held > 0);
    let armed = false;
    let initialSettling = held === 0 && Boolean(island.querySelector(ISLAND_UNDECIDED));
    let placementSettling = false;
    let grace = 0;
    let height = -1;
    let motion: Animation | null = null;
    // The island changed height while the slot eased: the easing's own doing, unless a sync at its end reads otherwise.
    let resizedInMotion = false;
    /** Not laid out yet: the slot of a resting pill takes the pill's height by itself, and the dock is read once that frame
     *  has been laid out (observeIslandSizes). */
    let unread = typeof ResizeObserver === 'function' && window.CSS?.supports?.('height', ownSlotHeight(0)) === true;
    const standAlone = (least: number) => {
      height = -1;
      slot.style.setProperty('height', ownSlotHeight(least));
    };
    const reducedMotion = window.matchMedia?.('(prefers-reduced-motion: reduce)');
    const presence = (value: SlotPresence) => setAttribute(slot, 'data-presence', value);
    const stopMotion = () => {
      motion?.cancel();
      motion = null;
      slot.removeAttribute('data-motion');
      slot.removeAttribute('data-overdrawn');
    };
    // `from`: where the slot has to start for the dock's total height to stay where it is painted, so the transcript's
    // tail, which rides on the dock, moves once and continuously to the new height. Without it the slot lands at once.
    // `shifted`: the other members changed under the slot, which takes that up even at an unchanged height. `from` may
    // be negative: a composer back taller than the card it replaces overdraws the slot (15-composer.css).
    const resize = (requested: number, from?: number, done?: () => void, shifted = false) => {
      slot.style.removeProperty('height');
      if (requested === height && !shifted) {
        if (!motion) done?.();
        return;
      }
      stopMotion();
      // A returning composer can start below the mobile slot's floor. Ease to it before CSS takes over.
      const floor = shifted ? Number.parseFloat(window.getComputedStyle(slot).minHeight) || 0 : 0;
      const target = Math.max(requested, floor);
      height = target;
      slot.style.setProperty(SLOT_HEIGHT, `${target}px`);
      if (
        from === undefined ||
        Math.abs(from - target) < 1 ||
        reducedMotion?.matches ||
        typeof slot.animate !== 'function'
      ) {
        slot.removeAttribute('data-motion');
        slot.removeAttribute('data-overdrawn');
        done?.();
        return;
      }
      slot.setAttribute('data-motion', '');
      slot.toggleAttribute('data-overdrawn', from < floor);
      const animation = slot.animate([{ [SLOT_HEIGHT]: `${from}px` }, { [SLOT_HEIGHT]: `${target}px` }], SLOT_MOTION);
      motion = animation;
      // Held at `from` through the frame that lays the change out: its clock started at that frame's begin, so a heavy
      // layout (a card mounting) went by in it and the next frame painted most of the motion at once.
      animation.pause();
      window.requestAnimationFrame(() =>
        window.requestAnimationFrame(() => {
          if (motion === animation) animation.startTime = document.timeline.currentTime;
        })
      );
      animation.onfinish = () => {
        if (motion !== animation) return;
        motion = null;
        slot.removeAttribute('data-motion');
        slot.removeAttribute('data-overdrawn');
        done?.();
        if (resizedInMotion) sync();
      };
    };
    // The slot's share of the dock's height as painted: its box, less what it overdraws.
    const share = () =>
      slot.getBoundingClientRect().height +
      Math.min(0, Number.parseFloat(window.getComputedStyle(slot).marginTop) || 0);
    const region = slot.closest('.composer-region');
    // Only an unsettled approval card hides the composer in CSS (15-approval-prompt.css), so `shift` compensates for
    // that swap alone and never for an unrelated sibling resize (e.g. composer data-card toggle or textarea growth).
    const approvalHidesComposer = () =>
      Boolean(island.querySelector('.composer-island-approval > .approval-prompt:not([data-settled])'));
    const others = () => (region ? region.getBoundingClientRect().height - share() : 0);
    let othersHeight: number | null = unread ? null : others();
    let composerHiddenByApproval = approvalHidesComposer();
    // The stage's own height, unshrunk by the slot.
    const natural = () => {
      slot.setAttribute('data-measuring', '');
      const value = stage.offsetHeight;
      slot.removeAttribute('data-measuring');
      return value;
    };
    const cancelGrace = () => {
      window.clearTimeout(grace);
      grace = 0;
    };
    const collapse = () => {
      // In one step, with what takes its place: the rows go with the dock.
      resting = 0;
      resize(0);
      presence('closed');
    };
    const pane = slot.closest('.conversation');
    // The address the island's content is routed under: it changes only when the session panel takes the island's
    // place, or a section's in it, or gives it back (ComposerDock), a change of place rather than content arriving or
    // leaving.
    let route = sessionIdRef.current;
    const closeNow = (hasContent = carries(island), hasUndecided = Boolean(island.querySelector(ISLAND_UNDECIDED))) => {
      if (hasContent || (reserving && hasUndecided)) return false;
      if (!hasUndecided) {
        initialSettling = false;
        placementSettling = false;
      }
      const wasClosed = slot.getAttribute('data-presence') === 'closed';
      cancelGrace();
      stopMotion();
      reserve(false);
      held = 0;
      rememberSlotHeight(sessionIdRef.current, 0);
      collapse();
      if (!wasClosed) onCloseSnapRef.current?.();
      return true;
    };
    // `mutated`: the island's content changed in the commit not yet laid out, with the composer hidden or shown by it.
    // A size change seen by the observers is already laid out, and the transcript already rides on it.
    // `landing`: its first frame is laid out and not painted.
    const sync = (mutated = false, snapClose = false, landing = false) => {
      if (!shownRef.current) {
        missedRef.current = true;
        return;
      }
      missedRef.current = false;
      resizedInMotion = false;
      const mode = island.getAttribute('data-mode');
      if (mode !== 'pill') unread = false;
      if (!unread && pane && (mode === 'pill' || mode === 'panel')) measurePanelRoom(slot, stage, pane);
      const painted = unread ? 0 : share();
      const othersBefore = othersHeight;
      if (!unread) othersHeight = others();
      const nextHiddenByApproval = approvalHidesComposer();
      const approvalSwap = nextHiddenByApproval !== composerHiddenByApproval;
      composerHiddenByApproval = nextHiddenByApproval;
      const shift =
        mutated && approvalSwap && othersBefore !== null && othersHeight !== null ? othersBefore - othersHeight : 0;
      const shifted = Math.abs(shift) >= 1;
      const nextRoute = sessionIdRef.current;
      const routeChanged = nextRoute !== route;
      if (routeChanged) {
        route = nextRoute;
        stopMotion();
        placementSettling = Boolean(nextRoute);
        resting = rememberedSlotHeight(nextRoute) ?? 0;
      }
      const content = carries(island);
      const undecided = Boolean(island.querySelector(ISLAND_UNDECIDED));
      const entering = Boolean(pane?.hasAttribute('data-transcript-entering') || slot.closest('[data-preparing]'));
      if (routeChanged && !content) {
        cancelGrace();
        const restored = nextRoute ? (rememberedSlotHeight(nextRoute) ?? 0) : 0;
        if (undecided && restored > 0) {
          held = restored;
          reserve(true);
          presence('grace');
          resize(restored);
          return;
        }
        reserve(false);
        collapse();
        return;
      }
      const snap = entering || routeChanged || placementSettling || initialSettling || landing;
      const settled = armed && !unread;
      // Where the slot starts for the dock to keep its painted height through this commit.
      const from = settled && !snap ? painted + shift : undefined;
      if (content) {
        cancelGrace();
        reserve(false);
        initialSettling = false;
        placementSettling = false;
        // Shown first: a closed slot has no box to measure.
        presence('open');
        if (unread) {
          standAlone(undecided ? resting : 0);
          return;
        }
        if (pane && mode === 'approval') measureApprovalRoom(slot, island, stage, pane);
        const own = natural();
        const target = undecided ? Math.max(own, resting) : own;
        resize(target, from, undefined, shifted && !snap);
        if (mode === 'pill') {
          resting = target;
          if (!undecided) rememberSlotHeight(sessionIdRef.current, target);
        }
        return;
      }
      if (!undecided) {
        initialSettling = false;
        placementSettling = false;
      }
      if (snapClose && closeNow(false, undecided)) return;
      if (reserving && !undecided) {
        cancelGrace();
        reserve(false);
        held = 0;
        rememberSlotHeight(sessionIdRef.current, 0);
        collapse();
        return;
      }
      if (!settled) {
        cancelGrace();
        if (held > 0) {
          presence('grace');
          resize(held);
          return;
        }
        collapse();
        return;
      }
      // A held mount's grace starts once the island is armed.
      const state = slot.getAttribute('data-presence');
      // The grace holds the dock's height as painted (a card answered mid-entrance stops where it is), not the slot's:
      // what the other members take back with the content leaving (the composer returning under an answered card)
      // comes out of the slot, and the transcript does not move. A composer taller than the card eases out at once.
      if (state === 'open') {
        const kept = (motion || height < 0 ? painted : height) + shift;
        resize(kept, kept, undefined, true);
      }
      if (state !== 'open' && !(state === 'grace' && !grace)) return;
      presence('grace');
      // A slot that keeps its session's remembered room for segments still reading keeps it until they have read:
      // no elapsed time closes it under the rows it holds up.
      if (reserving) return;
      grace = window.setTimeout(() => {
        grace = 0;
        reserve(false);
        resting = 0;
        rememberSlotHeight(sessionIdRef.current, 0);
        presence('closing');
        resize(0, share(), () => presence('closed'));
      }, ISLAND_COLLAPSE_GRACE_MS);
    };
    syncRef.current = sync;
    closeSnapRef.current = () => closeNow();
    // Another address has its own remembered height, which the sync places.
    settleMissedRef.current = () => sessionIdRef.current === route && closeNow();
    mountedRouteRef.current = sessionIdRef.current;
    sync();
    // A held mount starts its grace after the first frame.
    const frame = window.requestAnimationFrame(() => {
      armed = true;
      if (slot.getAttribute('data-presence') === 'grace') sync();
    });
    const mutation = new MutationObserver((records) => {
      // How a zone folds changes no height (composer-zone-fit.ts); the phone's own look may wrap.
      const folded = island.hasAttribute('data-zone');
      if (folded && records.every(({ attributeName }) => FOLD_MARKS.has(attributeName ?? ''))) return;
      sync(true);
    });
    mutation.observe(island, { subtree: true, childList: true, characterData: true, attributes: true });
    const stopObserving = observeIslandSizes(
      slot,
      island,
      pane,
      (paneMoved) => {
        if (motion && !paneMoved) resizedInMotion = true;
        else {
          const landing = unread;
          unread = false;
          sync(false, false, landing);
        }
      },
      (regionHeight, slotHeight) => {
        const before = othersHeight;
        othersHeight = slot.hasAttribute('data-overdrawn') ? others() : regionHeight - slotHeight;
        const mode = island.getAttribute('data-mode');
        // A docked approval's room ends where the other members begin.
        if (mode === 'approval' && Math.abs(othersHeight - (before ?? othersHeight)) >= 1) sync();
        else if (pane && mode === 'panel') measurePanelRoom(slot, stage, pane);
      }
    );
    return () => {
      syncRef.current = null;
      closeSnapRef.current = null;
      settleMissedRef.current = null;
      window.cancelAnimationFrame(frame);
      cancelGrace();
      stopMotion();
      mutation.disconnect();
      stopObserving();
    };
  }, [slotRef, islandRef, sessionIdRef, carriedHeightRef]);
  useLayoutEffect(() => {
    if (shown && missedRef.current) syncRef.current?.(true);
    return () => {
      // Put up again: what left while it was off screen has no grace to hold, and the slot closes in the same pass.
      if (shownRef.current && missedRef.current) settleMissedRef.current?.();
    };
  }, [shown]);
  // A card takes the focus in an effect of the commit that brings it, which can run before the observer's sync: a slot
  // still closed then has no box, and nothing in it can hold the focus.
  useLayoutEffect(() => {
    if (carriesCard) syncRef.current?.(true);
  }, [carriesCard]);
  // Synchronously settle the slot when island ownership flips (`routeSessionId`)
  // or an idle submit retires goal chrome (`closeSnapKey`). Closing during the
  // cleanup pass (mutation phase) hides an emptied slot before preceding sibling
  // layout effects (TranscriptList) measure the dock inset.
  useLayoutEffect(() => {
    const routeFlipped = mountedRouteRef.current !== routeSessionId;
    const closeSnapped = !routeFlipped && Boolean(closeSnapKey) && mountedCloseSnapRef.current !== closeSnapKey;
    mountedRouteRef.current = routeSessionId;
    mountedCloseSnapRef.current = closeSnapKey;
    if (routeFlipped || closeSnapped) syncRef.current?.(true, closeSnapped);
    return () => {
      const next = latestCloseSnapRef.current;
      const nextRouteFlipped = mountedRouteRef.current !== next.routeSessionId;
      const nextCloseSnapped =
        !nextRouteFlipped && Boolean(next.closeSnapKey) && mountedCloseSnapRef.current !== next.closeSnapKey;
      if (nextCloseSnapped && closeSnapRef.current?.()) {
        mountedCloseSnapRef.current = next.closeSnapKey;
      }
    };
  }, [routeSessionId, closeSnapKey]);
}
