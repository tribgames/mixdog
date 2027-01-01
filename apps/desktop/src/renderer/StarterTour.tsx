// Spotlight tour for the getting-started guide: dims the app, cuts a hole
// around one real control at a time and explains it in a card beside it.
// Also the one-time welcome card that offers the tour after onboarding.
import { ArrowLeft, ArrowRight, Check, GraduationCap } from 'lucide-react';
import type React from 'react';
import { useEffect, useId, useLayoutEffect, useRef, useState } from 'react';
import { createPortal } from 'react-dom';

import { t } from './i18n';
import { useMobileBack } from './mobile-back';
import { FOCUSABLE_SELECTOR, trapTab } from './settings/dialog-modality';
import type { StarterStop } from './starter-stops';
import { openIsWaiting } from './use-deferred-open';
import './starter-tour.css';

type Side = 'right' | 'left' | 'below' | 'above' | 'center';

interface Box {
  top: number;
  left: number;
  width: number;
  height: number;
}

// Rail panels and settings mount lazily: a target gets this long to show up.
const TARGET_WAIT_MS = 2500;
/** What a lit control opens over the app: a dialog, a menu. */
const OPENED = ['.mx-dialog-card', '.mx-menu'];
const TARGET_SEPARATOR = '\n';
const EDGE = 12;
const GAP = 14;
const PAD = 6;
// Rail list rows sit 4px apart, so a lit row keeps a 2px vertical margin
// inside that gap instead of reaching into its neighbours.
const LIST_ROW = '.schedules-row';
const LIST_ROW_PAD_Y = 2;

export function findTarget(target: string | readonly string[]): HTMLElement | null {
  for (const selector of typeof target === 'string' ? [target] : target) {
    for (const element of document.querySelectorAll<HTMLElement>(selector)) {
      const box = element.getBoundingClientRect();
      if (box.width > 0 && box.height > 0 && window.getComputedStyle(element).visibility === 'visible') {
        return element;
      }
    }
  }
  return null;
}

function scrollParent(element: HTMLElement): HTMLElement | null {
  for (let node = element.parentElement; node; node = node.parentElement) {
    const { overflowY } = window.getComputedStyle(node);
    if ((overflowY === 'auto' || overflowY === 'scroll') && node.scrollHeight > node.clientHeight) return node;
  }
  return null;
}

/** Brings the target into view unless it is taller than its list and its
 *  top edge already shows: aligning such a target to the top would scroll
 *  the controls above it (the Extensions tabs) out of sight. */
function revealTarget(element: HTMLElement, scroller: HTMLElement | null): void {
  if (scroller) {
    const view = scroller.getBoundingClientRect();
    const box = element.getBoundingClientRect();
    if (box.height > view.height && box.top >= view.top && box.top < view.bottom) return;
  }
  element.scrollIntoView?.({ block: 'nearest', inline: 'nearest' });
}

function sameBox(current: Box | null, next: Box): boolean {
  return (
    current !== null &&
    current.top === next.top &&
    current.left === next.left &&
    current.width === next.width &&
    current.height === next.height
  );
}

const ARROW_INSET = 18;

/** Bottom/side safe-area insets in px, read through a throwaway probe. */
function safeInsets(): { right: number; bottom: number } {
  const probe = document.createElement('div');
  probe.style.cssText =
    'position:fixed;visibility:hidden;pointer-events:none;padding-right:env(safe-area-inset-right,0px);padding-bottom:env(safe-area-inset-bottom,0px)';
  document.body.appendChild(probe);
  const style = window.getComputedStyle(probe);
  const insets = { right: parseFloat(style.paddingRight) || 0, bottom: parseFloat(style.paddingBottom) || 0 };
  probe.remove();
  return insets;
}

function tourView(): { width: number; height: number } {
  const visual = window.visualViewport;
  const insets = safeInsets();
  const width = Math.min(window.innerWidth, visual?.width ?? window.innerWidth) - insets.right;
  const height = Math.min(window.innerHeight, visual?.height ?? window.innerHeight) - insets.bottom;
  return { width, height };
}

