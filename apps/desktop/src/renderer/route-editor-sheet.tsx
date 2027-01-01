import { ChevronDown, ChevronLeft, ChevronRight, Sparkles } from 'lucide-react';
import type { ButtonHTMLAttributes, CSSProperties, MutableRefObject, ReactNode, RefObject } from 'react';
import type { DesktopModelOption } from '../shared/contract';
import { t } from './i18n';
import { commitImmediateOverlay, usePressTrigger } from './immediate-overlay';
import { usePhoneSurfaceMarked } from './mobile-surface';
import type { RouteSpeed } from './model-route-utils';
import { PersistentLabel } from './persistent-effort';
import { PhoneSheetHead } from './phone-sheet';
import { DAYBREAK_PARAMETER_ID, ModelRouteLabel } from './provider-display';
import { RouteDaybreakToggle } from './route-editor-auto-effort';
import { type RoutePanelBox, type RouteSheetPane, routePanelStyle } from './route-editor-logic';
import {
  contextWindowSize,
  modelParameterLabel,
  modelParameterValueLabel,
  moveRouteFocus,
  RouteContextTuneIcon,
  type RouteSessionChoice,
  routeSpeedClassName,
} from './route-editor-panes';
import type { Submenu, SubmenuItemProps } from './submenu';
import type { ControlSize } from './ui/field';
import { PickerTrigger } from './ui/select';

/** One row of the route sheet; it opens its pane as a submenu (useSubmenu). */
export function RouteRow({
  id,
  label,
  value,
  disabled,
  submenu,
  rowButtons,
  sheet,
}: {
  id: RouteSheetPane;
  label: string;
  value: ReactNode;
  disabled: boolean;
  submenu: Submenu<RouteSheetPane>;
  rowButtons: MutableRefObject<Partial<Record<RouteSheetPane, HTMLButtonElement | null>>>;
  sheet: RefObject<HTMLDivElement | null>;
}) {
  const opener = submenu.trigger(id, disabled);
  return (
    <button
      ref={(node) => {
        rowButtons.current[id] = node;
      }}
      type="button"
      className="route-sheet-row"
      role="menuitem"
      disabled={disabled}
      {...opener}
      onKeyDown={(event) => {
        if (moveRouteFocus(event, sheet.current, '.route-sheet-row:not(:disabled)')) return;
        opener.onKeyDown(event);
      }}
    >
      <span className="route-sheet-label">{label}</span>
      <span className="route-sheet-value">{value}</span>
      <ChevronRight size={14} aria-hidden="true" />
    </button>
  );
}

