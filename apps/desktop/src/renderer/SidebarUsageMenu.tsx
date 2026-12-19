import { Check, ChevronRight, MoreHorizontal } from 'lucide-react';
import { type ComponentProps, type KeyboardEvent, useEffect, useRef, useState } from 'react';
import { createPortal } from 'react-dom';

import { commitImmediateOverlay, useImmediateOverlayClickGuard } from './immediate-overlay';
import { t } from './i18n';
import { closeOnUserScroll, useMenuDismiss } from './menu-dismiss';
import { useMobileBack } from './mobile-back';
import { PhoneSheetHead, usePhoneSheet } from './phone-sheet';
import { captureRowMenuAnchor, positionRowMenu, useRowMenuClamp } from './row-menu-geometry';
import type { UsageRailBars, UsageRailSlots } from './SidebarUsage';
import { type SubmenuItemProps, SubmenuPanel, useSubmenu } from './submenu';

// One selector, not a list: jsdom returns a list's matches grouped per selector, out of document order.
const ENABLED_ITEM = "[role^='menuitem']:not(:disabled)";

function RadioItem({
  checked,
  disabled,
  label,
  hint,
  twoLine,
  attrs,
  item,
  onSelect,
}: {
  checked: boolean;
  disabled: boolean;
  label: string;
  /** The choice's tooltip, and its second line where `twoLine` (a phone sheet). */
  hint?: string;
  twoLine: boolean;
  attrs: Record<string, string>;
  /** The submenu grammar of a sibling item: resting on it closes the open submenu. */
  item: SubmenuItemProps;
  onSelect(): void;
}) {
  return (
    <button
      type="button"
      role="menuitemradio"
      aria-checked={checked}
      disabled={disabled}
      data-tooltip={hint}
      {...attrs}
      {...item}
      onClick={onSelect}
    >
      <span className="row-overflow-check" aria-hidden="true">
        {checked && <Check size={14} />}
      </span>
      {hint && twoLine ? (
        <span className="row-overflow-label mx-menu-item-copy">
          <span>{label}</span>
          <small>{hint}</small>
        </span>
      ) : (
        <span className="row-overflow-label">{label}</span>
      )}
    </button>
  );
}

function CheckItem({
  checked,
  label,
  ...button
}: { checked: boolean; label: string } & Omit<ComponentProps<'button'>, 'type' | 'role' | 'children'>) {
  return (
    <button type="button" role="menuitemcheckbox" aria-checked={checked} {...button}>
      <span className="row-overflow-check" aria-hidden="true">
        {checked && <Check size={14} />}
      </span>
      <span className="row-overflow-label">{label}</span>
    </button>
  );
}

/** A provider listed under Visible limits: its name over a checkmark per row (`usageRowKey`). */
export interface UsageRowGroup {
  key: string;
  label: string;
  rows: { key: string; label: string }[];
}

const NO_ROW_GROUPS: UsageRowGroup[] = [];
const NO_HIDDEN_ROWS: ReadonlySet<string> = new Set();

/** The usage flyout's `···` menu: rail pin switch, the rail ring mode and the rows the panel lists.
 *  Same open/dismiss/roving-focus conventions as RowOverflowMenu; the panel is
 *  portaled because the flyout clips its own overflow. */
