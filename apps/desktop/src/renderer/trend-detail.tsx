// The detail card a usage chart opens over one of its buckets: hover previews,
// a click pins, and the card is placed against its bucket inside the dialog.
import {
  useId,
  useLayoutEffect,
  useRef,
  useState,
  type FocusEvent,
  type KeyboardEvent,
  type MouseEvent,
  type ReactNode,
  type SyntheticEvent,
} from 'react';
import { X } from 'lucide-react';
import { t } from './i18n';
import { useHoverPopover } from './hover-popover';
import { acquireModalLayer } from './modal-layer';
import { byFinger } from './touch-gestures';

type TrendDetailMode = 'hover' | 'focus' | 'click';

function placeTrendCard(host: HTMLElement, card: HTMLElement, anchor: HTMLElement) {
  const bounds = host.closest('.mixdog-settings__body')?.getBoundingClientRect() || {
    top: 0,
    left: 0,
    bottom: window.innerHeight,
    right: window.innerWidth,
  };
  const top = Math.max(0, bounds.top) + 8;
  const bottom = Math.min(window.innerHeight, bounds.bottom) - 8;
  const left = Math.max(0, bounds.left) + 8;
  const right = Math.min(window.innerWidth, bounds.right) - 8;
  card.style.maxHeight = `${Math.max(0, bottom - top)}px`;
  const size = card.getBoundingClientRect();
  const owner = host.getBoundingClientRect();
  const trigger = anchor.getBoundingClientRect();
  const above = owner.top - size.height - 8;
  return {
    left: Math.max(left, Math.min(right - size.width, (trigger.left + trigger.right - size.width) / 2)) - owner.left,
    top: Math.max(top, above >= top ? above : Math.min(owner.bottom + 8, bottom - size.height)) - owner.top,
  };
}

/** `dependencies` are the chart inputs that move the buckets under the card. */
export function useTrendDetail(dependencies: readonly unknown[]) {
  const popover = useHoverPopover();
  const detailId = useId();
  const detailRef = useRef<HTMLDivElement>(null);
  const anchorRef = useRef<HTMLElement | null>(null);
  const [activeKey, setActiveKey] = useState<string | null>(null);
  const [position, setPosition] = useState({ top: 0, left: 0 });
  // biome-ignore lint/correctness/useExhaustiveDependencies: activeKey and the caller's dependencies re-place the card; popover members are read at run time and popover.host/close are not stable identities
  useLayoutEffect(() => {
    const host = popover.host.current;
    const card = detailRef.current;
    const anchor = anchorRef.current;
    if (!popover.open || !host || !card || !anchor) return;
    const layer = acquireModalLayer([]);
    layer.attachSurface(card);
    setPosition(placeTrendCard(host, card, anchor));
    const dismissOnScroll = (event: Event) => {
      const target = event.target;
      if (target instanceof Node && !target.contains(host)) return;
      popover.close();
    };
    window.addEventListener('scroll', dismissOnScroll, true);
    // A soft keyboard changes only the height; that must not close the card.
    const lastWidth = window.innerWidth;
    const dismissOnResize = () => {
      if (window.innerWidth === lastWidth) return;
      popover.close();
    };
    window.addEventListener('resize', dismissOnResize);
    return () => {
      layer.release();
      window.removeEventListener('scroll', dismissOnScroll, true);
      window.removeEventListener('resize', dismissOnResize);
    };
  }, [popover.open, activeKey, ...dependencies]);
  const activate = (key: string, event: SyntheticEvent<HTMLElement>, mode: TrendDetailMode) => {
    // A tap enters and focuses its bucket before it clicks: the click alone tells whether that bucket's card was open.
    if (mode !== 'click' && byFinger(event)) return;
    if (mode === 'hover' && popover.pinned) return;
    anchorRef.current = event.currentTarget;
    const changingPinned = mode === 'click' && popover.pinned && activeKey !== key;
    setActiveKey(key);
    if (changingPinned) popover.setOpen(true);
    else if (mode === 'click') popover.triggerProps.onClick();
    else if (mode === 'focus') popover.triggerProps.onFocus(event);
    else popover.hostProps.onMouseEnter(event);
  };
  return {
    popover,
    detailId,
    detailRef,
    activeKey,
    position,
    /** Spread on the element that holds the buckets and the card. */
    hostProps: {
      ...popover.hostProps,
      onMouseEnter: (event: MouseEvent<HTMLElement>) => {
        if (popover.open) popover.hostProps.onMouseEnter(event);
      },
      onKeyDownCapture: (event: KeyboardEvent<HTMLElement>) => {
        if (popover.open && event.key === 'Escape') {
          event.stopPropagation();
          popover.close();
        }
      },
    },
    /** Spread on the control of one bucket. */
    interaction: (key: string) => ({
      // The card IS this bucket's hint: the shared tooltip layer would echo
      // its accessible name in a second bubble under the chart.
      'data-tooltip': '',
      onMouseEnter: (event: MouseEvent<HTMLElement>) => activate(key, event, 'hover'),
      onFocus: (event: FocusEvent<HTMLElement>) => activate(key, event, 'focus'),
      onClick: (event: MouseEvent<HTMLElement>) => activate(key, event, 'click'),
      onBlur: popover.triggerProps.onBlur,
    }),
  };
}

type TrendDetail = ReturnType<typeof useTrendDetail>;

export function TrendDetailCard({
  detail,
  title,
  children,
}: {
  detail: TrendDetail;
  title: string;
  children: ReactNode;
}) {
  return (
    <div
      className="stats-trend-detail"
      ref={detail.detailRef}
      id={detail.detailId}
      role="dialog"
      aria-modal="false"
      aria-labelledby={`${detail.detailId}-period`}
      style={detail.position}
      data-pinned={detail.popover.pinned ? 'true' : undefined}
    >
      <div className="stats-trend-detail-heading">
        <b id={`${detail.detailId}-period`}>{title}</b>
        <button type="button" aria-label={t('Close')} onClick={detail.popover.close}>
          <X aria-hidden="true" />
        </button>
      </div>
      {children}
    </div>
  );
}