/** The pill that opens the sheet; arrows open it focused on the first/last row. */
export function RouteTrigger({
  triggerRef,
  disabled,
  tooltip,
  visible,
  sheetId,
  triggerModel,
  triggerProvider = '',
  effort,
  fast,
  ultra,
  blue,
  effortLabel,
  rowLabel = '',
  field,
  fieldLabel,
  onShow,
  onToggle,
  onConnectProvider,
}: {
  /** A form's field, named by `fieldLabel` or by its `Row`, instead of the composer's pill. */
  field?: ControlSize;
  fieldLabel?: string;
  /** The session panel's Model row: the trigger is that row, behind the model's mark. */
  rowLabel?: string;
  triggerRef: RefObject<HTMLButtonElement | null>;
  disabled: boolean;
  tooltip: string;
  visible: boolean;
  sheetId: string;
  triggerModel: string;
  /** ModelRouteLabel `provider`; set by route chain rows only. */
  triggerProvider?: string;
  effort: string;
  fast: boolean;
  ultra: boolean;
  blue: boolean;
  effortLabel: string;
  onShow(focusRow: 'first' | 'last'): void;
  onToggle(): void;
  /** Set while no provider is connected: a press opens the providers, and the trigger has no menu. */
  onConnectProvider?(): void;
}) {
  const toggles = usePressTrigger((event) => {
    commitImmediateOverlay(onToggle);
    // A mouse's press focuses the trigger after this: a list it opened takes the focus back to its search field.
    const taken = document.activeElement as HTMLElement | null;
    if (!visible && event.type === 'pointerdown' && taken?.closest('.model-catalog-panel'))
      window.setTimeout(() => taken.focus({ preventScroll: true }), 0);
  });
  // The aria-label hides the visible text; with a sign-in label the name
  // must carry it, or two rows of one model sound the same.
  const nameOf = (label: string) => (triggerProvider ? `${label}, ${triggerModel}, ${triggerProvider}` : label);
  const press: ButtonHTMLAttributes<HTMLButtonElement> = onConnectProvider
    ? { disabled, onClick: () => onConnectProvider() }
    : {
        disabled,
        'aria-haspopup': 'menu',
        'aria-controls': visible ? `route-sheet-${sheetId}` : undefined,
        onKeyDown: (event) => {
          if (event.key !== 'ArrowDown' && event.key !== 'ArrowUp') return;
          event.preventDefault();
          onShow(event.key === 'ArrowDown' ? 'first' : 'last');
        },
        ...toggles,
      };
  const copy = (
    <span className="route-trigger-copy">
      <ModelRouteLabel
        model={triggerModel}
        provider={triggerProvider}
        effort={effort}
        fast={fast}
        ultra={ultra}
        blue={blue}
        effortLabel={effortLabel}
      />
    </span>
  );
  if (field) {
    return (
      <PickerTrigger
        {...press}
        ref={triggerRef}
        size={field}
        label={fieldLabel === undefined ? undefined : nameOf(fieldLabel)}
        open={visible}
      >
        {copy}
      </PickerTrigger>
    );
  }
  return (
    <button
      {...press}
      ref={triggerRef}
      type="button"
      className={rowLabel ? 'session-rail-row session-rail-pick' : 'model-trigger'}
      aria-label={nameOf(tooltip)}
      aria-expanded={onConnectProvider ? undefined : visible}
      data-tooltip={tooltip}
      data-tooltip-side="top"
    >
      {rowLabel && <Sparkles size={14} className="session-rail-ic" aria-hidden="true" />}
      {copy}
      <ChevronDown size={rowLabel ? 12 : 14} className={rowLabel ? 'session-rail-pk' : undefined} aria-hidden="true" />
    </button>
  );
}

/** A pane's title. A drilled pane replaced the sheet, so its first row walks
 *  back up one level; a flyout that opened beside the sheet keeps the plain
 *  title. The context pane adds its size-edit toggle beside it. */
export function RoutePaneHeader({
  label,
  drill,
  tune,
  onBack,
}: {
  label: string;
  drill: boolean;
  /** Present only for the context pane when its size can be edited. */
  tune?: { editing: boolean; disabled: boolean; onToggle(): void };
  onBack(): void;
}) {
  const phoneSheet = usePhoneSurfaceMarked();
  const tuneButton = tune && (
    <button
      type="button"
      className="route-context-tune"
      aria-label={t('Edit context size')}
      aria-pressed={tune.editing}
      disabled={tune.disabled}
      onMouseDown={(event) => event.preventDefault()}
      onClick={tune.onToggle}
    >
      <RouteContextTuneIcon />
    </button>
  );
  // On a phone every pane is drilled into the bottom sheet, whose head is the back step.
  if (drill && phoneSheet) {
    return (
      <PhoneSheetHead title={label} onBack={onBack}>
        {tuneButton}
      </PhoneSheetHead>
    );
  }
  const title = drill ? (
    <button type="button" className="route-sheet-back" aria-label={t('Back')} onClick={onBack}>
      <ChevronLeft size={14} aria-hidden="true" />
      <span>{label}</span>
    </button>
  ) : (
    <div className="route-sheet-flyout-title" aria-hidden="true">
      {label}
    </div>
  );
  if (!tuneButton) return title;
  return (
    <div className="route-context-titlebar">
      {title}
      {tuneButton}
    </div>
  );
}
/** The sheet's scale-out transform, derived from the pill it grows from. */
export function routeMorphStyle(
  panelBox: RoutePanelBox,
  from: { width: number; height: number } | null
): CSSProperties {
  const scale = (pill: number | undefined, panel: number) =>
    String(Math.min(1, Math.max(0.1, (pill || panel) / panel)));
  return {
    ...routePanelStyle(panelBox),
    '--route-morph-sx': scale(from?.width, panelBox.width),
    '--route-morph-sy': scale(from?.height, panelBox.height),
  } as CSSProperties;
}