/** Card beside the hole — right, left, below, above — centred on the
 *  target's middle, with the arrow offset that points back at it. */
function tourCardPosition(
  target: Box | null,
  card: { width: number; height: number },
  view: { width: number; height: number }
): { top: number; left: number; side: Side; arrow: number } {
  const centred = {
    top: (view.height - card.height) / 2,
    left: (view.width - card.width) / 2,
    side: 'center' as const,
    arrow: 0,
  };
  if (!target) return centred;
  const clamp = (value: number, max: number) => Math.max(EDGE, Math.min(max - EDGE, value));
  const middleY = target.top + target.height / 2;
  const middleX = target.left + target.width / 2;
  const beside = (left: number, side: Side) => {
    const top = clamp(middleY - card.height / 2, view.height - card.height);
    const arrow = Math.max(ARROW_INSET, Math.min(card.height - ARROW_INSET, middleY - top));
    return { top, left, side, arrow };
  };
  const stacked = (top: number, side: Side) => {
    const left = clamp(middleX - card.width / 2, view.width - card.width);
    const arrow = Math.max(ARROW_INSET, Math.min(card.width - ARROW_INSET, middleX - left));
    return { top, left, side, arrow };
  };
  // Controls in the window's lower band (the composer row) sit among other
  // controls on the same line: a card beside them would cover their
  // neighbours, so it rises into the open space above instead.
  const above = target.top - GAP - card.height;
  if (target.top + target.height / 2 > view.height * 0.75 && above >= EDGE) return stacked(above, 'above');
  const right = target.left + target.width + GAP;
  if (right + card.width <= view.width - EDGE) return beside(right, 'right');
  const left = target.left - GAP - card.width;
  if (left >= EDGE) return beside(left, 'left');
  const below = target.top + target.height + GAP;
  if (below + card.height <= view.height - EDGE) return stacked(below, 'below');
  if (above >= EDGE) return stacked(above, 'above');
  // A target too big to sit beside: dock the card to the bottom edge so it
  // covers the target's tail, never its middle.
  return { ...stacked(view.height - card.height - EDGE, 'center'), side: 'center' };
}

/** Full-screen click shield; an action stop cuts the hole out of it so the
 *  real control underneath takes the click. */
function shieldClip(target: Box | null, live: boolean): string | undefined {
  if (!target || !live) return undefined;
  const { top, left, width, height } = target;
  const right = left + width;
  const bottom = top + height;
  return `polygon(evenodd, 0 0, 100% 0, 100% 100%, 0 100%, 0 0, ${left}px ${top}px, ${right}px ${top}px, ${right}px ${bottom}px, ${left}px ${bottom}px, ${left}px ${top}px)`;
}

/** Escape leaves and Tab cycles inside `root`; neither key reaches the dialog
 *  underneath (window capture runs before its document listener). */
function useModalKeys(root: { current: HTMLElement | null }, onEscape: () => void, enabled = true) {
  const handler = useRef(onEscape);
  handler.current = onEscape;
  useMobileBack(enabled, onEscape);
  useEffect(() => {
    if (!enabled) return undefined;
    const onKeyDown = (event: KeyboardEvent) => {
      const element = root.current;
      if (!element || (event.key !== 'Escape' && event.key !== 'Tab')) return;
      event.stopPropagation();
      if (event.key === 'Tab') {
        trapTab(event, element, Array.from(element.querySelectorAll<HTMLElement>(FOCUSABLE_SELECTOR)));
        return;
      }
      event.preventDefault();
      handler.current();
    };
    window.addEventListener('keydown', onKeyDown, true);
    return () => window.removeEventListener('keydown', onKeyDown, true);
  }, [root, enabled]);
}

/** The padded box to light for `element`, or null while it has no size. The
 *  hole stops at its list's visible edge, so a long target never spills over
 *  what is pinned below the list. */
