import { type ReactNode, useEffect, useId } from 'react';
import { createPortal } from 'react-dom';
import type { DesktopModelOption } from '../shared/contract';
import { displayEffortLabel, formatAutoEffortLabel } from './auto-effort-store';
import { t } from './i18n';
import { ModelCatalog } from './model-catalog';
import { ROUTE_SPEED_NAMES, type RouteSpeed, routeSpeed } from './model-route-utils';
import { PhoneSheetHead } from './phone-sheet';
import { DAYBREAK_PARAMETER_ID, routeDaybreakBlue } from './provider-display';
import { useSurfaceActive } from './surface-activity';
import { useRouteDismissal, useRouteFontWarmup } from './route-editor-effects';
import { useRoutePaneNavigation, useRouteSheet } from './route-editor-lifecycle';
import { useRoutePaneContent } from './route-editor-pane-content';
import {
  ROUTE_PANEL_PADDING,
  ROUTE_SHEET_ROW_HEIGHT,
  routePanelStyle,
  routeSheetRows,
  type RouteSheetPane,
} from './route-editor-logic';
import { isPersistentEffort } from './persistent-effort';
import type { RouteAutoEffort, RouteSessionChoice } from './route-editor-panes';
import { RouteRow, RouteSheetRows, RouteTrigger, routeMorphStyle } from './route-editor-sheet';
import { useSubmenu } from './submenu';
import type { ControlSize } from './ui/field';

// The rule between the model rows and the conversation's own settings.
const ROUTE_SEPARATOR_HEIGHT = 9;

export { routeSheetRows } from './route-editor-logic';

interface RouteEditorProps {
  /** Side the sheet opens toward: `above` for the composer's pill at the
   *  bottom of the screen, `below` for a dialog or settings field. */
  placement?: 'above' | 'below';
  /** The pill edge the sheet lines up with: `start` where the pill grows
   *  rightwards (it leads its row), `end` where it sits at its row's right
   *  end and grows leftwards. */
  align?: 'start' | 'end';
  /** Only the focused conversation's composer sets this; it is the single
   *  responder to the open-model-picker event. */
  answersModelPickerRequests?: boolean;
  models: DesktopModelOption[];
  provider: string;
  model: string;
  triggerModel: string;
  /** How the route signs in, shown beside the model on the trigger (route chain rows). */
  triggerProvider?: string;
  effort: string;
  /** False when `effort` is only a fallback/resolved display value so clicking it can still save it explicitly. */
  effortExplicit?: boolean;
  /** Effort Auto resolved for the current/last turn on this route. */
  turnEffort?: string;
  effortOptions: Array<{ value: string; label: string }>;
  fast: boolean;
  fastVisible: boolean;
  fastAvailable: boolean;
  contextVisible: boolean;
  contextPercent: number;
  contextDefaultPercent: number;
  contextTokens: number;
  /** Routed exact window (0 / absent = on a 10% stop or the default). */
  contextExactTokens?: number;
  contextMaxTokens?: number;
  contextDefaultTokens?: number;
  modelParameterOptions?: DesktopModelOption['modelParameterOptions'];
  modelParameters?: Record<string, string>;
  /** Setup-derived display names (custom providers), keyed by provider id. */
  providerNames?: Record<string, string>;
  catalogLoaded: boolean;
  catalogRefreshing: boolean;
  catalogError: string;
  providerSetupError: string;
  modelDisabled: boolean;
  tuningDisabled: boolean;
  tooltip?: string;
  onSelectModel(option: DesktopModelOption): unknown;
  onChangeEffort(value: string): void;
  onChangeSpeed(speed: RouteSpeed): void;
  /** `tokens` is an exact window; omitted, the 10% stop applies and any exact window clears. */
  onChangeContext(percent: number, tokens?: number): void;
  onChangeModelParameter?(id: string, value: string): void;
  onOpenProviders?: () => void;
  /** No provider is connected: the trigger and a model picker request open the providers (`onOpenProviders`) instead
   *  of the sheet. */
  connectsProvider?: boolean;
  /** The /model picker's "i": opens Settings → Model management. */
  onOpenModelManagement?: (provider?: string) => void;
  /** A /model row's menu saves a favourite / hidden change. */
  onSetModelPreference?: (option: DesktopModelOption, change: { hidden?: boolean; favorite?: boolean }) => unknown;
  /** Opening the catalog is also the user's retry gesture: the owner may
   *  re-request a catalog whose previous fetch failed. */
  onOpenModelPane?: () => void;
  autoEffort?: RouteAutoEffort;
  onChangeAutoEffort?(enabled: boolean): void;
  /** Opening the sheet lets the owner re-read the Auto effort switch. */
  onOpenSheet?: () => void;
  /** A conversation's workflow and delegation mode: rows below a separator. */
  sessionChoices?: RouteSessionChoice[];
  /** The account the route sends through, for a provider with two or more: a row after the model's settings. */
  accountChoice?: RouteSessionChoice;
  /** The trigger is the session panel's row of this name (RouteTrigger). */
  triggerRowLabel?: string;
  /** The trigger is a form's field (RouteTrigger): its menu keeps the composer panel's width, inside the side panel
   *  that holds it. */
  field?: ControlSize;
  fieldLabel?: string;
}