/** The sheet's rows: the model's own settings, then the conversation's
 *  workflow and delegation choices below a separator. */
export function RouteSheetRows({
  row,
  rows,
  triggerModel,
  effortLabel,
  persistentEffort = false,
  contextTokens,
  parameterRows,
  modelParameters,
  speed,
  speedLabel,
  daybreakRow,
  daybreakOn,
  tuningDisabled,
  accountChoice,
  sessionChoices,
  plainItem,
  onChangeModelParameter,
}: {
  /** The route's account pin, a row among the model's own settings. */
  accountChoice?: RouteSessionChoice;
  row(id: RouteSheetPane, label: string, value: ReactNode, disabled?: boolean): ReactNode;
  /** A row without a pane among the pane rows (useSubmenu `item`). */
  plainItem: SubmenuItemProps;
  rows: RouteSheetPane[];
  triggerModel: string;
  effortLabel: string;
  /** The effort is Persistent: its label shows in the Persistent tone. */
  persistentEffort?: boolean;
  contextTokens: number;
  parameterRows: NonNullable<DesktopModelOption['modelParameterOptions']>;
  modelParameters: Record<string, string>;
  speed: RouteSpeed;
  speedLabel: string;
  daybreakRow: boolean;
  daybreakOn: boolean;
  tuningDisabled: boolean;
  sessionChoices: RouteSessionChoice[];
  onChangeModelParameter?(id: string, value: string): void;
}) {
  return (
    <div className="route-sheet-rows" key="rows">
      {row('model', t('Model'), triggerModel)}
      {rows.includes('effort') &&
        row(
          'effort',
          t('Reasoning effort'),
          persistentEffort ? <PersistentLabel label={effortLabel} /> : effortLabel || t('Reasoning effort'),
          tuningDisabled
        )}
      {rows.includes('context') && row('context', t('Context'), contextWindowSize(contextTokens), tuningDisabled)}
      {parameterRows.map((parameter) =>
        row(
          `parameter:${parameter.id}`,
          modelParameterLabel(parameter),
          modelParameterValueLabel(parameter, modelParameters[parameter.id]),
          tuningDisabled
        )
      )}
      {rows.includes('speed') &&
        row('speed', t('Speed'), <span className={routeSpeedClassName(speed)}>{speedLabel}</span>, tuningDisabled)}
      {daybreakRow && (
        <RouteDaybreakToggle
          enabled={daybreakOn}
          disabled={tuningDisabled || !onChangeModelParameter}
          itemProps={plainItem}
          onChange={(enabled) => onChangeModelParameter?.(DAYBREAK_PARAMETER_ID, enabled ? 'on' : 'off')}
        />
      )}
      {accountChoice &&
        row(
          `session:${accountChoice.id}`,
          accountChoice.label,
          <span className="route-sheet-account">
            {accountChoice.problem && <i className="route-account-dot" role="img" aria-label={accountChoice.problem} />}
            {accountChoice.valueLabel}
          </span>,
          accountChoice.disabled
        )}
      {sessionChoices.length > 0 && <hr className="route-sheet-separator" />}
      {sessionChoices.map((choice) =>
        row(
          `session:${choice.id}`,
          choice.label,
          choice.pending ? `${choice.valueLabel} · ${t('From the next response')}` : choice.valueLabel,
          choice.disabled
        )
      )}
    </div>
  );
}
