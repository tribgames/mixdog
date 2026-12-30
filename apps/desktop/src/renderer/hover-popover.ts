import { useCallback, useEffect, useRef, useState } from 'react';
import type { FocusEvent, RefObject, SyntheticEvent } from 'react';

import { useMobileBack } from './mobile-back';
import { touchPrimaryPointer } from './surface-input-focus';
import { byFinger, isHovered } from './touch-gestures';

/** Grace window before an unpinned card closes after the pointer leaves its control; a pointer back inside the slot when it expires keeps the card open. */
export const HOVER_POPOVER_CLOSE_DELAY_MS = 220;

type HoverPopover = {
  /** True while the card should paint. */
  open: boolean;
  /** True once a click pinned the card open; hover alone never pins. */
  pinned: boolean;
  /** The slot element: control plus card. Hover, dismissal and focus all read
   *  containment from here, so the card MUST render inside it. */
  host: RefObject<HTMLDivElement | null>;
  hostProps: {
    ref: RefObject<HTMLDivElement | null>;
    onMouseEnter: (event: SyntheticEvent) => void;
    onMouseLeave: () => void;
  };
  triggerProps: {
    onClick: () => void;
    onFocus: (event: SyntheticEvent) => void;
    onBlur: (event: FocusEvent<HTMLElement>) => void;
  };
  setOpen: (next: boolean) => void;
  toggle: () => void;
  close: () => void;
};

/** ONE hover-intent contract for the status slots (context gauge, work card):
 *  hover opens, a click pins, Escape or a pointer landing outside closes, and
 *  a finger, on any device, gets the same card from a tap and closes it with
 *  the next. */
export function useHoverPopover({
  open: controlledOpen,
  onOpenChange,
  closeDelayMs = HOVER_POPOVER_CLOSE_DELAY_MS,
  hoverOpens = true,
}: {
  open?: boolean;
  onOpenChange?: (open: boolean) => void;
  closeDelayMs?: number;
  /** False makes the card click-only, like the composer's chip menus. */
  hoverOpens?: boolean;
} = {}): HoverPopover {
  const [localOpen, setLocalOpen] = useState(false);
  const [pinned, setPinnedState] = useState(false);
  const open = controlledOpen ?? localOpen;
  const host = useRef<HTMLDivElement | null>(null);
  const closeTimer = useRef<number | null>(null);
  // The grace timer reads the pin it fires under, not the one captured when it
  // was scheduled: a click during the window has to survive.
  const pinnedRef = useRef(pinned);
  pinnedRef.current = pinned;
  // A coarse pointer has no hover to read the card with, so there a tap opens
  // the same card the desktop shows on hover.
  const touch = touchPrimaryPointer() || !hoverOpens;

  const cancelClose = useCallback(() => {
    if (closeTimer.current === null) return;
    window.clearTimeout(closeTimer.current);
    closeTimer.current = null;
  }, []);

  const setOpen = useCallback(
    (next: boolean) => {
      cancelClose();
      if (controlledOpen === undefined) setLocalOpen(next);
      onOpenChange?.(next);
    },
    [cancelClose, controlledOpen, onOpenChange]
  );

  const setPinned = useCallback((next: boolean) => {
    pinnedRef.current = next;
    setPinnedState(next);
  }, []);

  const close = useCallback(() => {
    setPinned(false);
    setOpen(false);
  }, [setOpen, setPinned]);

  const scheduleClose = useCallback(() => {
    cancelClose();
    closeTimer.current = window.setTimeout(
      () => {
        closeTimer.current = null;
        // The pointer can finish its trip on the CARD, which never re-enters the
        // host through mouseenter, so the live hover state is what decides.
        if (pinnedRef.current || isHovered(host.current)) return;
        if (controlledOpen === undefined) setLocalOpen(false);
        onOpenChange?.(false);
      },
      Math.max(0, closeDelayMs)
    );
  }, [cancelClose, closeDelayMs, controlledOpen, onOpenChange]);

  useEffect(() => cancelClose, [cancelClose]);

  useEffect(() => {
    if (!open) return undefined;
    const dismiss = (event: globalThis.PointerEvent) => {
      const target = event.target instanceof Node ? event.target : null;
      if (target && host.current?.contains(target)) return;
      close();
    };
    const keydown = (event: globalThis.KeyboardEvent) => {
      if (event.key === 'Escape') close();
    };
    document.addEventListener('pointerdown', dismiss, true);
    document.addEventListener('keydown', keydown, true);
    return () => {
      document.removeEventListener('pointerdown', dismiss, true);
      document.removeEventListener('keydown', keydown, true);
    };
  }, [close, open]);

  useEffect(() => {
    if (controlledOpen === false) {
      cancelClose();
      setPinned(false);
    }
  }, [cancelClose, controlledOpen, setPinned]);

  // ABB: a tapped-open card closes on hardware back.
  useMobileBack(open, close);

  const toggle = useCallback(() => {
    const next = !pinnedRef.current;
    setPinned(next);
    setOpen(next || (!touch && isHovered(host.current)));
  }, [setOpen, setPinned, touch]);

  return {
    open,
    pinned,
    host,
    hostProps: {
      ref: host,
      onMouseEnter: (event: SyntheticEvent) => {
        if (!touch && !byFinger(event)) setOpen(true);
      },
      // A pinned card ignores the pointer leaving; an unpinned one only starts
      // the grace timer.
      onMouseLeave: () => {
        if (!touch && !pinnedRef.current) scheduleClose();
      },
    },
    triggerProps: {
      onClick: toggle,
      onFocus: (event: SyntheticEvent) => {
        if (hoverOpens && !byFinger(event)) setOpen(true);
      },
      onBlur: (event: FocusEvent<HTMLElement>) => {
        if (pinnedRef.current || host.current?.contains(event.relatedTarget)) return;
        setOpen(false);
      },
    },
    setOpen,
    toggle,
    close,
  };
}
