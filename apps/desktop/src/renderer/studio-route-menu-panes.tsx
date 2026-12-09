import { ChevronLeft, ChevronRight, Search, X } from 'lucide-react';
import { type RefObject, useEffect, useLayoutEffect, useRef, useState } from 'react';
import { createPortal } from 'react-dom';

import { t } from './i18n';
import { useMobileBack } from './mobile-back';
import { ProviderIcon } from './provider-display';
import { settledTop, useRouteFlyoutFit } from './route-editor-layout';
import { type RoutePanelBox, routeFlyoutBox, routeFlyoutFitsBeside, routePanelStyle } from './route-editor-logic';
import {
  currentViewport,
  preferredFlyoutWidth,
  ROUTE_MODEL_FLYOUT_MAX_HEIGHT,
  RouteSelectionCheck,
} from './route-editor-panes';
import {
  authTypeLabel,
  type StudioLaneRow,
  type StudioModelBrand,
  type StudioModelEntry,
  type StudioModelLane,
  type StudioOptionRow,
  type StudioSliderRow,
  studioLaneRows,
  studioModelLanes,
} from './studio-route-menu-model';
import { emptyStateHost } from './empty-state-host';
import { type Submenu, type SubmenuItemProps, useSubmenu } from './submenu';

/** One sheet row: its label and current value, opening its pane beside (or
 *  inside) the sheet as a submenu (useSubmenu). */
export function StudioSheetRow({
  id,
  label,
  value,
  disabled = false,
  rowButtons,
  submenu,
}: {
  id: string;
  label: string;
  value: string;
  disabled?: boolean;
  rowButtons: RefObject<Record<string, HTMLButtonElement | null>>;
  submenu: Submenu<string>;
}) {
  return (
    <button
      ref={(node) => {
        rowButtons.current[id] = node;
      }}
      type="button"
      className="route-sheet-row"
      role="menuitem"
      disabled={disabled}
      {...submenu.trigger(id, disabled)}
    >
      <span className="route-sheet-label">{label}</span>
      <span className="route-sheet-value">{value}</span>
      <ChevronRight size={14} aria-hidden="true" />
    </button>
  );
}

/** A drilled pane replaced the sheet, so its first row walks back up one
 *  level; a flyout that opened beside the sheet keeps the plain title. */
export function StudioPaneHeader({ drill, label, onBack }: { drill: boolean; label: string; onBack(): void }) {
  return drill ? (
    <button type="button" className="route-sheet-back" aria-label={t('Back')} onClick={onBack}>
      <ChevronLeft size={14} aria-hidden="true" />
      <span>{label}</span>
    </button>
  ) : (
    <div className="route-sheet-flyout-title">{label}</div>
  );
}

type RouteViewport = { left: number; top: number; width: number; height: number };

const brandKey = (group: StudioModelLane, brand: StudioModelBrand) => `${group.id}/${brand.name}`;

/** A brand's models beside the catalog, level with the brand's row and inside the band the catalog
 *  hangs in, so a menu that opened above the composer never covers it; null where neither side of
 *  the catalog has room. */
function brandFlyoutBox(catalog: RoutePanelBox, row: HTMLElement, viewport: RouteViewport): RoutePanelBox | null {
  const width = preferredFlyoutWidth('model');
  if (!routeFlyoutFitsBeside(catalog, viewport, width)) return null;
  // Passed as a column placed above, the catalog ends the brand's band where its own band ends.
  const bottom = catalog.fit?.maxBottom ?? catalog.top + catalog.height;
  const column = { ...catalog, height: bottom - catalog.top, placement: 'above' as const };
  const side = catalog.placement === 'left' ? 'left' : 'right';
  return routeFlyoutBox(column, ROUTE_MODEL_FLYOUT_MAX_HEIGHT, viewport, settledTop(row), width, side);
}

/** The model pane: a search over the catalog, the optional Auto choice, and
 *  the models grouped by lane. A lane whose listing names brands holds one row
 *  per brand, opening that brand's models beside the catalog (useSubmenu), or
 *  in the catalog's place where no side has room; a search lists every match. */
