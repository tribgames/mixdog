import { anchoredPanelGeometry, anchoredPanelStyle, onAnchorEdges, paneBounds } from './anchored-panel';
import React, {
  type CSSProperties,
  useCallback,
  useEffect,
  useId,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
} from 'react';
import { createPortal } from 'react-dom';
import { t } from './i18n';
import { commitImmediateOverlay, useImmediateOverlayClickGuard } from './immediate-overlay';
import { registerMobileBack } from './mobile-back';
import { MxIcon } from './MxIcon';
import { PhoneSheetHead, usePhoneSheet } from './phone-sheet';
import { useSurfaceActive } from './surface-activity';

interface OpenSelectOption {
  value: string;
  label: string;
  description?: string;
  disabled?: boolean;
  /** A rule above this option, setting it (and those after it) apart. */
  separatorBefore?: boolean;
  /** Section heading shown above this option inside the menu. */
  groupLabel?: string;
  /** Shown before the label (an agent's face). */
  leading?: React.ReactNode;
}

interface OpenSelectProps {
  options: ReadonlyArray<OpenSelectOption>;
  value?: string;
  defaultValue?: string;
  name?: string;
  ariaLabel: string;
  disabled?: boolean;
  required?: boolean;
  className?: string;
  variant?: 'default' | 'route';
  displayValue?: string;
  tooltip?: string;
  leading?: React.ReactNode;
  /** Shown after the trigger's value (a pending change's note). */
  trailing?: React.ReactNode;
  onChange?: (value: string) => void;
  /** Multi-select: `values` are the checked options, a choice toggles one and
   *  the menu stays open; `onChange` still receives the toggled option's value. */
  multiple?: boolean;
  values?: ReadonlyArray<string>;
  /** Menu floor in px for icon-only triggers whose options are wider than
   *  the trigger (the browser viewport picker: a 44px button listing
   *  "iPhone 14 Pro Max · 430×932"). Default follows the trigger width. */
  menuMinWidth?: number;
  /** 'anchor': the menu stands on the trigger's own edges at its width (the session panel's rows). */
  menuWidth?: 'anchor';
  /** Lays the options out as a grid of this many columns, each its `leading` above its label (the
   *  shapes of the aspect ratios); the arrows move along its rows and columns. */
  tiles?: number;
  /** Rendered after the options inside the menu (an inline entry row). */
  footer?: React.ReactNode;
  /** The menu is open from the start, for a choice whose trigger is elsewhere (a page's own select). */
  autoOpen?: boolean;
  /** The menu closed, with a choice (after `onChange`) or without one. */
  onClose?: () => void;
}

type MenuPosition = CSSProperties & { transformOrigin?: string };

/** One row of `tiles` with its gap (16-overlays.css `.mx-menu-tile`), to place the menu before it renders. */
const TILE_ROW_HEIGHT = 62;

function focusLost(): boolean {
  const focused = document.activeElement;
  return !focused || focused === document.body || focused === document.documentElement;
}

