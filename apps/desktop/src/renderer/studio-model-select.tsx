// The Studio's model picker: the model catalog opened straight from its trigger. In the session panel the
// trigger is a field named by its row and the catalog stands on the row's own edges (onAnchorEdges);
// under the composer it is the model button and the catalog opens over it; in Settings it is a settings select
// and the catalog opens under it. A phone shows it as a sheet.
import { ChevronDown, Sparkles } from 'lucide-react';
import { type MouseEvent, type PointerEvent, useCallback, useEffect, useRef, useState } from 'react';
import { createPortal } from 'react-dom';

import { onAnchorEdges } from './anchored-panel';
import { t } from './i18n';
import { commitImmediateOverlay, useImmediateOverlayClickGuard } from './immediate-overlay';
import { useMenuDismiss } from './menu-dismiss';
import { useMobileBack } from './mobile-back';
import { MxIcon } from './MxIcon';
import { usePhoneSurfaceMarked } from './mobile-surface';
import { PhoneSheetHead, usePhoneSheet } from './phone-sheet';
import { ModelRouteLabel } from './provider-display';
import { type RoutePanelBox, routePanelStyle, routeSheetBox } from './route-editor-logic';
import { currentViewport, preferredFlyoutWidth, ROUTE_MODEL_FLYOUT_MAX_HEIGHT } from './route-editor-panes';
import type { StudioAutoChoice, StudioModelEntry } from './studio-route-menu-model';
import { StudioModelPane } from './studio-route-menu-panes';
import { useSurfaceActive } from './surface-activity';
import { PickerTrigger } from './ui/select';
import { useStudioViewportRelayout } from './use-studio-route-menu-panels';