export function StudioModelPane({
  entries,
  lane,
  model,
  auto,
  modelQuery,
  setModelQuery,
  onSelect,
  closeAll,
  catalogBox,
  trigger,
  brandPanel,
  brandEscape,
  closing,
  emptyText,
}: {
  entries: StudioModelEntry[];
  lane: string;
  model: string;
  auto?: { label: string; description?: string; selected: boolean; onSelect(): void };
  /** Why the list is empty before any search: the models are loading, or no provider makes this kind. */
  emptyText?: string;
  modelQuery: string;
  setModelQuery(value: string): void;
  onSelect(entry: StudioModelEntry): void;
  closeAll(): void;
  /** The catalog's flyout beside the sheet; null where the catalog took the sheet's place. */
  catalogBox: RoutePanelBox | null;
  /** The menu's trigger: the menu stays within its pane. */
  trigger: RefObject<HTMLElement | null>;
  brandPanel: RefObject<HTMLDivElement | null>;
  /** Set to this pane's Escape: steps out of an open brand, false where none is open. */
  brandEscape: RefObject<(() => boolean) | null>;
  closing: boolean;
}) {
  const modelSearch = useRef<HTMLInputElement>(null);
  const list = useRef<HTMLDivElement>(null);
  const back = useRef<HTMLButtonElement>(null);
  const brandRows = useRef<Record<string, HTMLButtonElement | null>>({});
  const returnTo = useRef<string | null>(null);
  const [opened, setOpened] = useState<string | null>(null);
  const [brandBox, setBrandBox] = useState<RoutePanelBox | null>(null);
  const { autoVisible, visibleLanes } = studioModelLanes(entries, modelQuery, auto?.label);
  const searching = modelQuery.trim() !== '';
  const browsed = visibleLanes.map((group) => ({
    group,
    rows: searching ? group.items.map((entry): StudioLaneRow => ({ entry })) : studioLaneRows(group.items),
  }));
  const openedAt = browsed
    .flatMap(({ group, rows }) => rows.flatMap((row) => ('brand' in row ? [{ group, brand: row.brand }] : [])))
    .find(({ group, brand }) => brandKey(group, brand) === opened);
  const inPlace = brandBox ? undefined : openedAt;
  const inPlaceKey = inPlace ? opened : null;

  const besideBox = (key: string) => {
    const row = brandRows.current[key];
    return catalogBox && row ? brandFlyoutBox(catalogBox, row, currentViewport(trigger.current)) : null;
  };
  const closeBrand = () => {
    setOpened(null);
    setBrandBox(null);
  };
  const stepBack = () => {
    returnTo.current = opened;
    closeBrand();
  };
  const submenu = useSubmenu<string>({
    menuOpen: !closing,
    openKey: brandBox ? opened : null,
    open: (key) => {
      setBrandBox(besideBox(key));
      setOpened(key);
    },
    close: closeBrand,
    panel: () => brandPanel.current,
    // A brand that takes the catalog's place opens on click or key.
    hoverable: (key) => besideBox(key) !== null,
    trigger: (key) => brandRows.current[key],
  });

  useRouteFlyoutFit(brandPanel, brandBox, setBrandBox, () => (opened ? brandRows.current[opened] : null));
  // The catalog placed again (its fit, a resize, its list scrolled): an open brand follows its row, and
  // takes the catalog's place once no side has room.
  useLayoutEffect(() => {
    const row = opened ? brandRows.current[opened] : null;
    setBrandBox((current) =>
      current && catalogBox && row ? brandFlyoutBox(catalogBox, row, currentViewport(trigger.current)) : null
    );
  }, [catalogBox, opened, trigger]);

  // Each level opens at its top; a brand opened in place puts focus on the way back, and back lands on its row.
  useEffect(() => {
    if (list.current) list.current.scrollTop = 0;
    if (inPlaceKey) back.current?.focus({ preventScroll: true });
    else if (returnTo.current) brandRows.current[returnTo.current]?.focus({ preventScroll: true });
    returnTo.current = null;
  }, [inPlaceKey]);

  // Escape and hardware back step out of an open brand before the catalog closes.
  useEffect(() => {
    brandEscape.current = () => {
      if (brandBox) return submenu.escape();
      if (!opened) return false;
      stepBack();
      return true;
    };
    return () => {
      brandEscape.current = null;
    };
  });
  useMobileBack(inPlaceKey !== null, stepBack);

  const search = (value: string) => {
    closeBrand();
    setModelQuery(value);
  };

  const modelRow = (entry: StudioModelEntry, sibling?: SubmenuItemProps) => {
    const active = !entry.unavailable && entry.lane === lane && entry.model === model;
    return (
      <button
        type="button"
        key={`${entry.lane}/${entry.model}`}
        className="model-option-row"
        role="menuitemradio"
        aria-checked={active}
        disabled={Boolean(entry.unavailable)}
        data-unavailable={entry.unavailable ? '' : undefined}
        {...sibling}
        onClick={() => {
          onSelect(entry);
          closeAll();
        }}
      >
        <span className="model-row-copy">
          <span className="model-row-title">
            <strong>{entry.label}</strong>
          </span>
          {entry.model && <small className="studio-model-id">{entry.model}</small>}
          {entry.description && <small className="studio-model-description">{entry.description}</small>}
        </span>
        {entry.unavailable && <small className="model-row-unavailable">{entry.unavailable}</small>}
        {active && <RouteSelectionCheck />}
      </button>
    );
  };

  const brandRow = (group: StudioModelLane, brand: StudioModelBrand) => {
    const key = brandKey(group, brand);
    const holdsCurrent = brand.items.some((entry) => entry.lane === lane && entry.model === model);
    return (
      <button
        type="button"
        key={`brand:${key}`}
        ref={(node) => {
          brandRows.current[key] = node;
        }}
        className="model-option-row studio-brand-row"
        role="menuitem"
        {...submenu.trigger(key)}
      >
        <span className="model-row-copy">
          <span className="model-row-title">
            <strong>{brand.name}</strong>
          </span>
        </span>
        {holdsCurrent && <RouteSelectionCheck />}
        <ChevronRight size={14} aria-hidden="true" />
      </button>
    );
  };

  const brandModels = (brand: StudioModelBrand) => (
    <section className="model-group model-group--provider">
      <h3>
        <span className="model-provider-heading">
          <span>{brand.name}</span>
        </span>
      </h3>
      <div className="model-items">{brand.items.map((entry) => modelRow(entry))}</div>
    </section>
  );

  return (
    <div className="model-catalog-list">
      <div className="model-search-wrapper">
        <div className="model-search">
          <div className="model-search-container">
            <Search size={16} aria-hidden="true" />
            <input
              ref={modelSearch}
              type="text"
              value={modelQuery}
              placeholder={t('Search models…')}
              aria-label={t('Search models')}
              autoComplete="off"
              spellCheck={false}
              onInput={(event) => search(event.currentTarget.value)}
            />
          </div>
          {modelQuery && (
            <button
              type="button"
              data-component="icon-button"
              onClick={() => {
                setModelQuery('');
                modelSearch.current?.focus();
              }}
              aria-label={t('Clear picker search')}
            >
              <X size={14} />
            </button>
          )}
        </div>
      </div>
      <div className="model-list" ref={list}>
        {inPlace ? (
          <>
            <button
              ref={back}
              type="button"
              className="route-sheet-back studio-brand-back"
              aria-label={t('Back')}
              onClick={stepBack}
            >
              <ChevronLeft size={14} aria-hidden="true" />
              <span>{inPlace.group.label}</span>
            </button>
            {brandModels(inPlace.brand)}
          </>
        ) : (
          <>
            {auto && autoVisible && (
              <button
                type="button"
                className="model-option-row"
                role="menuitemradio"
                aria-checked={auto.selected}
                {...submenu.item()}
                onClick={() => {
                  auto.onSelect();
                  closeAll();
                }}
              >
                <span className="model-row-copy">
                  <span className="model-row-title">
                    <strong>{auto.label}</strong>
                  </span>
                  {auto.description && <small className="studio-model-description">{auto.description}</small>}
                </span>
                {auto.selected && <RouteSelectionCheck />}
              </button>
            )}
            {browsed.map(({ group, rows }) => (
              <section className="model-group model-group--provider" key={group.id}>
                <h3>
                  <span className="model-provider-heading">
                    <ProviderIcon provider={group.id} />
                    <span>{group.label}</span>
                    <small>{authTypeLabel(group.authType)}</small>
                  </span>
                </h3>
                <div className="model-items">
                  {rows.map((row) =>
                    'brand' in row ? brandRow(group, row.brand) : modelRow(row.entry, submenu.item())
                  )}
                </div>
              </section>
            ))}
            {visibleLanes.length === 0 && !autoVisible && (
              <p className="model-empty mx-empty-state" ref={emptyStateHost}>
                {searching || !emptyText ? t('No matching models.') : emptyText}
              </p>
            )}
          </>
        )}
      </div>
      {brandBox &&
        openedAt &&
        createPortal(
          <div
            key={opened}
            ref={brandPanel}
            className="route-sheet-flyout route-sheet-flyout--model model-catalog-panel studio-brand-flyout"
            role="menu"
            aria-label={openedAt.brand.name}
            style={routePanelStyle(brandBox)}
            data-placement={brandBox.placement}
            data-state={closing ? 'closing' : 'open'}
          >
            <div className="model-catalog-list">
              <div className="model-list">{brandModels(openedAt.brand)}</div>
            </div>
          </div>,
          document.body
        )}
    </div>
  );
}