export function OpenSelect({
  options,
  value,
  defaultValue = '',
  name,
  ariaLabel,
  disabled = false,
  required = false,
  className = '',
  variant = 'default',
  displayValue,
  tooltip,
  leading,
  trailing,
  menuMinWidth = 160,
  menuWidth,
  tiles,
  multiple = false,
  values = [],
  footer,
  autoOpen = false,
  onClose,
  onChange,
}: OpenSelectProps) {
  const isChosen = (option: string) => (multiple ? values.includes(option) : option === current);
  const controlled = value !== undefined;
  const [internalValue, setInternalValue] = useState(defaultValue);
  const current = controlled ? String(value) : internalValue;
  const [open, setOpen] = useState(false);
  const [active, setActive] = useState(0);
  const [position, setPosition] = useState<MenuPosition>({});
  const root = useRef<HTMLDivElement>(null);
  const trigger = useRef<HTMLButtonElement>(null);
  const menu = useRef<HTMLDivElement>(null);
  const preparedPosition = useRef<MenuPosition | null>(null);
  const clickGuard = useImmediateOverlayClickGuard();
  const listboxId = useId();
  // Retained (inert) Dock tabs keep their pickers mounted; the listbox is a
  // body portal, so it closes with the owning surface instead of surviving as
  // an interactive orphan over another pane.
  const surfaceActive = useSurfaceActive();
  const menuOpen = open && surfaceActive;
  useEffect(() => {
    if (!surfaceActive && open) setOpen(false);
  }, [open, surfaceActive]);
  const phoneSheet = usePhoneSheet(menuOpen, () => setOpen(false));
  const menuPosition = phoneSheet ? undefined : position;
  const typeahead = useRef({ value: '', timer: 0 });
  const pendingActive = useRef<number | null>(null);
  const restoreFocusAfterDisabled = useRef(false);
  const justSelected = useRef(false);
  const justSelectedTimer = useRef(0);
  const focusInMenu = useRef(false);
  const enabledIndexes = useMemo(() => options.flatMap((option, index) => (option.disabled ? [] : [index])), [options]);
  const selected = options.find((option) => option.value === current);
  const routeStyle = variant === 'route';
  const classNames = className.split(/\s+/);
  const settingsStyle = classNames.includes('settings-select');
  const contextPillStyle =
    classNames.includes('context-pill-select') ||
    classNames.includes('project-context-select') ||
    classNames.includes('workflow-context-select');
  const activeOption = options[active]?.disabled ? undefined : options[active];
  const triggerLabel = displayValue || selected?.label || options[0]?.label || t('Select…');

  const readPosition = useCallback((): MenuPosition | null => {
    const rect = trigger.current?.getBoundingClientRect();
    if (!rect) return null;
    const contextPillAnchor = contextPillStyle
      ? trigger.current
          ?.closest<HTMLElement>('.composer-project-context, .composer-workflow-context')
          ?.getBoundingClientRect()
      : null;
    const anchorRect = contextPillAnchor || rect;
    // The shared placement (anchored-panel.ts): below, left edges aligned.
    // A settings row's trailing select aligns right edges; the composer
    // context pills sit at the bottom of the screen ON TOP of the input, so
    // they open above (the whole pill is the anchor) and fall below only
    // when above cannot hold the menu.
    const groupCount = tiles ? 0 : options.reduce((sum, option) => sum + (option.groupLabel ? 1 : 0), 0);
    const estimatedHeight = tiles
      ? Math.ceil(options.length / tiles) * TILE_ROW_HEIGHT + 8
      : Math.min(240, options.length * 30 + groupCount * 24 + 8);
    const rowWide = menuWidth === 'anchor';
    const geometry = anchoredPanelGeometry({
      trigger: anchorRect,
      bounds: paneBounds(trigger.current),
      preferredWidth: rowWide ? anchorRect.width : Math.max(menuMinWidth, Math.min(368, anchorRect.width)),
      naturalHeight: estimatedHeight,
      align: settingsStyle ? 'end' : 'start',
      placement: contextPillStyle ? 'above' : 'below',
    });
    const style = anchoredPanelStyle(geometry, anchorRect);
    const placed = { ...style, width: geometry.width, maxHeight: Math.min(tiles ? 320 : 240, style.maxHeight) };
    return rowWide ? onAnchorEdges(placed, anchorRect) : placed;
  }, [contextPillStyle, menuMinWidth, menuWidth, options, settingsStyle, tiles]);
  const rememberPosition = useCallback(() => {
    const next = readPosition();
    if (next) preparedPosition.current = next;
    return next;
  }, [readPosition]);
  const updatePosition = useCallback(() => {
    const next = rememberPosition();
    if (next) setPosition(next);
  }, [rememberPosition]);
  const commitMenuOpen = (nextOpen: boolean) => {
    if (!nextOpen) {
      commitImmediateOverlay(() => setOpen(false));
      return;
    }
    const nextPosition = preparedPosition.current ?? rememberPosition();
    const selectedIndex = options.findIndex((option) => option.value === current && !option.disabled);
    const initialIndex = pendingActive.current ?? (selectedIndex >= 0 ? selectedIndex : (enabledIndexes[0] ?? 0));
    pendingActive.current = null;
    commitImmediateOverlay(() => {
      if (nextPosition) setPosition(nextPosition);
      setActive(initialIndex);
      setOpen(true);
    });
  };
  const toggleMenu = () => commitMenuOpen(!open);
  // biome-ignore lint/correctness/useExhaustiveDependencies: opens once, as it mounts, over the options it mounts with.
  useLayoutEffect(() => {
    if (!autoOpen) return;
    const selectedIndex = options.findIndex((option) => option.value === current && !option.disabled);
    updatePosition();
    setActive(selectedIndex >= 0 ? selectedIndex : (enabledIndexes[0] ?? 0));
    setOpen(true);
  }, []);
  const wasOpen = useRef(false);
  const closed = useRef(onClose);
  closed.current = onClose;
  useEffect(() => {
    if (wasOpen.current && !open) closed.current?.();
    wasOpen.current = open;
  }, [open]);

  const select = (next: string, viaKeyboard = false) => {
    if (multiple) {
      onChange?.(next);
      return;
    }
    if (!controlled) setInternalValue(next);
    onChange?.(next);
    setOpen(false);
    window.clearTimeout(justSelectedTimer.current);
    justSelected.current = viaKeyboard;
    if (viaKeyboard) {
      justSelectedTimer.current = window.setTimeout(() => {
        justSelected.current = false;
      }, 0);
    }
    queueMicrotask(() => {
      // A choice that opened something and moved focus into it keeps it there.
      const focused = document.activeElement;
      if (focusLost() || root.current?.contains(focused) || menu.current?.contains(focused)) trigger.current?.focus();
    });
  };

  useEffect(() => {
    if (!menuOpen) return;
    queueMicrotask(() => {
      const item = menu.current?.querySelector<HTMLElement>('[data-active="true"]');
      item?.focus();
      item?.scrollIntoView?.({ block: 'nearest' });
    });
  }, [menuOpen]);
  useEffect(() => {
    if (!menuOpen) preparedPosition.current = null;
  }, [menuOpen]);
  // A menu that closes while its footer field holds focus hands focus back to the trigger.
  useEffect(() => {
    if (menuOpen || !focusInMenu.current) return;
    focusInMenu.current = false;
    if (focusLost()) trigger.current?.focus();
  }, [menuOpen]);
  useEffect(() => {
    if (!menuOpen) return undefined;
    return registerMobileBack(() => {
      setOpen(false);
      queueMicrotask(() => trigger.current?.focus());
    });
  }, [menuOpen]);

  useEffect(() => {
    if (!menuOpen) return;
    const close = (event: PointerEvent) => {
      const target = event.target as Node | null;
      if (root.current?.contains(target) || menu.current?.contains(target)) return;
      setOpen(false);
    };
    document.addEventListener('pointerdown', close, true);
    window.addEventListener('resize', updatePosition);
    window.addEventListener('scroll', updatePosition, true);
    window.visualViewport?.addEventListener('resize', updatePosition);
    window.visualViewport?.addEventListener('scroll', updatePosition);
    return () => {
      document.removeEventListener('pointerdown', close, true);
      window.removeEventListener('resize', updatePosition);
      window.removeEventListener('scroll', updatePosition, true);
      window.visualViewport?.removeEventListener('resize', updatePosition);
      window.visualViewport?.removeEventListener('scroll', updatePosition);
    };
  }, [menuOpen, updatePosition]);

  useEffect(() => {
    if (disabled) {
      if (open || justSelected.current) {
        restoreFocusAfterDisabled.current = true;
        if (open) setOpen(false);
      }
      return;
    }
    if (restoreFocusAfterDisabled.current) {
      restoreFocusAfterDisabled.current = false;
      queueMicrotask(() => {
        if (focusLost()) trigger.current?.focus();
      });
    }
  }, [disabled, open]);

  useEffect(
    () => () => {
      window.clearTimeout(typeahead.current.timer);
      window.clearTimeout(justSelectedTimer.current);
      justSelected.current = false;
    },
    []
  );

  const focusOption = (next: number) => {
    setActive(next);
    queueMicrotask(() => {
      const item = menu.current?.querySelectorAll<HTMLElement>('.mx-menu-item')[next];
      item?.focus();
      item?.scrollIntoView?.({ block: 'nearest' });
    });
  };

  const moveActive = (direction: 1 | -1, boundary?: 'first' | 'last') => {
    if (!enabledIndexes.length) return;
    const currentIndex = enabledIndexes.indexOf(active);
    let next = enabledIndexes[(Math.max(0, currentIndex) + direction + enabledIndexes.length) % enabledIndexes.length];
    if (boundary === 'first') next = enabledIndexes[0];
    else if (boundary === 'last') next = enabledIndexes[enabledIndexes.length - 1];
    focusOption(next);
  };

  /** A grid's row step: the option straight above or below, none past the grid's edge or onto a disabled one. */
  const moveRow = (step: number) => {
    const next = active + step;
    if (next >= 0 && next < options.length && !options[next].disabled) focusOption(next);
  };

  const moveFocusAfterTrigger = (backward: boolean) => {
    const focusScope = trigger.current?.closest<HTMLElement>('[role="dialog"][aria-modal="true"]') || document;
    const focusable = Array.from(
      focusScope.querySelectorAll<HTMLElement>(
        'button:not([disabled]), input:not([disabled]):not([type="hidden"]), textarea:not([disabled]), ' +
          'select:not([disabled]), a[href], [tabindex]:not([tabindex="-1"])'
      )
    ).filter((element) => !menu.current?.contains(element) && element.getClientRects().length > 0);
    const index = trigger.current ? focusable.indexOf(trigger.current) : -1;
    const offset = backward ? -1 : 1;
    let origin = backward ? 0 : -1;
    if (index >= 0) origin = index;
    const next = focusable.length
      ? focusable[(origin + offset + focusable.length) % focusable.length]
      : trigger.current;
    setOpen(false);
    window.setTimeout(() => next?.focus(), 0);
  };

  /** The menu's own `footer` field: typing, Space, Enter, Home/End and Left/Right are the field's. */
  const footerField = (target: EventTarget | null): HTMLElement | null => {
    const element = target as HTMLElement | null;
    if (!element?.closest || !menu.current?.contains(element) || element.closest('.mx-menu-item')) return null;
    return element.closest<HTMLElement>('input, textarea, [contenteditable]:not([contenteditable="false"])');
  };

  const onKeyDown = (event: React.KeyboardEvent) => {
    if (event.key === 'Escape') {
      // A closed select leaves Escape to whatever holds it (a dialog, a selection).
      if (!menuOpen) return;
      event.preventDefault();
      setOpen(false);
      trigger.current?.focus();
      return;
    }
    if (event.key === 'Tab' && menuOpen) {
      event.preventDefault();
      moveFocusAfterTrigger(event.shiftKey);
      return;
    }
    const field = footerField(event.target);
    // A one-line input has no use for Up/Down, so they still walk the options; a multi-line field keeps them.
    if (field && !(field.tagName === 'INPUT' && (event.key === 'ArrowDown' || event.key === 'ArrowUp'))) return;
    // Within a word being typed a space is part of it, as in the system's own lists.
    const typing = event.key !== ' ' || typeahead.current.value !== '';
    if (event.key.length === 1 && !event.ctrlKey && !event.metaKey && !event.altKey && typing) {
      const nextQuery = `${typeahead.current.value}${event.key}`.toLocaleLowerCase();
      typeahead.current.value = nextQuery;
      window.clearTimeout(typeahead.current.timer);
      typeahead.current.timer = window.setTimeout(() => {
        typeahead.current.value = '';
      }, 500);
      const match = options.findIndex(
        (option) => !option.disabled && option.label.toLocaleLowerCase().startsWith(nextQuery)
      );
      if (match >= 0) {
        event.preventDefault();
        if (!menuOpen) {
          pendingActive.current = match;
          commitMenuOpen(true);
          return;
        }
        focusOption(match);
      }
      return;
    }
    if (tiles && menuOpen && (event.key === 'ArrowLeft' || event.key === 'ArrowRight')) {
      event.preventDefault();
      moveActive(event.key === 'ArrowRight' ? 1 : -1);
      return;
    }
    if (!['ArrowDown', 'ArrowUp', 'Home', 'End', 'PageUp', 'PageDown', 'Enter', ' '].includes(event.key)) return;
    event.preventDefault();
    if (!menuOpen) {
      commitMenuOpen(true);
      return;
    }
    if (event.key === 'Enter' || event.key === ' ') {
      const option = options[active];
      if (option) select(option.value, true);
      return;
    }
    if (event.key === 'Home' || event.key === 'PageUp') moveActive(1, 'first');
    else if (event.key === 'End' || event.key === 'PageDown') moveActive(-1, 'last');
    else if (tiles) moveRow(event.key === 'ArrowDown' ? tiles : -tiles);
    else moveActive(event.key === 'ArrowDown' ? 1 : -1);
  };

  let triggerStyle = 'default';
  if (routeStyle) triggerStyle = 'route';
  else if (settingsStyle) triggerStyle = 'settings';
  // Settings selects share the app's one chevron: an up/down grabber read as a
  // native stepper.
  const chevron = <MxIcon name="chevron-down" size={routeStyle || settingsStyle ? 14 : 16} />;

  return (
    <div
      ref={root}
      className={`mx-select-root ${routeStyle ? 'route-select' : ''} ${className}`.trim()}
      data-trigger-style={triggerStyle}
    >
      {name && <input type="hidden" name={name} value={current} required={required} />}
      <button
        ref={trigger}
        type="button"
        className="mx-select-trigger"
        role="combobox"
        aria-label={ariaLabel}
        aria-description={tooltip || undefined}
        data-tooltip={tooltip || undefined}
        data-tooltip-side={contextPillStyle ? 'top' : undefined}
        aria-haspopup="listbox"
        aria-expanded={menuOpen}
        aria-controls={listboxId}
        aria-activedescendant={menuOpen && activeOption ? `${listboxId}-option-${active}` : undefined}
        disabled={disabled}
        onPointerEnter={rememberPosition}
        onFocus={rememberPosition}
        onPointerDown={(event) => {
          if (event.button !== 0) return;
          clickGuard.markPointerActivation();
          toggleMenu();
        }}
        onClick={(event) => {
          if (clickGuard.consumePointerClick()) return;
          if (event.detail !== 0) return;
          toggleMenu();
        }}
        onPointerCancel={clickGuard.clearPointerActivation}
        onKeyDown={onKeyDown}
      >
        {leading && <span className="mx-select-leading">{leading}</span>}
        <span className="mx-select-value">{triggerLabel}</span>
        {trailing}
        {chevron}
      </button>
      {menuOpen &&
        createPortal(
          <div
            ref={menu}
            id={listboxId}
            className="mx-menu"
            role="listbox"
            data-trigger-style={triggerStyle}
            data-layout={tiles ? 'tiles' : undefined}
            data-phone-sheet={phoneSheet ? '' : undefined}
            aria-label={ariaLabel}
            aria-multiselectable={multiple || undefined}
            style={tiles ? ({ ...menuPosition, '--mx-menu-columns': tiles } as CSSProperties) : menuPosition}
            onKeyDown={onKeyDown}
            onFocus={() => {
              focusInMenu.current = true;
            }}
            onBlur={(event) => {
              if (!menu.current?.contains(event.relatedTarget as Node | null)) focusInMenu.current = false;
            }}
          >
            {phoneSheet && <PhoneSheetHead title={tooltip || ariaLabel} />}
            {options.map((option, index) => (
              <React.Fragment key={option.value}>
                {/* biome-ignore lint/a11y/useSemanticElements: <hr> default border/margin would change the styling. */}
                {option.separatorBefore && <div className="usage-menu-separator" role="separator" />}
                {option.groupLabel && (
                  <div className="usage-menu-group" role="presentation">
                    {option.groupLabel}
                  </div>
                )}
                <button
                  type="button"
                  role="option"
                  className={tiles ? 'mx-menu-item mx-menu-tile' : 'mx-menu-item'}
                  id={`${listboxId}-option-${index}`}
                  disabled={option.disabled}
                  aria-selected={isChosen(option.value)}
                  aria-description={option.description || undefined}
                  data-tooltip={option.description || undefined}
                  data-tooltip-side={option.description ? 'right' : undefined}
                  data-active={index === active}
                  tabIndex={index === active ? 0 : -1}
                  onMouseEnter={() => setActive(index)}
                  onClick={() => select(option.value)}
                >
                  {option.leading && <span className="mx-select-leading">{option.leading}</span>}
                  {phoneSheet && option.description ? (
                    <span className="mx-menu-item-copy">
                      <span>{option.label}</span>
                      <small>{option.description}</small>
                    </span>
                  ) : (
                    <span>{option.label}</span>
                  )}
                  {!tiles && isChosen(option.value) && <MxIcon name="check-small" size={16} />}
                </button>
              </React.Fragment>
            ))}
            {footer}
          </div>,
          document.body
        )}
    </div>
  );
}