/** What the sheet shows for the current route: its labels, its rows and the
 *  height they take. */
function routeSheetContent({
  provider,
  model,
  effort,
  turnEffort,
  effortOptions,
  fast,
  fastVisible,
  contextVisible,
  modelParameterOptions,
  modelParameters,
  autoEffort,
}: Pick<
  RouteEditorProps,
  | 'provider'
  | 'model'
  | 'effort'
  | 'turnEffort'
  | 'effortOptions'
  | 'fast'
  | 'fastVisible'
  | 'contextVisible'
  | 'autoEffort'
> & {
  modelParameterOptions: NonNullable<RouteEditorProps['modelParameterOptions']>;
  modelParameters: Record<string, string>;
}) {
  const selectedEffort = effortOptions.find((option) => option.value === effort);
  // `autoEffort` is only passed for a capable model.
  const autoEffortOn = displayEffortLabel(effort, { autoOn: autoEffort?.enabled === true, capable: true }) !== null;
  // Effort names ("Auto", "High") are untranslated product terms, like "Fast",
  // on the model chip and the Reasoning effort row.
  const effortLabel = autoEffortOn ? formatAutoEffortLabel(turnEffort) : (selectedEffort?.label ?? '');
  const ultrafastAvailable = modelParameterOptions.some(
    (parameter) => parameter.id === 'serviceTier' && parameter.options.some((option) => option.value === 'ultrafast')
  );
  const speed = routeSpeed(fast, modelParameters);
  const speedLabel = ROUTE_SPEED_NAMES[speed];
  // The slider row IS the context control (TUI parity): a provider's own
  // context-window parameter (Cursor 272K/1M) must never duplicate it.
  // `serviceTier` is hidden only while the Speed row writes it (Fast/Ultrafast);
  // without a Speed row (e.g. Vertex) the generic row picks Standard/Flex/Priority.
  // Daybreak Blue is the switch under Auto reasoning, never a generic row.
  const parameterRows = modelParameterOptions.filter(
    (parameter) =>
      !(fastVisible && parameter.id === 'serviceTier') &&
      parameter.id !== DAYBREAK_PARAMETER_ID &&
      !(contextVisible && parameter.id === 'context')
  );
  const daybreakRow =
    Boolean(provider && model) && modelParameterOptions.some((parameter) => parameter.id === DAYBREAK_PARAMETER_ID);
  const daybreakOn = routeDaybreakBlue(modelParameters, modelParameterOptions);
  const rows = routeSheetRows({
    hasModel: Boolean(provider && model),
    effortCount: effortOptions.length,
    contextVisible,
    fastVisible,
    parameterIds: parameterRows.map((parameter) => parameter.id),
  });
  const sheetHeight = (rows.length + (daybreakRow ? 1 : 0)) * ROUTE_SHEET_ROW_HEIGHT + ROUTE_PANEL_PADDING * 2;
  return {
    autoEffortOn,
    effortLabel,
    ultrafastAvailable,
    speed,
    speedLabel,
    parameterRows,
    daybreakRow,
    daybreakOn,
    rows,
    sheetHeight,
  };
}