function litBox(element: HTMLElement, scroller: HTMLElement | null): Box | null {
  const box = element.getBoundingClientRect();
  if (!(box.width > 0 && box.height > 0)) return null;
  const view = scroller?.getBoundingClientRect();
  const top = view ? Math.max(box.top, view.top) : box.top;
  const bottom = view ? Math.min(box.bottom, view.bottom) : box.bottom;
  const padY = element.matches(LIST_ROW) ? LIST_ROW_PAD_Y : PAD;
  return {
    top: top - padY,
    left: box.left - PAD,
    width: box.width + PAD * 2,
    height: Math.max(0, bottom - top) + padY * 2,
  };
}

/** One stop of the tour, over the app or over Settings in their window. Whoever shows it holds the walk. */
export function StarterTour({
  stop,
  turn,
  total,
  onSeen,
  onNext,
  onBack,
  onSkip,
  onLost,
  onAbsent,
}: {
  stop: StarterStop;
  /** Its place in the whole tour, from 1. */
  turn: number;
  total: number;
  onSeen(): void;
  /** Passed: Next, or what the lit control opened has been closed. */
  onNext(): void;
  /** Left out on the first stop. */
  onBack?(): void;
  onSkip(): void;
  /** The control was lit and went out of sight. */
  onLost?(): void;
  /** The control did not show up in time, or did not come back. */
  onAbsent(): void;
}) {
  // What the lit control opened owns the screen: the tour is out of the way until it closes.
  const [aside, setAside] = useState(false);
  const [target, setTarget] = useState<Box | null>(null);
  const [ready, setReady] = useState(false);
  const [cardSize, setCardSize] = useState({ width: 320, height: 180 });
  const [, setViewport] = useState(0);
  const layerRef = useRef<HTMLDivElement>(null);
  const cardRef = useRef<HTMLElement>(null);
  const titleId = useId();
  const bodyId = useId();
  const last = turn === total;
  const tell = useRef({ onSeen, onNext, onLost, onAbsent });
  tell.current = { onSeen, onNext, onLost, onAbsent };
  // The dialog or the menu owns Escape and Tab while the tour stands aside.
  useModalKeys(cardRef, onSkip, !aside);

  // Follow the target every frame: panels slide, lists scroll and dialogs
  // animate in, and the hole must stay glued to the control through all of it.
  const { action } = stop;
  const targetKey = typeof stop.target === 'string' ? stop.target : stop.target.join(TARGET_SEPARATOR);
  useEffect(() => {
    setAside(false);
    setTarget(null);
    setReady(false);
    const selectors = targetKey.split(TARGET_SEPARATOR);
    let element: HTMLElement | null = null;
    let scroller: HTMLElement | null = null;
    let missingSince = performance.now();
    let seen = false;
    let lit = false;
    let opened = false;
    let frame = 0;
    const track = () => {
      // A menu's choice can open a dialog whose code is still loading.
      if (findTarget(OPENED) || (opened && openIsWaiting())) {
        opened = true;
        setAside(true);
        frame = window.requestAnimationFrame(track);
        return;
      }
      if (opened) {
        // Saved or cancelled alike: the next stop works either way.
        if (action && seen) {
          tell.current.onNext();
          return;
        }
        opened = false;
        missingSince = performance.now();
        setAside(false);
      }
      const next = findTarget(selectors);
      if (next !== element) {
        element = next;
        scroller = element ? scrollParent(element) : null;
        if (element) revealTarget(element, scroller);
      }
      const box = element ? litBox(element, scroller) : null;
      if (box) {
        setTarget((current) => (sameBox(current, box) ? current : box));
        setReady(true);
        if (!seen) tell.current.onSeen();
        seen = true;
        lit = true;
      } else if (lit) {
        lit = false;
        missingSince = performance.now();
        setTarget(null);
        setReady(false);
        tell.current.onLost?.();
      } else if (performance.now() - missingSince > TARGET_WAIT_MS) {
        tell.current.onAbsent();
        return;
      }
      frame = window.requestAnimationFrame(track);
    };
    track();
    return () => window.cancelAnimationFrame(frame);
  }, [targetKey, action]);

  useEffect(() => {
    const onResize = () => setViewport((value) => value + 1);
    window.addEventListener('resize', onResize);
    return () => window.removeEventListener('resize', onResize);
  }, []);

  useLayoutEffect(() => {
    const card = cardRef.current;
    if (!card) return;
    const next = { width: card.offsetWidth, height: card.offsetHeight };
    setCardSize((current) => (current.width === next.width && current.height === next.height ? current : next));
  });

  // The app behind takes no keys: the card has the focus whenever it shows, the layer until then. Back/Next keep theirs.
  // biome-ignore lint/correctness/useExhaustiveDependencies: a new stop is a trigger too.
  useEffect(() => {
    if (aside) return;
    if (!ready) layerRef.current?.focus();
    else if (!cardRef.current?.contains(document.activeElement)) cardRef.current?.focus();
  }, [aside, ready, stop.id]);

  if (aside) return null;
  const position = tourCardPosition(target, cardSize, tourView());
  const live = Boolean(action && target);
  return createPortal(
    <div
      ref={layerRef}
      className="starter-tour"
      data-modal-above=""
      data-ready={ready ? 'true' : undefined}
      tabIndex={-1}
    >
      <div className="starter-tour-shield" style={{ clipPath: shieldClip(target, live) }} />
      {target ? (
        <div
          className="starter-tour-hole"
          data-live={live ? 'true' : undefined}
          style={{ top: target.top, left: target.left, width: target.width, height: target.height }}
        />
      ) : (
        <div className="starter-tour-scrim" />
      )}
      <section
        ref={cardRef}
        className="starter-tour-card"
        data-side={position.side}
        role="dialog"
        aria-modal="true"
        aria-labelledby={titleId}
        aria-describedby={bodyId}
        tabIndex={-1}
        style={
          {
            top: position.top,
            left: position.left,
            '--starter-tour-arrow': `${position.arrow}px`,
          } as React.CSSProperties
        }
      >
        <span className="starter-tour-count">
          {stop.sectionLabel} {turn}/{total}
        </span>
        <h2 id={titleId}>{stop.title}</h2>
        <p id={bodyId}>{stop.body}</p>
        <footer>
          <button type="button" className="starter-tour-skip" onClick={onSkip}>
            {t('Skip')}
          </button>
          <div>
            {onBack && (
              <button type="button" onClick={onBack}>
                <ArrowLeft size={14} aria-hidden="true" /> {t('Back')}
              </button>
            )}
            <button type="button" className="primary" onClick={onNext}>
              {last ? (
                <>
                  <Check size={14} aria-hidden="true" /> {t('Done')}
                </>
              ) : (
                <>
                  {t('Next')} <ArrowRight size={14} aria-hidden="true" />
                </>
              )}
            </button>
          </div>
        </footer>
      </section>
    </div>,
    document.body
  );
}

