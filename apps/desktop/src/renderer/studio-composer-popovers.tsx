// The composer's small popovers: the duration chip's slider and the price's "?" with its reason. Anchored over
// their trigger on a PC, a bottom sheet on a phone.
import { Timer, Zap } from 'lucide-react';
import {
  type CSSProperties,
  type MouseEvent as ReactMouseEvent,
  type PointerEvent as ReactPointerEvent,
  type ReactNode,
  useCallback,
  useEffect,
  useRef,
  useState,
} from 'react';
import { createPortal } from 'react-dom';
import { anchoredPanelGeometry, anchoredPanelStyle, paneBounds, rectFrom } from './anchored-panel';
import { ErrorNotice } from './ErrorNotice';
import { t } from './i18n';
import { commitImmediateOverlay, useImmediateOverlayClickGuard } from './immediate-overlay';
import { useMenuDismiss } from './menu-dismiss';
import { useMobileBack } from './mobile-back';
import { usePhoneSurfaceMarked } from './mobile-surface';
import { MxIcon } from './MxIcon';
import { PhoneSheetHead, usePhoneSheet } from './phone-sheet';
import { studioChipFace } from './studio-option-select';
import type { StudioSliderRow } from './studio-route-menu-model';
import { StudioSliderPane } from './studio-route-menu-panes';
import { useSurfaceActive } from './surface-activity';
import { useStudioViewportRelayout } from './use-studio-route-menu-panels';

function useStudioPopover(width: number, height: number, align: 'start' | 'end', placement: 'above' | 'below') {
  const trigger = useRef<HTMLButtonElement>(null);
  const panel = useRef<HTMLDivElement>(null);
  const clickGuard = useImmediateOverlayClickGuard();
  const [place, setPlace] = useState<{ style: CSSProperties; placement: 'above' | 'below' } | null>(null);
  const open = place !== null;
  const layout = useCallback(() => {
    const node = trigger.current;
    if (!node) return;
    const rect = rectFrom(node);
    const geometry = anchoredPanelGeometry({
      trigger: rect,
      bounds: paneBounds(node),
      preferredWidth: width,
      naturalHeight: height,
      align,
      placement,
    });
    setPlace({
      style: { ...anchoredPanelStyle(geometry, rect), width: geometry.width },
      placement: geometry.placement,
    });
  }, [align, height, placement, width]);
  const close = useCallback(() => setPlace(null), []);
  const toggle = () => commitImmediateOverlay(() => (open ? close() : layout()));
  useMenuDismiss({ open, close, trigger, panels: () => [panel.current] });
  useMobileBack(open, close);
  useStudioViewportRelayout(open, layout);
  const sheet = usePhoneSheet(open, close);
  // A parked surface (another tab shown) takes its popover away with it.
  const surfaceActive = useSurfaceActive();
  useEffect(() => {
    if (open && !surfaceActive) close();
  }, [close, open, surfaceActive]);
  // Opening lands focus on the popover's control, so the keyboard works it at once.
  useEffect(() => {
    if (open) panel.current?.querySelector<HTMLElement>('input, button')?.focus({ preventScroll: true });
  }, [open]);
  return {
    open,
    sheet,
    trigger: {
      ref: trigger,
      'aria-expanded': open,
      onPointerDown: (event: ReactPointerEvent) => {
        if (event.button !== 0) return;
        clickGuard.markPointerActivation();
        toggle();
      },
      onClick: (event: ReactMouseEvent) => {
        if (clickGuard.consumePointerClick()) return;
        if (event.detail !== 0) return;
        toggle();
      },
      onPointerCancel: clickGuard.clearPointerActivation,
    },
    panel: (label: string, className: string, children: ReactNode) =>
      place &&
      createPortal(
        <div
          ref={panel}
          className={`route-sheet-flyout studio-popover ${className}`}
          role="dialog"
          aria-label={label}
          style={sheet ? undefined : place.style}
          data-placement={place.placement}
          data-state="open"
          data-phone-sheet={sheet ? '' : undefined}
        >
          {sheet && <PhoneSheetHead title={label} />}
          {children}
        </div>,
        document.body
      ),
  };
}

const seconds = (value: number) => t('{{seconds}}s', { seconds: value });

/** A model that takes its length as a range: a chip of the length, opening its slider. */
export function StudioDurationChip({ slider }: { slider: StudioSliderRow }) {
  const popover = useStudioPopover(240, 96, 'start', 'above');
  const phone = usePhoneSurfaceMarked();
  return studioChipFace(phone, <Timer size={14} aria-hidden="true" />, (className, leading) => (
    <div className={`mx-select-root ${className}`} data-trigger-style="default">
      <button
        {...popover.trigger}
        type="button"
        className="mx-select-trigger"
        aria-label={slider.label}
        aria-haspopup="dialog"
        data-tooltip={slider.label}
        data-tooltip-side="top"
        disabled={slider.disabled}
      >
        {leading && <span className="mx-select-leading">{leading}</span>}
        <span className="mx-select-value">{seconds(slider.value)}</span>
        <MxIcon name="chevron-down" size={16} />
      </button>
      {popover.panel(
        slider.label,
        'studio-duration-popover',
        <>
          {!popover.sheet && <div className="route-sheet-flyout-title">{slider.label}</div>}
          <StudioSliderPane slider={slider} />
          <div className="studio-slider-ends" aria-hidden="true">
            <span>{seconds(slider.min)}</span>
            <span>{seconds(slider.max)}</span>
          </div>
        </>
      )}
    </div>
  ));
}

/** Where a price shows, whichever state it is in: it holds the focus while the price is checked again. */
export function StudioPriceSlot({ children }: { children: ReactNode }) {
  return (
    <span className="studio-price-slot" tabIndex={-1}>
      {children}
    </span>
  );
}

/** A price that could not be checked: a "?" that opens the reason and checks again. */
export function StudioPriceCheck({
  error,
  onRecheck,
  className = 'studio-price',
  placement = 'above',
}: {
  error: string;
  onRecheck?: () => void;
  className?: string;
  placement?: 'above' | 'below';
}) {
  const popover = useStudioPopover(260, 120, 'end', placement);
  const triggerRef = popover.trigger.ref;
  const label = t("Couldn't check cost");
  // Checking again swaps the "?" for the check: the focus waits on the price's slot, and comes back to a "?"
  // that returns.
  const recheck = () => {
    triggerRef.current?.closest<HTMLElement>('.studio-price-slot')?.focus({ preventScroll: true });
    onRecheck?.();
  };
  useEffect(() => {
    const trigger = triggerRef.current;
    if (trigger && document.activeElement === trigger.closest('.studio-price-slot')) {
      trigger.focus({ preventScroll: true });
    }
  }, [triggerRef]);
  return (
    <>
      <button
        {...popover.trigger}
        type="button"
        className={className}
        data-tone="danger"
        aria-label={label}
        aria-haspopup="dialog"
      >
        {className === 'studio-price' && <Zap size={14} aria-hidden="true" />}?
      </button>
      {popover.panel(
        label,
        'studio-price-popover',
        <>
          <ErrorNotice failed={t("Couldn't check cost")} error={error} className="studio-popover-text" />
          {onRecheck && (
            <button type="button" className="studio-popover-button" onClick={recheck}>
              {t('Check again')}
            </button>
          )}
        </>
      )}
    </>
  );
}