/** A lane option pane: one radio row per value; picking the current value is a no-op. */
export function StudioOptionPane({ row }: { row: StudioOptionRow }) {
  return row.options.map((option) => {
    const selected = option.value === row.value;
    return (
      <button
        type="button"
        key={option.value}
        className="route-sheet-option"
        role="menuitemradio"
        aria-checked={selected}
        disabled={row.disabled}
        onClick={() => {
          if (!selected) row.onPick(option.value);
        }}
      >
        <span>{option.label}</span>
        {selected && <RouteSelectionCheck />}
      </button>
    );
  });
}

/** The duration pane: a range input with its value in seconds. */
export function StudioSliderPane({ slider }: { slider: StudioSliderRow }) {
  const value = t('{{seconds}}s', { seconds: slider.value });
  return (
    <label className="route-sheet-slider">
      <input
        type="range"
        min={slider.min}
        max={slider.max}
        value={slider.value}
        disabled={slider.disabled}
        aria-label={slider.label}
        aria-valuetext={value}
        onChange={(event) => {
          // Read the value BEFORE any state updater runs (chat-composer
          // slider crash note: currentTarget clears by then).
          const next = Number(event.currentTarget.value);
          slider.onChange(next);
        }}
      />
      <span>{value}</span>
    </label>
  );
}
