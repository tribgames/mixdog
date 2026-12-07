import { ChevronDown } from 'lucide-react';
import {
  type CSSProperties,
  type KeyboardEvent,
  type ReactNode,
  type RefObject,
  useEffect,
  useRef,
  useState,
} from 'react';
import { createPortal } from 'react-dom';
import type { SendWay } from './composer-send-way';
import { t } from './i18n';
import { commitImmediateOverlay, useImmediateOverlayClickGuard } from './immediate-overlay';
import { closeOnUserScroll, useMenuDismiss } from './menu-dismiss';
import { useMobileBack } from './mobile-back';
import { PhoneSheetHead, usePhoneSheet } from './phone-sheet';
import { captureRowMenuAnchor, positionRowMenu, useRowMenuClamp } from './row-menu-geometry';
import { touchPrimaryPointer } from './surface-input-focus';
import { useSurfaceActive } from './surface-activity';
import './desktop/composer-queue.css';

const ITEM = "[role='menuitemradio']:not(:disabled)";

/** While a turn runs the send disc grows into one ink pill: the disc, then a chevron that opens the two ways to send.
 *  The checked way is what Enter does; picking one changes it for the running turn. */
export function SendWayPill({
  way,
  onChoose,
  textarea,
  children,
}: {
  way: SendWay;
  onChoose(way: SendWay): void;
  /** The editor gets the keyboard back after a pick, for the Enter that sends. */
  textarea: RefObject<HTMLTextAreaElement | null>;
  /** The send disc. */
  children: ReactNode;
}) {
  const [open, setOpen] = useState(false);
  const pill = useRef<HTMLSpanElement>(null);
  const trigger = useRef<HTMLButtonElement>(null);
  const panel = useRef<HTMLDivElement>(null);
  const anchor = useRef<ReturnType<typeof captureRowMenuAnchor> | null>(null);
  const chevronX = useRef(0);
  const clickGuard = useImmediateOverlayClickGuard();
  // The panel portals to document.body, beyond the reach of the surface's `inert`: it closes with the surface.
  const surfaceActive = useSurfaceActive();
  const menuOpen = open && surfaceActive;
  useMobileBack(menuOpen, () => setOpen(false));
  const phoneSheet = usePhoneSheet(menuOpen, () => setOpen(false));
  useMenuDismiss({ open: menuOpen, close: () => setOpen(false), trigger, panels: () => [panel.current] });
  useEffect(() => {
    if (!menuOpen) {
      anchor.current = null;
      return undefined;
    }
    queueMicrotask(() => panel.current?.querySelector<HTMLButtonElement>(`${ITEM}[aria-checked="true"]`)?.focus());
    const close = () => setOpen(false);
    window.addEventListener('resize', close);
    const stopScrollDismiss = closeOnUserScroll(close, (target) => Boolean(panel.current?.contains(target)));
    return () => {
      window.removeEventListener('resize', close);
      stopScrollDismiss();
    };
  }, [menuOpen]);
  useRowMenuClamp(menuOpen && !phoneSheet, panel);
  // The menu hangs off the whole pill, its right edge on the pill's, its nub at the chevron.
  const rememberAnchor = () => {
    if (!pill.current) return;
    anchor.current = captureRowMenuAnchor(pill.current);
    const chevron = (trigger.current?.querySelector('svg') ?? trigger.current)?.getBoundingClientRect();
    if (chevron) chevronX.current = chevron.left + chevron.width / 2;
  };
  const toggle = () => {
    if (!open && !anchor.current) rememberAnchor();
    commitImmediateOverlay(() => setOpen((value) => !value));
  };
  const choose = (next: SendWay) => {
    onChoose(next);
    setOpen(false);
    if (!phoneSheet && !touchPrimaryPointer()) textarea.current?.focus();
  };
  const onKeyDown = (event: KeyboardEvent<HTMLDivElement>) => {
    const entries = [...(panel.current?.querySelectorAll<HTMLButtonElement>(ITEM) ?? [])];
    const current = Math.max(0, entries.indexOf(document.activeElement as HTMLButtonElement));
    let next: number;
    if (event.key === 'ArrowDown') next = (current + 1) % entries.length;
    else if (event.key === 'ArrowUp') next = (current - 1 + entries.length) % entries.length;
    else if (event.key === 'Home') next = 0;
    else if (event.key === 'End') next = entries.length - 1;
    else return;
    event.preventDefault();
    entries[next]?.focus();
  };
  // The keys beside each way: Enter sends the checked one, Ctrl+Enter the other.
  const row = (value: SendWay, label: string) => (
    <button
      type="button"
      role="menuitemradio"
      aria-checked={way === value}
      data-send-way={value}
      onClick={() => choose(value)}
    >
      <span className="row-overflow-label">{label}</span>
      {!phoneSheet && <kbd>{way === value ? 'Enter' : 'Ctrl+Enter'}</kbd>}
    </button>
  );
  const placed =
    menuOpen && !phoneSheet ? positionRowMenu(anchor.current, 2, 0, window.innerWidth, window.innerHeight) : undefined;
  const side = placed && anchor.current ? (placed.bottom === undefined ? 'below' : 'above') : undefined;
  const nubStyle =
    side && typeof placed?.right === 'number'
      ? ({
          '--send-way-nub': `${(document.documentElement.clientWidth || window.innerWidth) - placed.right - chevronX.current}px`,
        } as CSSProperties)
      : undefined;
  return (
    <span ref={pill} className="send-way" data-way={way}>
      {children}
      <button
        ref={trigger}
        type="button"
        className="send-way-more"
        aria-label={t('How to send')}
        aria-haspopup="menu"
        aria-expanded={menuOpen}
        data-tooltip={t('How to send')}
        data-tooltip-side="top"
        onPointerEnter={rememberAnchor}
        onFocus={rememberAnchor}
        onPointerDown={(event) => {
          if (event.button !== 0) return;
          clickGuard.markPointerActivation();
          toggle();
        }}
        onClick={(event) => {
          if (clickGuard.consumePointerClick()) return;
          if (event.detail !== 0) return;
          toggle();
        }}
        onPointerCancel={clickGuard.clearPointerActivation}
      >
        <ChevronDown aria-hidden="true" />
      </button>
      {menuOpen &&
        createPortal(
          <div
            ref={panel}
            className="row-overflow-menu send-way-menu"
            role="menu"
            aria-label={t('How to send')}
            data-phone-sheet={phoneSheet ? '' : undefined}
            data-side={side}
            onKeyDown={onKeyDown}
            style={placed && { ...placed, ...nubStyle }}
          >
            {phoneSheet && <PhoneSheetHead title={t('How to send')} />}
            {row('now', t('Insert now'))}
            {row('later', t('Run after this task'))}
          </div>,
          document.body
        )}
    </span>
  );
}