export function RouteEditor({
  models,
  provider,
  model,
  triggerModel,
  triggerProvider = '',
  effort,
  effortExplicit = true,
  turnEffort = '',
  effortOptions,
  fast,
  fastVisible,
  fastAvailable,
  contextVisible,
  contextPercent,
  contextDefaultPercent,
  contextTokens,
  contextExactTokens = 0,
  contextMaxTokens = 0,
  contextDefaultTokens = 0,
  modelParameterOptions = [],
  modelParameters = {},
  providerNames,
  catalogLoaded,
  catalogRefreshing,
  catalogError,
  providerSetupError,
  modelDisabled,
  tuningDisabled,
  tooltip = '',
  onSelectModel,
  onChangeEffort,
  onChangeSpeed,
  onChangeContext,
  onChangeModelParameter,
  onOpenProviders,
  connectsProvider = false,
  onOpenModelManagement,
  onSetModelPreference,
  onOpenModelPane,
  autoEffort = null,
  onChangeAutoEffort = () => {},
  onOpenSheet,
  answersModelPickerRequests = false,
  placement = 'above',
  align = 'start',
  sessionChoices = [],
  accountChoice,
  triggerRowLabel,
  field,
  fieldLabel,
}: RouteEditorProps) {
  const surfaceActive = useSurfaceActive();
  const sheetId = useId().replace(/:/g, '');
  const {
    autoEffortOn,
    effortLabel,
    ultrafastAvailable,
    speed,
    speedLabel,
    parameterRows,
    daybreakRow,
    daybreakOn,
    rows,
    sheetHeight: routeRowsHeight,
  } = routeSheetContent({
    provider,
    model,
    effort,
    turnEffort,
    effortOptions,
    fast,
    fastVisible,
    contextVisible,
    modelParameterOptions,
    modelParameters,
    autoEffort,
  });
  const sheetHeight =
    routeRowsHeight +
    (accountChoice ? ROUTE_SHEET_ROW_HEIGHT : 0) +
    (sessionChoices.length ? sessionChoices.length * ROUTE_SHEET_ROW_HEIGHT + ROUTE_SEPARATOR_HEIGHT : 0);
  const sheetState = useRouteSheet({
    field: field !== undefined,
    panelRow: Boolean(triggerRowLabel),
    placement,
    align,
    sheetHeight,
    surfaceActive,
    onOpenSheet,
  });
  const { closing, visible, mounted, pane, setPane, drill, phoneSheet, sheetBox, flyoutBox, refs } = sheetState;
  const { layout, layoutFor, paneDrills, show, toggle, closeAll, closePane } = sheetState;
  const { trigger, sheet, optionFlyout, modelFlyout, rowButtons, morphFrom } = refs;
  const connectProvider = connectsProvider ? onOpenProviders : undefined;
  // Opened before the start-up reads told that no provider is connected: the trigger has no sheet from then on.
  useEffect(() => {
    if (connectsProvider && visible) closeAll(true);
  }, [closeAll, connectsProvider, visible]);
  const { modelCatalogReady, openPane, focusPane, openModelPicker } = useRoutePaneNavigation({
    tuningDisabled,
    respondsToModelPicker: answersModelPickerRequests && surfaceActive && !modelDisabled,
    onConnectProvider: connectProvider,
    onOpenModelPane,
    setPane,
    layoutFor,
    show,
    refs,
  });
  // Until a model is picked, a form field's sheet has the Model row alone: the press opens that row's list.
  const pressOpensList = field !== undefined && !(provider && model);
  const submenu = useSubmenu<RouteSheetPane>({
    menuOpen: visible,
    openKey: pane,
    open: openPane,
    close: () => {
      if (pane) closePane(pane);
    },
    panel: () => {
      if (drill) return sheet.current;
      return pane === 'model' ? modelFlyout.current : optionFlyout.current;
    },
    // A drilled pane takes the rows' place: those open on click.
    hoverable: (next) => !paneDrills(next),
    focusPanel: focusPane,
    trigger: (key) => rowButtons.current[key],
  });
  useRouteDismissal({
    mounted,
    layout,
    closeAll,
    escapePane: submenu.escape,
    trigger,
    sheet,
    modelFlyout,
    optionFlyout,
  });
  const { paneLabel, paneHeader, paneBody } = useRoutePaneContent({
    pane,
    drill,
    closePane,
    sheet,
    optionFlyout,
    sessionChoices: accountChoice ? [accountChoice, ...sessionChoices] : sessionChoices,
    parameterRows,
    modelParameters,
    tuningDisabled,
    effort,
    effortExplicit,
    turnEffort,
    effortOptions,
    autoEffort,
    autoEffortOn,
    speed,
    fastAvailable,
    ultrafastAvailable,
    contextPercent,
    contextDefaultPercent,
    contextTokens,
    contextExactTokens,
    contextMaxTokens,
    contextDefaultTokens,
    onChangeEffort,
    onChangeAutoEffort,
    onChangeSpeed,
    onChangeContext,
    onChangeModelParameter,
  });
  useRouteFontWarmup();
  const row = (id: RouteSheetPane, label: string, value: ReactNode, disabled = false) => (
    <RouteRow
      key={id}
      id={id}
      label={label}
      value={value}
      disabled={disabled}
      submenu={submenu}
      rowButtons={rowButtons}
      sheet={sheet}
    />
  );
  const drilled = drill && Boolean(pane);
  const panelBox = drilled && flyoutBox ? flyoutBox : sheetBox;
  // One catalog, hosted either by the drilled sheet or by its own flyout.
  const renderModelCatalog = (active: boolean) => (
    <ModelCatalog
      models={models}
      provider={provider}
      model={model}
      providerNames={providerNames}
      active={active}
      catalogLoaded={catalogLoaded}
      catalogRefreshing={catalogRefreshing}
      catalogError={catalogError}
      providerSetupError={providerSetupError}
      onSelect={onSelectModel}
      onClose={() => closePane('model', true)}
      onOpenProviders={() => {
        closeAll();
        onOpenProviders?.();
      }}
      onOpenModelManagement={
        onOpenModelManagement &&
        ((target?: string) => {
          closeAll();
          onOpenModelManagement(target);
        })
      }
      onSetModelPreference={onSetModelPreference}
    />
  );

  return (
    <div className={field ? 'route-field' : 'route-editor'}>
      <RouteTrigger
        triggerRef={trigger}
        disabled={modelDisabled}
        tooltip={tooltip}
        visible={visible}
        sheetId={sheetId}
        triggerModel={triggerModel}
        triggerProvider={triggerProvider}
        effort={autoEffortOn ? '' : effort}
        fast={fast}
        ultra={speed === 'ultrafast'}
        blue={daybreakOn}
        effortLabel={effortLabel}
        rowLabel={triggerRowLabel}
        field={field}
        fieldLabel={fieldLabel}
        onShow={show}
        onToggle={pressOpensList && !visible ? openModelPicker : toggle}
        onConnectProvider={connectProvider}
      />
      {mounted &&
        panelBox &&
        createPortal(
          <div
            ref={sheet}
            id={`route-sheet-${sheetId}`}
            className="route-sheet"
            role="menu"
            aria-label={drilled && pane ? paneLabel(pane) : t('Choose model')}
            style={phoneSheet ? undefined : routeMorphStyle(panelBox, morphFrom.current)}
            data-placement={panelBox.placement}
            data-align={align}
            data-drilled={drilled ? '' : undefined}
            data-capped={panelBox.capped ? '' : undefined}
            data-state={closing ? 'closing' : 'open'}
            data-phone-sheet={phoneSheet ? (drilled && pane === 'model' ? 'tall' : '') : undefined}
          >
            {phoneSheet && !(drilled && pane) && <PhoneSheetHead title={t('Choose model')} />}
            {drilled && pane && (
              <div className="route-sheet-pane" key={`pane:${pane}`}>
                {paneHeader(paneLabel(pane), pane)}
                {pane === 'model' ? renderModelCatalog(true) : paneBody(pane)}
              </div>
            )}
            {!(drilled && pane) && (
              <RouteSheetRows
                row={row}
                rows={rows}
                triggerModel={triggerModel}
                effortLabel={effortLabel}
                persistentEffort={!autoEffortOn && isPersistentEffort(effort)}
                contextTokens={contextTokens}
                parameterRows={parameterRows}
                modelParameters={modelParameters}
                speed={speed}
                speedLabel={speedLabel}
                daybreakRow={daybreakRow}
                daybreakOn={daybreakOn}
                tuningDisabled={tuningDisabled}
                accountChoice={accountChoice}
                sessionChoices={sessionChoices}
                plainItem={submenu.item()}
                onChangeModelParameter={onChangeModelParameter}
              />
            )}
          </div>,
          document.body
        )}
      {modelCatalogReady &&
        !drill &&
        surfaceActive &&
        createPortal(
          <div
            ref={modelFlyout}
            className="route-sheet-flyout route-sheet-flyout--model"
            hidden={pane !== 'model'}
            data-placement={flyoutBox?.placement}
            data-state={closing ? 'closing' : 'open'}
            style={pane === 'model' && flyoutBox ? routePanelStyle(flyoutBox) : { display: 'none' }}
          >
            {renderModelCatalog(pane === 'model')}
          </div>,
          document.body
        )}
      {mounted &&
        !drill &&
        pane &&
        pane !== 'model' &&
        flyoutBox &&
        createPortal(
          <div
            ref={optionFlyout}
            className="route-sheet-flyout"
            role="menu"
            aria-label={paneLabel(pane)}
            style={routePanelStyle(flyoutBox)}
            data-placement={flyoutBox.placement}
            data-state={closing ? 'closing' : 'open'}
          >
            {paneHeader(paneLabel(pane), pane)}
            {paneBody(pane)}
          </div>,
          document.body
        )}
    </div>
  );
}