export function StudioModelSelect({
  entries,
  lane,
  model,
  onSelect,
  place = 'rail',
  emptyText,
  auto,
  disabled = false,
  ariaLabel,
  placeholder,
}: {
  entries: StudioModelEntry[];
  lane: string;
  model: string;
  onSelect(entry: StudioModelEntry): void;
  place?: 'rail' | 'composer' | 'settings';
  /** Why the catalog is empty before any search. */
  emptyText?: string;
  /** Listed first in the catalog; the trigger names it while it is chosen. */
  auto?: StudioAutoChoice;
  disabled?: boolean;
  ariaLabel?: string;
  /** The trigger's text while no listed model is chosen. */
  placeholder?: string;
}) {
  const composer = place === 'composer';
  const phone = usePhoneSurfaceMarked();
  const trigger = useRef<HTMLButtonElement>(null);
  const panel = useRef<HTMLDivElement>(null);
  const brandPanel = useRef<HTMLDivElement>(null);
  const brandEscape = useRef<(() => boolean) | null>(null);
  const clickGuard = useImmediateOverlayClickGuard();
  const [box, setBox] = useState<RoutePanelBox | null>(null);
  const [modelQuery, setModelQuery] = useState('');
  const open = box !== null;
  const current = entries.find((entry) => entry.lane === lane && entry.model === model);

  const layout = useCallback(() => {
    const node = trigger.current;
    if (!node) return;
    const rect = node.getBoundingClientRect();
    if (place !== 'rail') {
      const width = preferredFlyoutWidth('model');
      const placement = composer ? 'above' : 'below';
      setBox(routeSheetBox(rect, ROUTE_MODEL_FLYOUT_MAX_HEIGHT, currentViewport(node), width, placement, 'end'));
      return;
    }
    const row = (node.closest('.mx-row') ?? node).getBoundingClientRect();
    setBox(
      onAnchorEdges(
        routeSheetBox(rect, ROUTE_MODEL_FLYOUT_MAX_HEIGHT, currentViewport(node), row.width, 'below', 'start'),
        row
      )
    );
  }, [composer, place]);
  const close = useCallback(() => {
    setBox(null);
    setModelQuery('');
  }, []);
  // A pick hands the focus back to the trigger, as Escape does, instead of losing it with the catalog.
  const picked = useCallback(() => {
    close();
    trigger.current?.focus({ preventScroll: true });
  }, [close]);
  const toggle = () =>
    commitImmediateOverlay(() => {
      if (open) close();
      else layout();
    });

  // Escape steps out of an open brand first, then closes the catalog onto its row. The key stops here either
  // way, so a dialog holding the picker stays open.
  useMenuDismiss({
    open,
    close,
    trigger,
    panels: () => [panel.current, brandPanel.current],
    onEscape: (event) => {
      event.preventDefault();
      event.stopPropagation();
      return Boolean(brandEscape.current?.());
    },
  });
  useMobileBack(open, close);
  useStudioViewportRelayout(open, layout);
  const sheet = usePhoneSheet(open, close);
  // A parked surface (another tab shown) takes its catalog away with it.
  const surfaceActive = useSurfaceActive();
  useEffect(() => {
    if (open && !surfaceActive) close();
  }, [close, open, surfaceActive]);
  // The catalog opens on its search, so typing filters at once; a phone's sheet opens at rest, without the
  // keyboard a focused search would raise.
  useEffect(() => {
    if (open && !sheet) panel.current?.querySelector('input')?.focus({ preventScroll: true });
  }, [open, sheet]);

  const label = auto?.selected ? auto.label : current?.label || model || placeholder || t('Select model');
  const provider = current && !current.unavailable && !auto?.selected ? current.laneLabel : '';
  const press = {
    ref: trigger,
    disabled,
    onPointerDown: (event: PointerEvent) => {
      if (event.button !== 0) return;
      clickGuard.markPointerActivation();
      toggle();
    },
    onClick: (event: MouseEvent) => {
      if (clickGuard.consumePointerClick()) return;
      if (event.detail !== 0) return;
      toggle();
    },
    onPointerCancel: clickGuard.clearPointerActivation,
  };
  const catalog =
    box &&
    createPortal(
      <div
        ref={panel}
        className="route-sheet-flyout route-sheet-flyout--model model-catalog-panel"
        role="menu"
        aria-label={t('Model')}
        style={sheet ? undefined : routePanelStyle(box)}
        data-placement={box.placement}
        data-state="open"
        data-phone-sheet={sheet ? 'tall' : undefined}
      >
        {sheet && <PhoneSheetHead title={t('Model')} />}
        <StudioModelPane
          entries={entries}
          lane={lane}
          model={model}
          auto={auto}
          emptyText={emptyText}
          modelQuery={modelQuery}
          setModelQuery={setModelQuery}
          onSelect={onSelect}
          closeAll={picked}
          catalogBox={sheet ? null : box}
          trigger={trigger}
          brandPanel={brandPanel}
          brandEscape={brandEscape}
        />
      </div>,
      document.body
    );
  if (place === 'rail') {
    return (
      <>
        <PickerTrigger
          {...press}
          size="sm"
          label={ariaLabel}
          open={open}
          data-tooltip={provider ? `${label} · ${provider}` : undefined}
        >
          {label}
        </PickerTrigger>
        {catalog}
      </>
    );
  }
  const name = {
    'aria-label': ariaLabel || t('Generation model'),
    'aria-haspopup': 'menu',
    'aria-expanded': open,
  } as const;
  // On a phone the session composer's model button, its markup as in route-editor-sheet.tsx.
  if (composer && phone) {
    return (
      <div className="route-controls">
        <div className="route-editor">
          <button {...press} {...name} type="button" className="model-trigger">
            <span className="route-trigger-copy">
              <ModelRouteLabel model={label} />
            </span>
            <ChevronDown size={14} aria-hidden="true" />
          </button>
          {catalog}
        </div>
      </div>
    );
  }
  if (composer) {
    return (
      <div className="studio-model-menu">
        <button {...press} {...name} type="button" className="studio-model-trigger">
          <span>{label}</span>
          <ChevronDown size={14} aria-hidden="true" />
        </button>
        {catalog}
      </div>
    );
  }
  return (
    <div className="mx-select-root extensions-select studio-settings-model" data-trigger-style="default">
      <button {...press} {...name} type="button" className="mx-select-trigger">
        <span className="mx-select-leading">
          <Sparkles size={14} aria-hidden="true" />
        </span>
        <span className="mx-select-value">{label}</span>
        {provider && <span className="studio-rail-value">{provider}</span>}
        <MxIcon name="chevron-down" size={16} />
      </button>
      {catalog}
    </div>
  );
}