export function StarterWelcome({
  steps,
  stops,
  onStart,
  onLater,
}: {
  steps: readonly string[];
  /** How many places the tour points at. */
  stops: number;
  onStart(): void;
  onLater(): void;
}) {
  const startRef = useRef<HTMLButtonElement>(null);
  const cardRef = useRef<HTMLElement>(null);
  const titleId = useId();
  useModalKeys(cardRef, onLater);
  useEffect(() => startRef.current?.focus(), []);
  return createPortal(
    <div className="starter-tour" data-modal-above="" data-ready="true">
      <div className="starter-tour-shield" />
      <div className="starter-tour-scrim" />
      <section ref={cardRef} className="starter-welcome" role="dialog" aria-modal="true" aria-labelledby={titleId}>
        <span className="starter-welcome-icon" aria-hidden="true">
          <GraduationCap size={20} />
        </span>
        <h2 id={titleId}>{t('A tour of Mixdog')}</h2>
        <p>{t('It points out {{count}} places on the real screen.', { count: stops })}</p>
        <ol>
          {steps.map((label) => (
            <li key={label}>{label}</li>
          ))}
        </ol>
        <footer>
          <button type="button" className="starter-tour-skip" onClick={onLater}>
            {t('Later')}
          </button>
          <button type="button" ref={startRef} className="primary" onClick={onStart}>
            {t('Start')} <ArrowRight size={14} aria-hidden="true" />
          </button>
        </footer>
      </section>
    </div>,
    document.body
  );
}