export function SidebarUsageMenu({
  pinned,
  onTogglePin,
  railBars,
  onRailBarsChange,
  accountsExpanded = false,
  onAccountsExpandedChange,
  railSlots = '5',
  onRailSlotsChange,
  railPercent = false,
  onRailPercentChange,
  rowGroups = NO_ROW_GROUPS,
  hiddenRows = NO_HIDDEN_ROWS,
  onToggleRow,
}: {
  pinned: boolean;
  onTogglePin(): void;
  railBars: UsageRailBars;
  onRailBarsChange?(next: UsageRailBars): void;
  accountsExpanded?: boolean;
  onAccountsExpandedChange?(next: boolean): void;
  railSlots?: UsageRailSlots;
  onRailSlotsChange?(next: UsageRailSlots): void;
  railPercent?: boolean;
  onRailPercentChange?(next: boolean): void;
  rowGroups?: UsageRowGroup[];
  hiddenRows?: ReadonlySet<string>;
  onToggleRow?(key: string): void;
}) {
  const [open, setOpen] = useState(false);
  const trigger = useRef<HTMLButtonElement>(null);
  const panel = useRef<HTMLDivElement>(null);
  const anchorBounds = useRef<ReturnType<typeof captureRowMenuAnchor> | null>(null);
  const clickGuard = useImmediateOverlayClickGuard();
  useMobileBack(open, () => setOpen(false));
  const phoneSheet = usePhoneSheet(open, () => setOpen(false));
  const subPanel = useRef<HTMLDivElement>(null);
  const rowsPanel = useRef<HTMLDivElement>(null);
  const [limitsOpen, setLimitsOpen] = useState(false);
  /** The provider whose rows are open beside Visible limits. */
  const [providerOpen, setProviderOpen] = useState<string | null>(null);
  const submenu = useSubmenu<'limits'>({
    menuOpen: open,
    openKey: limitsOpen ? 'limits' : null,
    open: () => setLimitsOpen(true),
    close: () => setLimitsOpen(false),
    panel: () => subPanel.current,
  });
  const providerSubmenu = useSubmenu<string>({
    menuOpen: open && limitsOpen,
    openKey: providerOpen,
    open: setProviderOpen,
    close: () => setProviderOpen(null),
    panel: () => rowsPanel.current,
  });

  useMenuDismiss({
    open,
    close: () => setOpen(false),
    trigger,
    panels: () => [panel.current, subPanel.current, rowsPanel.current],
    // The deepest open level steps back first.
    onEscape: (event) => {
      if (!providerSubmenu.escape() && !submenu.escape()) return false;
      event.stopPropagation();
      return true;
    },
  });
  useEffect(() => {
    if (!limitsOpen) setProviderOpen(null);
  }, [limitsOpen]);
  useEffect(() => {
    if (!open) {
      anchorBounds.current = null;
      setLimitsOpen(false);
      return undefined;
    }
    queueMicrotask(() => panel.current?.querySelector<HTMLButtonElement>(ENABLED_ITEM)?.focus());
    const close = () => setOpen(false);
    window.addEventListener('resize', close);
    const stopScrollDismiss = closeOnUserScroll(close, (target) =>
      [panel, subPanel, rowsPanel].some((level) => level.current?.contains(target))
    );
    return () => {
      window.removeEventListener('resize', close);
      stopScrollDismiss();
    };
  }, [open]);

  const rememberAnchor = (element: HTMLButtonElement) => {
    anchorBounds.current = captureRowMenuAnchor(element);
  };
  const toggleMenu = (element: HTMLButtonElement) => {
    if (!open && !anchorBounds.current) rememberAnchor(element);
    commitImmediateOverlay(() => setOpen((value) => !value));
  };
  // Roving focus within the panel the key was pressed in: the menu, or the Visible limits submenu.
  const onKeyDown = (event: KeyboardEvent<HTMLDivElement>) => {
    const entries = [...event.currentTarget.querySelectorAll<HTMLButtonElement>(ENABLED_ITEM)];
    if (!entries.length) return;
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

  const radio = (value: UsageRailBars, label: string, hint: string) => (
    <RadioItem
      checked={railBars === value}
      disabled={!pinned}
      label={label}
      hint={hint}
      twoLine={phoneSheet}
      attrs={{ 'data-rail-bars': value }}
      item={submenu.item()}
      onSelect={() => onRailBarsChange?.(value)}
    />
  );

  const slotsRadio = (value: UsageRailSlots, label: string) => (
    <RadioItem
      checked={railSlots === value}
      disabled={!pinned}
      label={label}
      twoLine={phoneSheet}
      attrs={{ 'data-rail-slots': value }}
      item={submenu.item()}
      onSelect={() => onRailSlotsChange?.(value)}
    />
  );

  const placement = phoneSheet
    ? undefined
    : positionRowMenu(
        open ? anchorBounds.current : null,
        // Its items and the two group names; a separator before each group and before Visible limits.
        (rowGroups.length ? 9 : 8) + 2,
        rowGroups.length ? 3 : 2,
        window.innerWidth,
        window.innerHeight
      );
  useRowMenuClamp(open && !phoneSheet, panel);
  const openGroup = rowGroups.find((group) => group.key === providerOpen);
  return (
    <>
      <button
        ref={trigger}
        type="button"
        className="session-panel-action sidebar-usage-menu"
        aria-label={t('Usage menu')}
        aria-haspopup="menu"
        aria-expanded={open}
        data-tooltip={t('Usage menu')}
        onPointerEnter={(event) => rememberAnchor(event.currentTarget)}
        onFocus={(event) => rememberAnchor(event.currentTarget)}
        onPointerDown={(event) => {
          if (event.button !== 0) return;
          clickGuard.markPointerActivation();
          toggleMenu(event.currentTarget);
        }}
        onClick={(event) => {
          if (clickGuard.consumePointerClick()) return;
          if (event.detail !== 0) return;
          toggleMenu(event.currentTarget);
        }}
        onPointerCancel={clickGuard.clearPointerActivation}
      >
        <MoreHorizontal size={16} aria-hidden="true" />
      </button>
      {open &&
        createPortal(
          <div
            ref={panel}
            className="row-overflow-menu usage-menu"
            data-usage-menu-overlay
            role="menu"
            aria-label={t('Usage menu')}
            data-phone-sheet={phoneSheet ? '' : undefined}
            onKeyDown={onKeyDown}
            style={placement}
          >
            {phoneSheet && <PhoneSheetHead title={t('Usage menu')} />}
            <CheckItem checked={pinned} label={t('Pin to rail')} {...submenu.item()} onClick={onTogglePin} />
            <CheckItem
              checked={accountsExpanded}
              label={t('Expand all accounts')}
              data-usage-accounts-expand
              {...submenu.item()}
              onClick={() => onAccountsExpandedChange?.(!accountsExpanded)}
            />
            <CheckItem
              checked={railPercent}
              label={t('Show percentage on rail')}
              disabled={!pinned}
              data-usage-rail-percent
              {...submenu.item()}
              onClick={() => onRailPercentChange?.(!railPercent)}
            />
            {/* biome-ignore lint/a11y/useSemanticElements: <hr> default border/margin would change the styling. */}
            <div className="usage-menu-separator" role="separator" />
            <div className="usage-menu-group" role="presentation">
              {t('Rail rings')}
            </div>
            {radio('long', t('Longest period only'), t('Only the longest period, such as monthly or weekly'))}
            {radio('short-long', t('5-hour + longest period'), t('5-hour and weekly as two rings'))}
            {/* biome-ignore lint/a11y/useSemanticElements: <hr> default border/margin would change the styling. */}
            <div className="usage-menu-separator" role="separator" />
            <div className="usage-menu-group" role="presentation">
              {t('Rail slots')}
            </div>
            {slotsRadio('3', t('{{n}} slots', { n: 3 }))}
            {slotsRadio('5', t('{{n}} slots', { n: 5 }))}
            {slotsRadio('all', t('All slots'))}
            {rowGroups.length > 0 && (
              <>
                {/* biome-ignore lint/a11y/useSemanticElements: <hr> default border/margin would change the styling. */}
                <div className="usage-menu-separator" role="separator" />
                <button type="button" role="menuitem" data-usage-limits {...submenu.trigger('limits')}>
                  <span className="row-overflow-check" aria-hidden="true" />
                  <span className="row-overflow-label">{t('Visible limits')}</span>
                  <ChevronRight className="row-overflow-submenu" size={14} aria-hidden="true" />
                </button>
              </>
            )}
            {limitsOpen && rowGroups.length > 0 && (
              <SubmenuPanel
                anchor={submenu.element('limits')}
                panelRef={subPanel}
                className="row-overflow-menu usage-limits-menu"
                label={t('Visible limits')}
                title={t('Visible limits')}
                onBack={() => submenu.escape()}
                onKeyDown={onKeyDown}
              >
                {rowGroups.map((group) => {
                  const hidden = group.rows.filter((row) => hiddenRows.has(row.key)).length;
                  return (
                    <button
                      key={group.key}
                      type="button"
                      role="menuitem"
                      data-usage-limit-group={group.key}
                      {...providerSubmenu.trigger(group.key)}
                    >
                      <span className="row-overflow-label">{group.label}</span>
                      {hidden > 0 && <span className="row-overflow-value">{t('{{n}} hidden', { n: hidden })}</span>}
                      <ChevronRight className="row-overflow-submenu" size={14} aria-hidden="true" />
                    </button>
                  );
                })}
                {openGroup && (
                  <SubmenuPanel
                    anchor={providerSubmenu.element(openGroup.key)}
                    panelRef={rowsPanel}
                    className="row-overflow-menu usage-limits-menu"
                    label={openGroup.label}
                    title={openGroup.label}
                    onBack={() => providerSubmenu.escape()}
                    onKeyDown={onKeyDown}
                  >
                    {openGroup.rows.map((row) => (
                      <CheckItem
                        key={row.key}
                        checked={!hiddenRows.has(row.key)}
                        label={row.label}
                        aria-label={`${openGroup.label} ${row.label}`}
                        data-usage-row={row.key}
                        onClick={() => onToggleRow?.(row.key)}
                      />
                    ))}
                  </SubmenuPanel>
                )}
              </SubmenuPanel>
            )}
          </div>,
          document.body
        )}
    </>
  );
}
